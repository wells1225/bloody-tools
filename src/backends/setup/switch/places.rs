//! The settings Bloody Tools can switch, and which servers can move.
use super::super::{
    clean,
    launch::{Entry, Launch},
    sources,
};
use super::guard::Rules;
use crate::backends::{
    client::INHERITED,
    hidden::{Hidden, Overlay},
};
use crate::change;
use serde_json::Value as Json;
use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
};

const BAD_JSON: &str = "the settings file is not valid JSON";

#[derive(Clone, PartialEq)]
pub(super) enum Kind {
    ClaudeUser,
    /// The key under `projects`, exactly as the file spells it.
    ClaudeProject(String),
    Codex,
}

impl Kind {
    /// The name of Bloody Tools' own entry. A project's `bloody-tools` would hide the one for all projects.
    pub fn entry_name(&self) -> &'static str {
        match self {
            Self::ClaudeProject(_) => "bloody-tools-project",
            Self::ClaudeUser | Self::Codex => "bloody-tools",
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Client {
    Claude,
    Codex,
}

pub(super) enum State {
    Move {
        launch: Box<Launch>,
        /// Values from the entry's `env`.
        env: Overlay,
        /// Names from Codex `env_vars`. Their values come from the environment.
        forward: BTreeSet<String>,
    },
    /// Why the server stays where it is, in plain words.
    Stay(String),
}

pub(super) struct Found {
    pub name: String,
    pub alias: String,
    pub raw: Hidden,
    pub state: State,
}

/// Bloody Tools' own entry from an earlier setup or switch.
pub(super) struct Previous {
    pub raw: Hidden,
    /// Set only when Bloody Tools setup or switch wrote the catalog.
    pub catalog: Option<PathBuf>,
}

pub(super) struct Place {
    pub kind: Kind,
    pub file: PathBuf,
    pub text: Hidden,
    pub servers: Vec<Found>,
    pub bloody_tools: Option<Previous>,
    /// Why nothing here can move, in plain words.
    pub blocked: Option<String>,
}

pub(super) struct Shape {
    keys: Vec<String>,
    pub command: String,
    pub args: Vec<String>,
    pub cwd: Option<String>,
    env: Vec<(String, Option<String>)>,
    env_vars: Vec<String>,
    env_var_bad: bool,
    url: bool,
    transport_bad: bool,
    enabled_off: bool,
    pub(super) malformed: bool,
}

impl Shape {
    pub fn remote(&self) -> bool {
        self.url || self.transport_bad
    }

    /// The `env` values and the `env_vars` names.
    pub fn environment(self) -> (Overlay, BTreeSet<String>) {
        let values = self
            .env
            .into_iter()
            .filter_map(|(name, value)| Some((name, Hidden::new(value?))));
        (values.collect(), self.env_vars.into_iter().collect())
    }
}

/// Reads an entry of either client. TOML becomes JSON first, so both follow the same rules.
pub(super) fn shape(kind: &Kind, raw: &str) -> Option<Shape> {
    let value = match kind {
        Kind::Codex => serde_json::to_value(toml::from_str::<toml::Table>(raw).ok()?).ok()?,
        _ => serde_json::from_str(raw).ok()?,
    };
    let map = value.as_object()?;
    let mut shape = Shape {
        keys: map.keys().cloned().collect(),
        command: map
            .get("command")
            .and_then(Json::as_str)
            .unwrap_or_default()
            .to_owned(),
        args: vec![],
        cwd: map.get("cwd").and_then(Json::as_str).map(str::to_owned),
        env: vec![],
        env_vars: vec![],
        env_var_bad: false,
        url: map.get("url").is_some_and(|value| !value.is_null()),
        transport_bad: map
            .get("type")
            .is_some_and(|value| !value.is_null() && value != "stdio"),
        enabled_off: map.get("enabled") == Some(&Json::Bool(false)),
        malformed: false,
    };
    let mut list = |key: &str, read: fn(&Json) -> Option<&str>| {
        let items = match map.get(key) {
            None => return vec![],
            Some(value) => value.as_array().map_or(&[][..], Vec::as_slice),
        };
        let texts: Vec<_> = items.iter().filter_map(read).map(str::to_owned).collect();
        shape.malformed |= !map[key].is_array() || texts.len() != items.len();
        texts
    };
    let args = list("args", Json::as_str);
    let env_vars = list("env_vars", |item| {
        item.as_str().or_else(|| item.get("name")?.as_str())
    });
    if let Some(items) = map.get("env_vars").and_then(Json::as_array) {
        shape.env_var_bad = items.iter().any(|item| {
            item.get("source")
                .is_some_and(|source| !source.is_null() && source != "local")
        });
    }
    shape.args = args;
    shape.env_vars = env_vars;
    match map.get("env") {
        None => {}
        Some(Json::Object(items)) => {
            shape.env = items
                .iter()
                .map(|(name, value)| (name.clone(), value.as_str().map(str::to_owned)))
                .collect();
        }
        Some(_) => shape.malformed = true,
    }
    Some(shape)
}

fn known(kind: &Kind, key: &str) -> bool {
    match kind {
        Kind::Codex => matches!(
            key,
            "command" | "args" | "env" | "env_vars" | "cwd" | "enabled"
        ),
        _ => matches!(key, "type" | "command" | "args" | "env"),
    }
}

fn inherited(name: &str) -> bool {
    INHERITED.iter().any(|item| {
        if cfg!(windows) {
            item.eq_ignore_ascii_case(name)
        } else {
            *item == name
        }
    })
}

fn browser_name(name: &str) -> bool {
    let rest = name
        .strip_prefix("@playwright/mcp")
        .or_else(|| name.strip_prefix("chrome-devtools-mcp"));
    rest.is_some_and(|rest| rest.is_empty() || rest.starts_with('@'))
}

fn browser_arg(arg: &str) -> bool {
    browser_name(arg)
        || arg
            .split_once('=')
            .is_some_and(|(_, value)| browser_name(value))
}

fn browser_command(command: &str) -> bool {
    Path::new(command)
        .file_stem()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.eq_ignore_ascii_case("chrome-devtools-mcp"))
}

fn plain_resolve_reason(reason: &'static str) -> String {
    match reason {
        "arguments may contain a secret" => "its arguments may contain a key".into(),
        "unresolved variable in command or arguments" => {
            "its command or arguments use a variable Bloody Tools cannot fill in".into()
        }
        "cwd must be an existing absolute directory" => "its working folder does not exist".into(),
        "invalid or too many arguments" => "its arguments are not valid".into(),
        "executable unavailable" | "command not found on PATH" => {
            "Bloody Tools cannot find the program it runs".into()
        }
        "use an absolute command or a name on PATH" => {
            "use an absolute command or a name on PATH".into()
        }
        "Bloody Tools runs local stdio servers only" => {
            "it is a web server, and Bloody Tools runs programs on this computer only".into()
        }
        "disabled in client" => "it is turned off".into(),
        other => other.to_owned(),
    }
}

/// What decides about a server besides its own entry.
struct Around<'a> {
    root: &'a Path,
    out: &'a Path,
    keep: &'a BTreeSet<String>,
    disabled: &'a BTreeSet<String>,
    /// Server names of the other scope of the same client: projects for the user's place, and back.
    elsewhere: &'a BTreeSet<String>,
}

fn classify(kind: &Kind, name: &str, raw: &str, around: &Around<'_>) -> State {
    if around.keep.contains(name) {
        return State::Stay("you asked to keep it".into());
    }
    let Some(shape) = shape(kind, raw) else {
        return State::Stay("invalid server configuration".into());
    };
    if shape.remote() {
        return State::Stay(
            "it is a web server, and Bloody Tools runs programs on this computer only".into(),
        );
    }
    if shape.enabled_off || around.disabled.contains(name) {
        return State::Stay("it is turned off".into());
    }
    if let Some(key) = shape.keys.iter().find(|key| !known(kind, key)) {
        return State::Stay(format!(
            "it uses the setting `{}`, which Bloody Tools cannot carry over",
            clean(key)
        ));
    }
    for (env_name, value) in &shape.env {
        match value {
            None => {
                return State::Stay(format!(
                    "it sets {}, and its value is not text",
                    clean(env_name)
                ));
            }
            Some(value) if value.contains("${") => {
                return State::Stay(format!(
                    "it sets {}, and its value uses a variable Bloody Tools cannot fill in",
                    clean(env_name)
                ));
            }
            Some(_) => (),
        }
    }
    for env_name in shape
        .env
        .iter()
        .map(|(name, _)| name)
        .chain(shape.env_vars.iter())
    {
        if inherited(env_name) {
            return State::Stay(format!(
                "it sets {}, which every server would then get",
                clean(env_name)
            ));
        }
    }
    if browser_command(&shape.command) || shape.args.iter().any(|arg| browser_arg(arg)) {
        return State::Stay("it keeps a browser open, and Bloody Tools closes idle servers".into());
    }
    if shape.malformed {
        return State::Stay("invalid server configuration".into());
    }
    let entry: Option<Entry> = match kind {
        Kind::Codex => toml::from_str(raw).ok(),
        _ => serde_json::from_str(raw).ok(),
    };
    let Some(entry) = entry else {
        return State::Stay("invalid server configuration".into());
    };
    let launch = match entry.resolve() {
        Ok(launch) => launch,
        Err(reason) => return State::Stay(plain_resolve_reason(reason)),
    };
    if around.elsewhere.contains(name) {
        // A project's entry hides the one for all projects. Moving either would show both.
        return State::Stay(match kind {
            Kind::ClaudeUser => "another project has its own server with the same name".into(),
            _ => "you also have a server with the same name for all projects".into(),
        });
    }
    let (env, forward) = shape.environment();
    State::Move {
        launch: Box::new(launch),
        env,
        forward,
    }
}

fn same_dir(left: &Path, right: &Path) -> bool {
    same_file::is_same_file(left, right)
        .unwrap_or_else(|_| sources::client_path(left) == sources::client_path(right))
}

/// The manifest that setup or switch wrote together with this catalog.
pub(super) fn manifest_path(catalog: &Path) -> Option<PathBuf> {
    let number = catalog
        .file_name()?
        .to_str()?
        .strip_prefix("catalog-")?
        .strip_suffix(".json")?;
    (!number.is_empty() && number.bytes().all(|b| b.is_ascii_digit()))
        .then(|| catalog.with_file_name(format!("manifest-{number}.json")))
}

fn own_catalog(path: &Path, out: &Path) -> bool {
    !network_or_device(path)
        && path.parent().is_some_and(|parent| same_dir(parent, out))
        && manifest_path(path).is_some_and(|manifest| manifest.is_file())
}

fn runs_bloody_tools(command: &str) -> bool {
    Path::new(command)
        .file_stem()
        .and_then(|name| name.to_str())
        .and_then(|name| {
            Some(
                name.to_ascii_lowercase()
                    .strip_prefix("bloody-tools")?
                    .to_owned(),
            )
        })
        .is_some_and(|rest| !rest.starts_with(char::is_alphabetic))
}

fn bloody_tools_entry(kind: &Kind, raw: &str, out: &Path) -> Result<Option<PathBuf>, String> {
    let shape = shape(kind, raw)
        .filter(|shape| !shape.malformed && shape.env.iter().all(|(_, value)| value.is_some()))
        .ok_or_else(|| "its Bloody Tools entry cannot be read".to_owned())?;
    if let Some(key) = shape.keys.iter().find(|key| !known(kind, key)) {
        return Err(format!(
            "its Bloody Tools entry uses the setting `{}`, which Bloody Tools cannot carry over",
            clean(key)
        ));
    }
    if shape.remote() {
        return Err("its Bloody Tools entry is not a local stdio server".into());
    }
    if shape.enabled_off {
        return Err("its Bloody Tools entry is turned off".into());
    }
    if shape.env_var_bad {
        return Err("its Bloody Tools entry forwards a remote environment variable".into());
    }
    let mut catalog = None;
    let mut saw_mcp = false;
    let mut i = 0;
    while i < shape.args.len() {
        let arg = &shape.args[i];
        if arg == "--catalog" {
            if catalog.is_some() {
                return Err("its Bloody Tools entry has more than one --catalog".into());
            }
            i += 1;
            let Some(path) = shape.args.get(i).filter(|path| !path.is_empty()) else {
                return Err("its Bloody Tools entry has --catalog without a path".into());
            };
            catalog = Some(PathBuf::from(path));
        } else if let Some(path) = arg.strip_prefix("--catalog=") {
            if catalog.is_some() {
                return Err("its Bloody Tools entry has more than one --catalog".into());
            }
            if path.is_empty() {
                return Err("its Bloody Tools entry has --catalog without a path".into());
            }
            catalog = Some(PathBuf::from(path));
        } else if arg.starts_with("--") {
            let flag = arg.split('=').next().unwrap_or(arg);
            return Err(format!(
                "its Bloody Tools entry uses `{}`, which bloody-tools switch cannot carry over",
                clean(flag)
            ));
        } else if arg == "mcp" && !saw_mcp {
            saw_mcp = true;
        } else {
            return Err("its Bloody Tools entry has an argument Bloody Tools did not write".into());
        }
        i += 1;
    }
    if let Some(path) = &catalog
        && !own_catalog(path, out)
    {
        return Err("its Bloody Tools entry uses a catalog Bloody Tools did not write".into());
    }
    if !runs_bloody_tools(&shape.command) {
        return Err(format!(
            "its entry `{}` runs another program",
            kind.entry_name()
        ));
    }
    if !saw_mcp {
        return Err("its Bloody Tools entry is missing the mcp argument".into());
    }
    Ok(catalog)
}

fn manifest_aliases(previous: &Option<Previous>) -> BTreeSet<String> {
    let read = || {
        let manifest = manifest_path(previous.as_ref()?.catalog.as_ref()?)?;
        let file = crate::workspace::regular(&manifest).ok()?;
        let bytes = crate::workspace::limited(file, crate::backends::MAX_CATALOG).ok()?;
        let value: Json = serde_json::from_slice(crate::without_bom(&bytes)).ok()?;
        Some(value["servers"].as_object()?.keys().cloned().collect())
    };
    read().unwrap_or_default()
}

fn next_alias(name: &str, used: &mut BTreeSet<String>) -> String {
    let base = sources::alias(name);
    let mut alias = base.clone();
    let mut suffix = 2;
    while used.contains(&alias) {
        alias = format!("{base}-{suffix}");
        suffix += 1;
    }
    used.insert(alias.clone());
    alias
}

struct Overview {
    matching: Vec<String>,
    disabled: BTreeSet<String>,
    project_servers: BTreeSet<String>,
    project_bloody_tools: Option<String>,
}

pub(super) fn network_or_device(path: &Path) -> bool {
    use std::path::{Component, Prefix};
    matches!(
        path.components().next(),
        Some(Component::Prefix(prefix))
            if !matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_))
    )
}

fn overview(root: &Path, text: &str) -> Result<Overview, &'static str> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let value: Json = serde_json::from_str(text).map_err(|_| BAD_JSON)?;
    let Some(obj) = value.as_object() else {
        return Err(BAD_JSON);
    };
    let mut out = Overview {
        matching: vec![],
        disabled: BTreeSet::new(),
        project_servers: BTreeSet::new(),
        project_bloody_tools: None,
    };
    if let Some(projects) = obj.get("projects") {
        let Some(projects) = projects.as_object() else {
            return Err(BAD_JSON);
        };
        for (key, value) in projects {
            let Some(value) = value.as_object() else {
                continue;
            };
            let folder = Path::new(key);
            if sources::matches_root(key, root)
                || (folder.is_absolute()
                    && !network_or_device(folder)
                    && same_file::is_same_file(key, root).unwrap_or(false))
            {
                out.matching.push(key.clone());
            }
            if let Some(servers) = value.get("mcpServers") {
                let Some(servers) = servers.as_object() else {
                    return Err(BAD_JSON);
                };
                for name in servers.keys() {
                    out.project_servers.insert(name.clone());
                    if name == "bloody-tools" && out.project_bloody_tools.is_none() {
                        out.project_bloody_tools = Some(key.clone());
                    }
                }
            }
            if let Some(disabled) = value.get("disabledMcpServers").and_then(Json::as_array) {
                for name in disabled {
                    if let Some(name) = name.as_str() {
                        out.disabled.insert(name.to_owned());
                    }
                }
            }
        }
    }
    Ok(out)
}

fn stays_as_it_is(client: &str, why: &str) -> String {
    format!(
        "{why}. {client} stays as it is. Run `bloody-tools setup` to print the steps to do it by hand."
    )
}

enum Read {
    Missing,
    Text(String),
    Blocked(String),
}

fn read_settings(path: &Path, client: &str) -> Read {
    match sources::read(path) {
        Err("file not found") => Read::Missing,
        Err(why) => Read::Blocked(stays_as_it_is(client, why)),
        Ok(bytes) => match String::from_utf8(bytes) {
            Ok(text) => Read::Text(text),
            Err(_) => Read::Blocked(stays_as_it_is(
                client,
                "the settings file is not valid UTF-8",
            )),
        },
    }
}

fn real_file(path: &Path) -> PathBuf {
    fs::canonicalize(path)
        .map(|real| sources::client_path(&real).to_path_buf())
        .unwrap_or_else(|_| path.to_path_buf())
}

fn empty_blocked(kind: Kind, file: PathBuf, reason: String) -> Place {
    Place {
        kind,
        file,
        text: Hidden::new(String::new()),
        servers: vec![],
        bloody_tools: None,
        blocked: Some(reason),
    }
}

/// `None` when there is nothing but Bloody Tools itself.
fn build_place(
    kind: Kind,
    file: &Path,
    text: &str,
    mut entries: Vec<(String, Hidden)>,
    around: &Around<'_>,
    early_block: Option<String>,
) -> Option<Place> {
    let mut blocked = early_block;
    let mut bloody_tools = None;
    let entry_name = kind.entry_name();
    if let Some(index) = entries.iter().position(|(name, _)| name == entry_name) {
        let (_, raw) = entries.remove(index);
        match bloody_tools_entry(&kind, raw.expose(), around.out) {
            Ok(catalog) => bloody_tools = Some(Previous { raw, catalog }),
            Err(reason) => {
                bloody_tools = Some(Previous { raw, catalog: None });
                if blocked.is_none() {
                    blocked = Some(reason);
                }
            }
        }
    }
    if entries.is_empty() {
        return None;
    }
    if blocked.is_none() && around.disabled.contains(entry_name) {
        blocked = Some(format!("`{entry_name}` is turned off in a project"));
    }
    let mut used = manifest_aliases(&bloody_tools);
    let mut servers = Vec::new();
    for (name, raw) in entries {
        let alias = next_alias(&name, &mut used);
        let state = classify(&kind, &name, raw.expose(), around);
        servers.push(Found {
            name,
            alias,
            raw,
            state,
        });
    }
    let mut place = Place {
        kind,
        file: file.to_path_buf(),
        text: Hidden::new(text.to_owned()),
        servers,
        bloody_tools,
        blocked,
    };
    if place.blocked.is_none() {
        match Rules::load(&place, around.root) {
            Ok(rules) => {
                for server in &mut place.servers {
                    if matches!(server.state, State::Move { .. })
                        && let Some(reason) = rules.mentions(&server.name)
                    {
                        server.state = State::Stay(clean(&reason));
                    }
                }
            }
            Err(reason) => place.blocked = Some(reason),
        }
    }
    if place.blocked.is_none()
        && let Err(why) = try_edit(&place)
    {
        place.blocked = Some(stays_as_it_is(super::label(&place.kind).0, why));
    }
    if place.blocked.is_some() {
        for server in &mut place.servers {
            server.state = State::Stay("nothing here can move".into());
        }
    }
    Some(place)
}

/// Finds settings that cannot be edited exactly before any server starts.
fn try_edit(place: &Place) -> Result<(), &'static str> {
    let moving = |server: &&Found| matches!(server.state, State::Move { .. });
    let remove: Vec<_> = place.servers.iter().filter(moving).collect();
    if remove.is_empty() {
        return Ok(());
    }
    let entry = Hidden::new(match place.kind {
        Kind::Codex => "command = \"bloody-tools\"".into(),
        _ => r#"{"command":"bloody-tools"}"#.into(),
    });
    let edit = super::Edit {
        remove: remove.iter().map(|server| server.name.as_str()).collect(),
        put: vec![(place.kind.entry_name(), &entry)],
    };
    super::edit(&place.kind, place.text.expose(), &edit).map(drop)
}

#[derive(Default)]
pub(super) struct Selection {
    pub places: Vec<Place>,
    pub project_servers_elsewhere: bool,
}

fn load_claude(selection: &mut Selection, root: &Path, out: &Path, keep: &BTreeSet<String>) {
    let places = &mut selection.places;
    let Some(path) = sources::claude_path() else {
        return;
    };
    let file = real_file(&path);
    let text = match read_settings(&file, "Claude Code") {
        Read::Missing => return,
        Read::Text(text) => text,
        Read::Blocked(reason) => {
            places.push(empty_blocked(Kind::ClaudeUser, file, reason));
            return;
        }
    };
    let top = super::entries(&Kind::ClaudeUser, &text);
    let info = overview(root, &text);
    let (top, info) = match (top, info) {
        (Ok(top), Ok(info)) => (top, info),
        (Err(why), _) | (_, Err(why)) => {
            places.push(empty_blocked(
                Kind::ClaudeUser,
                file,
                stays_as_it_is("Claude Code", why),
            ));
            return;
        }
    };
    let file_problem = change::replaceable(&file)
        .err()
        .map(|e| stays_as_it_is("Claude Code", &e.message));
    let user_servers = top.iter().map(|(name, _)| name.clone()).collect();
    let around = Around {
        root,
        out,
        keep,
        disabled: &info.disabled,
        elsewhere: &info.project_servers,
    };
    let block = file_problem.clone().or_else(|| {
        info.project_bloody_tools.as_ref().map(|project| {
            format!(
                "the project {} has its own `bloody-tools` entry",
                clean(project)
            )
        })
    });
    places.extend(build_place(
        Kind::ClaudeUser,
        &file,
        &text,
        top,
        &around,
        block,
    ));
    let around = Around {
        elsewhere: &user_servers,
        ..around
    };
    let block = file_problem.or_else(|| {
        (info.matching.len() > 1).then(|| "two project entries match this folder".into())
    });
    selection.project_servers_elsewhere = info
        .project_servers
        .iter()
        .any(|name| name != "bloody-tools-project");
    for key in info.matching {
        let kind = Kind::ClaudeProject(key);
        let entries = super::entries(&kind, &text);
        if matches!(&entries, Ok(entries) if entries.is_empty()) {
            continue;
        }
        selection.project_servers_elsewhere = false;
        let place = match entries {
            Ok(entries) => build_place(kind, &file, &text, entries, &around, block.clone()),
            Err(why) => Some(empty_blocked(
                kind,
                file.clone(),
                stays_as_it_is("Claude Code", why),
            )),
        };
        if place.is_some() {
            places.extend(place);
            break;
        }
    }
}

fn load_codex(places: &mut Vec<Place>, root: &Path, out: &Path, keep: &BTreeSet<String>) {
    let Some(path) = sources::codex_path() else {
        return;
    };
    let file = real_file(&path);
    let text = match read_settings(&file, "Codex") {
        Read::Missing => return,
        Read::Text(text) => text,
        Read::Blocked(reason) => {
            places.push(empty_blocked(Kind::Codex, file, reason));
            return;
        }
    };
    let entries = match super::entries(&Kind::Codex, &text) {
        Ok(entries) => entries,
        Err(why) => {
            places.push(empty_blocked(
                Kind::Codex,
                file,
                stays_as_it_is("Codex", why),
            ));
            return;
        }
    };
    let file_problem = change::replaceable(&file)
        .err()
        .map(|e| stays_as_it_is("Codex", &e.message));
    let around = Around {
        root,
        out,
        keep,
        disabled: &BTreeSet::new(),
        elsewhere: &BTreeSet::new(),
    };
    places.extend(build_place(
        Kind::Codex,
        &file,
        &text,
        entries,
        &around,
        file_problem,
    ));
}

pub(super) fn load(
    root: &Path,
    out: &Path,
    only: Option<Client>,
    keep: &BTreeSet<String>,
) -> Selection {
    let mut selection = Selection::default();
    if !matches!(only, Some(Client::Codex)) {
        load_claude(&mut selection, root, out, keep);
    }
    if !matches!(only, Some(Client::Claude)) {
        load_codex(&mut selection.places, root, out, keep);
    }
    selection
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn distinguishes_network_and_device_paths_from_local_disks() {
        for path in [
            r"\\server\share\proj",
            "//server/share/proj",
            "//wsl.localhost/Ubuntu/proj",
            r"\\wsl$\Ubuntu\proj",
            r"\\?\UNC\server\share\proj",
            r"\\.\pipe\bloody-tools",
            r"\\?\Volume{12345678-1234-1234-1234-123456789abc}\proj",
        ] {
            assert!(network_or_device(Path::new(path)), "{path}");
        }
        for path in [r"C:\proj", r"\\?\C:\proj"] {
            assert!(!network_or_device(Path::new(path)), "{path}");
        }
    }

    #[test]
    fn a_device_path_cannot_claim_a_local_catalog() {
        let dir = tempfile::tempdir().unwrap();
        let out = sources::client_path(dir.path());
        fs::write(out.join("manifest-1.json"), "{}").unwrap();
        let catalog = out.join("catalog-1.json");
        assert!(own_catalog(&catalog, out));
        let device = PathBuf::from(format!(r"\\.\{}", catalog.display()));
        assert!(!own_catalog(&device, out));
    }

    #[test]
    fn overview_skips_unc_project_keys() {
        let text = r#"{"projects":{"//server/share/proj":{},"C:/proj":{}}}"#;
        let info = overview(Path::new(r"C:\proj"), text).unwrap();
        assert_eq!(info.matching, ["C:/proj"]);
    }
}
