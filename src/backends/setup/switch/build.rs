//! Starts the servers that move, writes their catalog and tests the new entry.
use super::super::{clean, output};
use super::{
    guard::Rules,
    places::{Kind, Place, State},
};
use crate::{
    Error, Result,
    backends::{
        Client, MAX_CATALOG, Request, Server, check_catalog, hidden::Hidden, hidden::Overlay,
        index_server, valid_name,
    },
    child::Managed,
};
use serde::Deserialize;
use serde_json::value::RawValue;
use serde_json::{Map, Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    env, fs,
    io::Write,
    path::{Path, PathBuf},
    process::Command,
    time::{Duration, Instant},
};

pub(super) struct Moved {
    pub name: String,
    pub alias: String,
    pub tools: usize,
    pub asks_again: bool,
}

pub(super) struct Built {
    pub catalog: PathBuf,
    /// The new Brisk entry, ready for `Edit::put`.
    pub entry: Hidden,
    pub moved: Vec<Moved>,
    /// Name and reason.
    pub stayed: Vec<(String, String)>,
}

#[derive(Deserialize)]
struct RawDoc {
    #[serde(default)]
    #[allow(dead_code)]
    max_live: Option<Box<RawValue>>,
    servers: BTreeMap<String, Box<RawValue>>,
}

struct Previous {
    manifest: Vec<(String, String)>,
    catalog: Vec<(String, String)>,
    servers: BTreeMap<String, Server>,
    entry_env: BTreeMap<String, Hidden>,
    entry_forward: Vec<String>,
}

fn json_object(entries: &[(String, String)]) -> String {
    let body = entries
        .iter()
        .map(|(name, raw)| {
            format!(
                "{}:{}",
                serde_json::to_string(name).unwrap_or_default(),
                raw
            )
        })
        .collect::<Vec<_>>()
        .join(",");
    format!("{{\"version\":1,\"servers\":{{{body}}}}}")
}

fn raw_entries(text: &str) -> Result<Vec<(String, String)>> {
    let doc: RawDoc = serde_json::from_str(text)
        .map_err(|_| Error::new("catalog", "Cannot read the earlier Brisk list"))?;
    Ok(doc
        .servers
        .into_iter()
        .map(|(name, raw)| (name, raw.get().to_owned()))
        .collect())
}

fn sibling_manifest(catalog: &Path) -> Option<PathBuf> {
    let name = catalog.file_name()?.to_str()?;
    let number = name.strip_prefix("catalog-")?.strip_suffix(".json")?;
    Some(catalog.parent()?.join(format!("manifest-{number}.json")))
}

fn entry_env(kind: &Kind, raw: &str) -> (BTreeMap<String, Hidden>, Vec<String>) {
    let mut env_map = BTreeMap::new();
    let mut forward = Vec::new();
    match kind {
        Kind::Codex => {
            let Ok(doc) = raw.parse::<toml::Table>() else {
                return (env_map, forward);
            };
            if let Some(table) = doc.get("env").and_then(toml::Value::as_table) {
                for (name, value) in table {
                    if let Some(value) = value.as_str() {
                        env_map.insert(name.clone(), Hidden::new(value.to_owned()));
                    }
                }
            }
            if let Some(items) = doc.get("env_vars").and_then(toml::Value::as_array) {
                for item in items {
                    if let Some(name) = item
                        .as_str()
                        .or_else(|| item.get("name").and_then(toml::Value::as_str))
                    {
                        forward.push(name.to_owned());
                    }
                }
            }
        }
        _ => {
            let Ok(value) = serde_json::from_str::<Value>(raw) else {
                return (env_map, forward);
            };
            if let Some(env) = value.get("env").and_then(Value::as_object) {
                for (name, value) in env {
                    if let Some(value) = value.as_str() {
                        env_map.insert(name.clone(), Hidden::new(value.to_owned()));
                    }
                }
            }
        }
    }
    (env_map, forward)
}

fn load_previous(place: &Place) -> Result<Previous> {
    let mut previous = Previous {
        manifest: Vec::new(),
        catalog: Vec::new(),
        servers: BTreeMap::new(),
        entry_env: BTreeMap::new(),
        entry_forward: Vec::new(),
    };
    let Some(brisk) = &place.brisk else {
        return Ok(previous);
    };
    let (env_map, forward) = entry_env(&place.kind, brisk.raw.expose());
    previous.entry_env = env_map;
    previous.entry_forward = forward;
    let Some(catalog_path) = &brisk.catalog else {
        return Ok(previous);
    };
    let manifest_path = sibling_manifest(catalog_path)
        .ok_or_else(|| Error::new("catalog", "Cannot find the earlier Brisk list"))?;
    let manifest_text = fs::read_to_string(&manifest_path)
        .map_err(|_| Error::new("catalog", "Cannot read the earlier Brisk list"))?;
    let catalog_text = fs::read_to_string(catalog_path)
        .map_err(|_| Error::new("catalog", "Cannot read the earlier Brisk list"))?;
    previous.manifest = raw_entries(&manifest_text)?;
    previous.catalog = raw_entries(&catalog_text)?;
    for (alias, raw) in &previous.catalog {
        let server: Server = serde_json::from_str(raw)
            .map_err(|_| Error::new("catalog", "Cannot read the earlier Brisk list"))?;
        previous.servers.insert(alias.clone(), server);
    }
    Ok(previous)
}

fn key_of(name: &str) -> String {
    if cfg!(windows) {
        name.to_ascii_lowercase()
    } else {
        name.to_owned()
    }
}

fn conflict(used: &BTreeMap<String, (String, Hidden)>, name: &str) -> Option<String> {
    used.get(&key_of(name))
        .map(|(stored, _)| format!("another server uses {stored} with a different value"))
}

fn conflicts(
    used: &BTreeMap<String, (String, Hidden)>,
    env_map: &Overlay,
    forward: &[String],
) -> Option<String> {
    for (name, value) in env_map {
        if let Some((_, stored)) = used.get(&key_of(name))
            && !stored.same(value)
        {
            return Some(format!("another server uses {name} with a different value"));
        }
    }
    for name in forward {
        if let Some(reason) = conflict(used, name) {
            return Some(reason);
        }
    }
    None
}

fn remember(used: &mut BTreeMap<String, (String, Hidden)>, overlay: &Overlay) {
    for (name, value) in overlay {
        used.entry(key_of(name)).or_insert_with(|| {
            let copy = Hidden::new(value.expose().to_owned());
            (name.clone(), copy)
        });
    }
}

fn bad_entry() -> Error {
    Error::new("catalog", "Cannot write the Brisk entry")
}

fn string_list(items: &[String]) -> String {
    items
        .iter()
        .map(|s| serde_json::to_string(s).unwrap_or_default())
        .collect::<Vec<_>>()
        .join(", ")
}

fn claude_entry(
    previous: Option<&str>,
    command: &str,
    catalog: &str,
    env_map: &BTreeMap<String, Hidden>,
) -> Result<Hidden> {
    let mut object = match previous {
        Some(raw) => serde_json::from_str::<Value>(raw)
            .ok()
            .and_then(|v| v.as_object().cloned())
            .ok_or_else(bad_entry)?,
        None => Map::new(),
    };
    if previous.is_none() {
        object.insert("type".into(), json!("stdio"));
    }
    object.insert("command".into(), json!(command));
    let mut args: Vec<String> = object
        .get("args")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    if previous.is_none() {
        args = vec!["--catalog".into(), catalog.into(), "mcp".into()];
    } else {
        let mut found = false;
        for i in 0..args.len() {
            if args[i] == "--catalog" {
                if i + 1 < args.len() {
                    args[i + 1] = catalog.to_owned();
                } else {
                    args.push(catalog.to_owned());
                }
                found = true;
                break;
            }
            if args[i].starts_with("--catalog=") {
                args[i] = format!("--catalog={catalog}");
                found = true;
                break;
            }
        }
        if !found {
            let at = args.iter().position(|a| a == "mcp").unwrap_or(args.len());
            args.insert(at, "--catalog".into());
            args.insert(at + 1, catalog.into());
        }
    }
    object.insert("args".into(), json!(args));
    if !env_map.is_empty() {
        let mut env_object = object
            .get("env")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        for (name, value) in env_map {
            env_object.insert(name.clone(), Value::String(value.expose().to_owned()));
        }
        object.insert("env".into(), Value::Object(env_object));
    }
    serde_json::to_string(&Value::Object(object))
        .map(Hidden::new)
        .map_err(|_| bad_entry())
}

fn toml_array(items: &[String]) -> toml_edit::Array {
    let mut array = toml_edit::Array::new();
    for item in items {
        array.push(item.as_str());
    }
    array
}

fn codex_entry(
    previous: Option<&str>,
    command: &str,
    catalog: &str,
    env_map: &BTreeMap<String, Hidden>,
    forward: &[String],
) -> Result<Hidden> {
    let Some(raw) = previous else {
        let mut lines = vec![
            format!("command = {}", string_list(&[command.to_owned()])),
            format!(
                "args = [{}]",
                string_list(&["--catalog".into(), catalog.into(), "mcp".into()])
            ),
        ];
        if !env_map.is_empty() {
            let pairs = env_map
                .iter()
                .map(|(name, value)| {
                    format!(
                        "{name} = {}",
                        serde_json::to_string(value.expose()).unwrap_or_default()
                    )
                })
                .collect::<Vec<_>>()
                .join(", ");
            lines.push(format!("env = {{ {pairs} }}"));
        }
        if !forward.is_empty() {
            lines.push(format!("env_vars = [{}]", string_list(forward)));
        }
        return Ok(Hidden::new(lines.join("\n")));
    };
    let mut doc: toml_edit::DocumentMut = raw.parse().map_err(|_| bad_entry())?;
    let table = doc.as_table_mut();
    table.insert(
        "command",
        toml_edit::Item::Value(toml_edit::Value::from(command)),
    );
    let mut args: Vec<String> = table
        .get("args")
        .and_then(|item| item.as_array())
        .map(|array| {
            array
                .iter()
                .filter_map(|value| value.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default();
    let mut found = false;
    for i in 0..args.len() {
        if args[i] == "--catalog" {
            if i + 1 < args.len() {
                args[i + 1] = catalog.to_owned();
            } else {
                args.push(catalog.to_owned());
            }
            found = true;
            break;
        }
        if args[i].starts_with("--catalog=") {
            args[i] = format!("--catalog={catalog}");
            found = true;
            break;
        }
    }
    if !found {
        let at = args.iter().position(|a| a == "mcp").unwrap_or(args.len());
        args.insert(at, "--catalog".into());
        args.insert(at + 1, catalog.into());
    }
    table.insert(
        "args",
        toml_edit::Item::Value(toml_edit::Value::Array(toml_array(&args))),
    );
    if !env_map.is_empty() {
        let mut inline = toml_edit::InlineTable::new();
        for (name, value) in env_map {
            inline.insert(name, toml_edit::Value::from(value.expose()));
        }
        table.insert(
            "env",
            toml_edit::Item::Value(toml_edit::Value::InlineTable(inline)),
        );
    }
    if !forward.is_empty() {
        table.insert(
            "env_vars",
            toml_edit::Item::Value(toml_edit::Value::Array(toml_array(forward))),
        );
    }
    Ok(Hidden::new(doc.to_string()))
}

fn entry_text(
    kind: &Kind,
    previous: Option<&str>,
    command: &str,
    catalog: &str,
    env_map: &BTreeMap<String, Hidden>,
    forward: &[String],
) -> Result<Hidden> {
    match kind {
        Kind::Codex => codex_entry(previous, command, catalog, env_map, forward),
        _ => claude_entry(previous, command, catalog, env_map),
    }
}

fn client_name(kind: &Kind) -> &'static str {
    match kind {
        Kind::Codex => "Codex",
        _ => "Claude Code",
    }
}

fn write_new(path: &Path, bytes: &[u8]) -> Result<()> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    fs::create_dir_all(parent)?;
    let mut temp = tempfile::NamedTempFile::new_in(parent)?;
    temp.write_all(bytes)?;
    temp.as_file().sync_all()?;
    temp.persist_noclobber(path)
        .map_err(|e| Error::from(e.error))?;
    Ok(())
}

fn valid_env_name(name: &str) -> bool {
    !name.is_empty() && !name.contains(['=', char::from(0)])
}

fn entry_has_tools(
    root: &Path,
    command: &str,
    args: &[String],
    env_map: &BTreeMap<String, Hidden>,
    moved: &[(String, &Server)],
) -> bool {
    if env_map.keys().any(|name| !valid_env_name(name)) {
        return false;
    }
    let mut cmd = Command::new(command);
    cmd.args(args).current_dir(root);
    for (name, value) in env_map {
        cmd.env(name, value.expose());
    }
    let mut input = String::new();
    input.push_str(&json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"brisk","version":"switch"}}}).to_string());
    input.push('\n');
    input.push_str(&json!({"jsonrpc":"2.0","method":"notifications/initialized"}).to_string());
    input.push('\n');
    input.push_str(&json!({"jsonrpc":"2.0","id":2,"method":"tools/list","params":{}}).to_string());
    input.push('\n');
    let deadline = Instant::now() + Duration::from_secs(15);
    let timeout = || Error::new("timeout", "Backend timed out.");
    let captured = match Managed::capture(
        cmd,
        Some(input.into_bytes()),
        4 * 1024 * 1024,
        deadline,
        timeout,
    ) {
        Ok(captured) => captured,
        Err(_) => return false,
    };
    let crate::child::Captured::Complete(status, bytes) = captured else {
        return false;
    };
    if !status.success() {
        return false;
    }
    let text = String::from_utf8_lossy(&bytes);
    let mut initialized = false;
    let mut listed: Option<Vec<Value>> = None;
    for line in text.lines() {
        let Ok(message) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        match message.get("id").and_then(Value::as_u64) {
            Some(1) if message.get("result").is_some() => initialized = true,
            Some(2) => {
                if let Some(items) = message["result"]["tools"].as_array() {
                    listed = Some(items.clone());
                }
            }
            _ => {}
        }
    }
    if !initialized {
        return false;
    }
    let Some(items) = listed else {
        return false;
    };
    let mut tools = Map::new();
    for item in items {
        if let Some(name) = item.get("name").and_then(Value::as_str) {
            tools.insert(name.to_owned(), item);
        }
    }
    for (alias, server) in moved {
        let Ok(server_value) = serde_json::to_value(server) else {
            return false;
        };
        let Some(catalog_tools) = server_value["tools"].as_object() else {
            return false;
        };
        for (tool_name, schema) in catalog_tools {
            let public = format!("{alias}__{tool_name}");
            let Some(found) = tools.get(&public) else {
                return false;
            };
            let mut expected = schema.clone();
            expected["name"] = json!(public);
            if expected.get("annotations").is_none() {
                expected["annotations"] =
                    json!({"readOnlyHint":false,"destructiveHint":true,"openWorldHint":true});
            }
            for key in ["description", "inputSchema", "annotations"] {
                if found.get(key) != expected.get(key) {
                    return false;
                }
            }
        }
    }
    true
}

/// Returns `None` when nothing moves.
pub(super) fn build(
    place: &Place,
    rules: &Rules,
    root: &Path,
    out: &Path,
) -> Result<Option<Built>> {
    let mut previous = load_previous(place)?;
    let entry_name = place.kind.entry_name();
    let mut stayed: Vec<(String, String)> = place
        .servers
        .iter()
        .filter_map(|server| match &server.state {
            State::Stay(reason) => Some((server.name.clone(), reason.clone())),
            State::Move { .. } => None,
        })
        .collect();
    let mut used: BTreeMap<String, (String, Hidden)> = BTreeMap::new();
    for (name, value) in &previous.entry_env {
        used.insert(
            key_of(name),
            (name.clone(), Hidden::new(value.expose().to_owned())),
        );
    }
    let mut used_forward: BTreeSet<String> = previous
        .entry_forward
        .iter()
        .map(|name| key_of(name))
        .collect();
    let mut merged_env = BTreeMap::new();
    for (name, value) in std::mem::take(&mut previous.entry_env) {
        merged_env.insert(name, value);
    }
    let mut merged_forward: BTreeMap<String, String> = BTreeMap::new();
    for name in &previous.entry_forward {
        merged_forward.insert(key_of(name), name.clone());
    }
    let mut servers = previous.servers.clone();
    let mut manifest_entries = previous.manifest;
    let mut catalog_entries = previous.catalog;
    let mut moved = Vec::new();
    let mut moved_servers: Vec<(String, Server)> = Vec::new();

    for server in &place.servers {
        let State::Move {
            launch,
            env,
            forward,
        } = &server.state
        else {
            continue;
        };
        let mut reason = None;
        if let Some(why) = conflicts(&used, env, &forward.iter().cloned().collect::<Vec<_>>()) {
            reason = Some(why);
        }
        if reason.is_none()
            && let Some(name) = env.keys().find(|name| used_forward.contains(&key_of(name)))
        {
            reason = Some(format!("another server gets {name} from the environment"));
        }
        if let Some(why) = reason {
            stayed.push((server.name.clone(), why));
            continue;
        }
        let overlay: Overlay = env
            .iter()
            .map(|(k, v)| (k.clone(), Hidden::new(v.expose().to_owned())))
            .collect();
        let probe_server = launch.server();
        let probed = Client::start_with(std::sync::Arc::new(probe_server), root, None, &overlay)
            .ok()
            .and_then(|client| client.request(Request::Probe).into_result().ok());
        let Some(probed) = probed else {
            stayed.push((server.name.clone(), "it did not start".into()));
            continue;
        };
        let Some(probed_name) = probed["name"].as_str().map(str::to_owned) else {
            stayed.push((server.name.clone(), "it did not start".into()));
            continue;
        };
        let Some(probe_tools) = probed["tools"].as_object() else {
            stayed.push((server.name.clone(), "it did not start".into()));
            continue;
        };
        let tools: Vec<String> = probe_tools.keys().cloned().collect();
        let mut bad = None;
        for tool in &tools {
            if !valid_name(tool) {
                bad = Some(format!(
                    "its tool `{}` has a name Brisk cannot use",
                    clean(tool)
                ));
                break;
            }
            if format!("mcp__{entry_name}__{}__{tool}", server.alias).len() > 128 {
                bad = Some(format!(
                    "its tool `{}` would have a name over 128 characters",
                    clean(tool)
                ));
                break;
            }
        }
        if let Some(why) = bad {
            stayed.push((server.name.clone(), why));
            continue;
        }
        if let Some(why) = rules.stays(&server.name, entry_name, &server.alias, &tools) {
            stayed.push((server.name.clone(), why));
            continue;
        }
        let asks_again = rules.asks_again(&server.name, &tools);
        let mut candidate = launch.server();
        candidate.server_name = probed_name;
        candidate.extras = true;
        candidate.timeout_ms = 300_000;
        candidate.idle_ms = 60_000;
        candidate.allow = tools.clone();
        let indexed = match index_server(&server.alias, &candidate, root, &overlay) {
            Ok(indexed) => indexed,
            Err(e) => {
                stayed.push((server.name.clone(), clean(&e.message)));
                continue;
            }
        };
        let clash = servers
            .values()
            .chain(moved_servers.iter().map(|(_, s)| s))
            .find_map(|existing| indexed.offered.clash(&existing.offered));
        if let Some(address) = clash {
            stayed.push((
                server.name.clone(),
                format!(
                    "another server already claims the address {}",
                    clean(&address)
                ),
            ));
            continue;
        }
        let mut candidate_servers = servers.clone();
        candidate_servers.insert(server.alias.clone(), indexed.clone());
        let mut source = indexed.clone();
        source.tools.clear();
        source.actions.clear();
        source.offered = Default::default();
        let indexed_raw = serde_json::to_string(&indexed).map_err(|_| bad_entry())?;
        let source_raw = serde_json::to_string(&source).map_err(|_| bad_entry())?;
        let mut candidate_catalog = catalog_entries.clone();
        candidate_catalog.push((server.alias.clone(), indexed_raw.clone()));
        let catalog_bytes = json_object(&candidate_catalog);
        let fits = check_catalog(&candidate_servers).is_ok()
            && catalog_bytes.len() <= MAX_CATALOG
            && crate::document::check_complexity(catalog_bytes.as_bytes()).is_ok();
        if !fits {
            stayed.push((server.name.clone(), "Brisk's list is full".into()));
            continue;
        }
        remember(&mut used, &overlay);
        for (name, value) in env {
            merged_env.insert(name.clone(), Hidden::new(value.expose().to_owned()));
            used.entry(key_of(name))
                .or_insert_with(|| (name.clone(), Hidden::new(value.expose().to_owned())));
        }
        for name in forward {
            used_forward.insert(key_of(name));
            merged_forward.insert(key_of(name), name.clone());
        }
        servers.insert(server.alias.clone(), indexed.clone());
        moved_servers.push((server.alias.clone(), indexed));
        manifest_entries.push((server.alias.clone(), source_raw));
        catalog_entries.push((server.alias.clone(), indexed_raw));
        moved.push(Moved {
            name: server.name.clone(),
            alias: server.alias.clone(),
            tools: tools.len(),
            asks_again,
        });
    }

    if moved.is_empty() {
        return Ok(Some(Built {
            catalog: PathBuf::new(),
            entry: Hidden::new(String::new()),
            moved,
            stayed,
        }));
    }

    let exe = env::current_exe()?.canonicalize()?;
    let command = output::path_arg(&exe)?.to_owned();
    fs::create_dir_all(out)?;
    let (manifest_path, catalog_path) = output::next_pair(out)?;
    let catalog_arg = output::path_arg(&catalog_path)?.to_owned();
    let forward: Vec<String> = merged_forward.into_values().collect();
    let entry = entry_text(
        &place.kind,
        place.brisk.as_ref().map(|p| p.raw.expose()),
        &command,
        &catalog_arg,
        &merged_env,
        &forward,
    )?;
    let manifest_bytes = json_object(&manifest_entries);
    let catalog_bytes = json_object(&catalog_entries);
    write_new(&manifest_path, manifest_bytes.as_bytes())?;
    if let Err(e) = write_new(&catalog_path, catalog_bytes.as_bytes()) {
        let _ = fs::remove_file(&manifest_path);
        return Err(e);
    }
    let test_args = vec![
        "--catalog".to_owned(),
        catalog_arg.clone(),
        "mcp".to_owned(),
    ];
    let expected: Vec<(String, &Server)> =
        moved_servers.iter().map(|(a, s)| (a.clone(), s)).collect();
    let tested = entry_has_tools(root, &command, &test_args, &merged_env, &expected);
    if !tested {
        let _ = fs::remove_file(&manifest_path);
        let _ = fs::remove_file(&catalog_path);
        let client = client_name(&place.kind);
        return Err(Error::new(
            "backend",
            format!("The new Brisk entry did not pass its test. {client} stays as it is."),
        ));
    }
    Ok(Some(Built {
        catalog: super::super::sources::client_path(&catalog_path).to_path_buf(),
        entry,
        moved,
        stayed,
    }))
}
