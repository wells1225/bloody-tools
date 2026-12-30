//! The settings Brisk can switch, and which servers can move.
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
    /// The name of Brisk's own entry. A project's `brisk` would hide the one for all projects.
    pub fn entry_name(&self) -> &'static str {
        match self {
            Self::ClaudeProject(_) => "brisk-project",
            Self::ClaudeUser | Self::Codex => "brisk",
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

/// Brisk's own entry from an earlier setup or switch.
pub(super) struct Previous {
    pub raw: Hidden,
    /// Set only when Brisk setup or switch wrote the catalog.
    pub catalog: Option<PathBuf>,
}

pub(super) struct Place {
    pub kind: Kind,
    pub file: PathBuf,
    pub text: Hidden,
    pub servers: Vec<Found>,
    pub brisk: Option<Previous>,
    /// Why nothing here can move, in plain words.
    pub blocked: Option<String>,
}

struct Shape {
    keys: Vec<String>,
    args: Vec<String>,
    env: Vec<(String, Option<String>)>,
    env_vars: Vec<String>,
    url: bool,
    transport_bad: bool,
    enabled_off: bool,
    malformed: bool,
}

fn shape(kind: &Kind, raw: &str) -> Option<Shape> {
    match kind {
        Kind::Codex => shape_toml(raw),
        _ => shape_json(raw),
    }
}

fn shape_json(raw: &str) -> Option<Shape> {
    let Json::Object(map) = serde_json::from_str::<Json>(raw).ok()? else {
        return None;
    };
    let mut shape = Shape {
        keys: map.keys().cloned().collect(),
        args: vec![],
        env: vec![],
        env_vars: vec![],
        url: map.get("url").is_some_and(|value| !value.is_null()),
        transport_bad: match map.get("type") {
            None | Some(Json::Null) => false,
            Some(Json::String(value)) => value != "stdio",
            Some(_) => true,
        },
        enabled_off: matches!(map.get("enabled"), Some(Json::Bool(false))),
        malformed: false,
    };
    if let Some(value) = map.get("args") {
        if let Some(items) = value.as_array() {
            for item in items {
                match item.as_str() {
                    Some(arg) => shape.args.push(arg.to_owned()),
                    None => shape.malformed = true,
                }
            }
        } else {
            shape.malformed = true;
        }
    }
    if let Some(value) = map.get("env") {
        if let Some(items) = value.as_object() {
            for (name, value) in items {
                shape
                    .env
                    .push((name.clone(), value.as_str().map(str::to_owned)));
            }
        } else {
            shape.malformed = true;
        }
    }
    if let Some(value) = map.get("env_vars") {
        if let Some(items) = value.as_array() {
            for item in items {
                if let Some(name) = item.as_str() {
                    shape.env_vars.push(name.to_owned());
                } else if let Some(name) = item.get("name").and_then(Json::as_str) {
                    shape.env_vars.push(name.to_owned());
                } else {
                    shape.malformed = true;
                }
            }
        } else {
            shape.malformed = true;
        }
    }
    Some(shape)
}

fn shape_toml(raw: &str) -> Option<Shape> {
    let table: toml::Table = toml::from_str(raw).ok()?;
    let mut shape = Shape {
        keys: table.keys().cloned().collect(),
        args: vec![],
        env: vec![],
        env_vars: vec![],
        url: table.contains_key("url"),
        transport_bad: match table.get("type") {
            None => false,
            Some(toml::Value::String(value)) => value != "stdio",
            Some(_) => true,
        },
        enabled_off: matches!(table.get("enabled"), Some(toml::Value::Boolean(false))),
        malformed: false,
    };
    if let Some(value) = table.get("args") {
        if let Some(items) = value.as_array() {
            for item in items {
                match item.as_str() {
                    Some(arg) => shape.args.push(arg.to_owned()),
                    None => shape.malformed = true,
                }
            }
        } else {
            shape.malformed = true;
        }
    }
    if let Some(value) = table.get("env") {
        if let Some(items) = value.as_table() {
            for (name, value) in items {
                shape
                    .env
                    .push((name.clone(), value.as_str().map(str::to_owned)));
            }
        } else {
            shape.malformed = true;
        }
    }
    if let Some(value) = table.get("env_vars") {
        if let Some(items) = value.as_array() {
            for item in items {
                if let Some(name) = item.as_str() {
                    shape.env_vars.push(name.to_owned());
                } else if let Some(name) = item
                    .as_table()
                    .and_then(|item| item.get("name"))
                    .and_then(toml::Value::as_str)
                {
                    shape.env_vars.push(name.to_owned());
                } else {
                    shape.malformed = true;
                }
            }
        } else {
            shape.malformed = true;
        }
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

fn browser_arg(arg: &str) -> bool {
    let rest = arg
        .strip_prefix("@playwright/mcp")
        .or_else(|| arg.strip_prefix("chrome-devtools-mcp"));
    rest.is_some_and(|rest| rest.is_empty() || rest.starts_with('@'))
}

fn plain_resolve_reason(reason: &'static str) -> String {
    match reason {
        "arguments may contain a secret" => "its arguments may contain a key".into(),
        "unresolved variable in command or arguments" => {
            "its command or arguments use a variable Brisk cannot fill in".into()
        }
        "cwd must be an existing absolute directory" => "its working folder does not exist".into(),
        "invalid or too many arguments" => "its arguments are not valid".into(),
        "executable unavailable" | "command not found on PATH" => {
            "Brisk cannot find the program it runs".into()
        }
        "use an absolute command or a name on PATH" => {
            "use an absolute command or a name on PATH".into()
        }
        "Brisk runs local stdio servers only" => {
            "it is a web server, and Brisk runs programs on this computer only".into()
        }
        "disabled in client" => "it is turned off".into(),
        other => other.to_owned(),
    }
}

fn classify(
    kind: &Kind,
    name: &str,
    raw: &str,
    keep: &BTreeSet<String>,
    disabled: &BTreeSet<String>,
    project_servers: &BTreeSet<String>,
) -> State {
    if keep.contains(name) {
        return State::Stay("you asked to keep it".into());
    }
    let Some(shape) = shape(kind, raw) else {
        return State::Stay("invalid server configuration".into());
    };
    if shape.url || shape.transport_bad {
        return State::Stay(
            "it is a web server, and Brisk runs programs on this computer only".into(),
        );
    }
    if shape.enabled_off || disabled.contains(name) {
        return State::Stay("it is turned off".into());
    }
    if let Some(key) = shape.keys.iter().find(|key| !known(kind, key)) {
        return State::Stay(format!(
            "it uses the setting `{}`, which Brisk cannot carry over",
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
                    "it sets {}, and its value uses a variable Brisk cannot fill in",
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
    if shape.args.iter().any(|arg| browser_arg(arg)) {
        return State::Stay("it keeps a browser open, and Brisk closes idle servers".into());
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
    if matches!(kind, Kind::ClaudeUser) && project_servers.contains(name) {
        return State::Stay("another project has its own server with the same name".into());
    }
    let mut env = Overlay::new();
    for (env_name, value) in shape.env {
        if let Some(value) = value {
            env.insert(env_name, Hidden::new(value));
        }
    }
    let forward = shape.env_vars.into_iter().collect();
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

fn own_catalog(path: &Path, out: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
        return false;
    };
    let Some(number) = name
        .strip_prefix("catalog-")
        .and_then(|name| name.strip_suffix(".json"))
    else {
        return false;
    };
    if number.is_empty() || !number.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    let Some(parent) = path.parent() else {
        return false;
    };
    if !same_dir(parent, out) {
        return false;
    }
    parent.join(format!("manifest-{number}.json")).is_file()
}

fn brisk_entry(kind: &Kind, raw: &str, out: &Path) -> Result<Option<PathBuf>, String> {
    let shape = shape(kind, raw)
        .filter(|shape| !shape.malformed)
        .ok_or_else(|| "its Brisk entry cannot be read".to_owned())?;
    if let Some(key) = shape.keys.iter().find(|key| !known(kind, key)) {
        return Err(format!(
            "its Brisk entry uses the setting `{}`, which Brisk cannot carry over",
            clean(key)
        ));
    }
    let mut catalog = None;
    let mut i = 0;
    while i < shape.args.len() {
        let arg = &shape.args[i];
        if arg == "--catalog" {
            i += 1;
            let Some(path) = shape.args.get(i).filter(|path| !path.is_empty()) else {
                return Err("its Brisk entry has --catalog without a path".into());
            };
            catalog = Some(PathBuf::from(path));
        } else if let Some(path) = arg.strip_prefix("--catalog=") {
            if path.is_empty() {
                return Err("its Brisk entry has --catalog without a path".into());
            }
            catalog = Some(PathBuf::from(path));
        } else if arg.starts_with("--") {
            let flag = arg.split('=').next().unwrap_or(arg);
            return Err(format!(
                "its Brisk entry uses `{}`, which Brisk did not write",
                clean(flag)
            ));
        } else if arg != "mcp" {
            return Err("its Brisk entry has an argument Brisk did not write".into());
        }
        i += 1;
    }
    if let Some(path) = &catalog
        && !own_catalog(path, out)
    {
        return Err("its Brisk entry uses a catalog Brisk did not write".into());
    }
    Ok(catalog)
}

fn manifest_aliases(previous: &Option<Previous>) -> BTreeSet<String> {
    let Some(path) = previous.as_ref().and_then(|p| p.catalog.as_ref()) else {
        return BTreeSet::new();
    };
    let Some(parent) = path.parent() else {
        return BTreeSet::new();
    };
    let Some(number) = path
        .file_name()
        .and_then(|name| name.to_str())
        .and_then(|name| name.strip_prefix("catalog-"))
        .and_then(|name| name.strip_suffix(".json"))
    else {
        return BTreeSet::new();
    };
    let Ok(data) = fs::read(parent.join(format!("manifest-{number}.json"))) else {
        return BTreeSet::new();
    };
    let Ok(value) = serde_json::from_slice::<Json>(&data) else {
        return BTreeSet::new();
    };
    value
        .get("servers")
        .and_then(Json::as_object)
        .map(|servers| servers.keys().cloned().collect())
        .unwrap_or_default()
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
    project_brisk: Option<String>,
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
        project_brisk: None,
    };
    if let Some(projects) = obj.get("projects") {
        let Some(projects) = projects.as_object() else {
            return Err(BAD_JSON);
        };
        for (key, value) in projects {
            let Some(value) = value.as_object() else {
                continue;
            };
            if sources::matches_root(key, root) {
                out.matching.push(key.clone());
            }
            if let Some(servers) = value.get("mcpServers") {
                let Some(servers) = servers.as_object() else {
                    return Err(BAD_JSON);
                };
                for name in servers.keys() {
                    out.project_servers.insert(name.clone());
                    if name == "brisk" && out.project_brisk.is_none() {
                        out.project_brisk = Some(key.clone());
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
        "{why}. {client} stays as it is. Run `brisk setup` to print the steps to do it by hand."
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
        brisk: None,
        blocked: Some(reason),
    }
}

#[allow(clippy::too_many_arguments)]
fn build_place(
    kind: Kind,
    file: PathBuf,
    text: String,
    mut entries: Vec<(String, Hidden)>,
    root: &Path,
    out: &Path,
    keep: &BTreeSet<String>,
    disabled: &BTreeSet<String>,
    project_servers: &BTreeSet<String>,
    early_block: Option<String>,
) -> Place {
    let mut blocked = early_block;
    let mut brisk = None;
    let entry_name = kind.entry_name();
    if let Some(index) = entries.iter().position(|(name, _)| name == entry_name) {
        let (_, raw) = entries.remove(index);
        match brisk_entry(&kind, raw.expose(), out) {
            Ok(catalog) => brisk = Some(Previous { raw, catalog }),
            Err(reason) => {
                brisk = Some(Previous { raw, catalog: None });
                if blocked.is_none() {
                    blocked = Some(reason);
                }
            }
        }
    }
    let mut used = manifest_aliases(&brisk);
    let mut servers = Vec::new();
    for (name, raw) in entries {
        let alias = next_alias(&name, &mut used);
        let state = classify(&kind, &name, raw.expose(), keep, disabled, project_servers);
        servers.push(Found {
            name,
            alias,
            raw,
            state,
        });
    }
    let mut place = Place {
        kind,
        file,
        text: Hidden::new(text),
        servers,
        brisk,
        blocked,
    };
    if place.blocked.is_none() {
        match Rules::load(&place, root) {
            Ok(rules) => {
                for server in &mut place.servers {
                    if matches!(server.state, State::Move { .. })
                        && let Some(file) = rules.mentions(&server.name)
                    {
                        server.state = State::Stay(format!("{} names it", clean(&file)));
                    }
                }
            }
            Err(reason) => place.blocked = Some(reason),
        }
    }
    if place.blocked.is_some() {
        for server in &mut place.servers {
            server.state = State::Stay("nothing here can move".into());
        }
    }
    place
}

fn load_claude(places: &mut Vec<Place>, root: &Path, out: &Path, keep: &BTreeSet<String>) {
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
    if !top.is_empty() {
        let block = file_problem.clone().or_else(|| {
            info.project_brisk
                .as_ref()
                .map(|project| format!("the project {} has its own `brisk` entry", clean(project)))
        });
        places.push(build_place(
            Kind::ClaudeUser,
            file.clone(),
            text.clone(),
            top,
            root,
            out,
            keep,
            &info.disabled,
            &info.project_servers,
            block,
        ));
    }
    if info.matching.len() >= 2 {
        for key in &info.matching {
            let Ok(entries) = super::entries(&Kind::ClaudeProject(key.clone()), &text) else {
                continue;
            };
            if entries.is_empty() {
                continue;
            }
            let block = file_problem
                .clone()
                .or_else(|| Some("two project entries match this folder".into()));
            places.push(build_place(
                Kind::ClaudeProject(key.clone()),
                file.clone(),
                text.clone(),
                entries,
                root,
                out,
                keep,
                &info.disabled,
                &info.project_servers,
                block,
            ));
            break;
        }
    } else if let Some(key) = info.matching.first() {
        match super::entries(&Kind::ClaudeProject(key.clone()), &text) {
            Ok(entries) if !entries.is_empty() => {
                places.push(build_place(
                    Kind::ClaudeProject(key.clone()),
                    file.clone(),
                    text.clone(),
                    entries,
                    root,
                    out,
                    keep,
                    &info.disabled,
                    &info.project_servers,
                    file_problem.clone(),
                ));
            }
            Ok(_) => (),
            Err(why) => {
                places.push(empty_blocked(
                    Kind::ClaudeProject(key.clone()),
                    file.clone(),
                    stays_as_it_is("Claude Code", why),
                ));
            }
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
    if entries.is_empty() {
        return;
    }
    let file_problem = change::replaceable(&file)
        .err()
        .map(|e| stays_as_it_is("Codex", &e.message));
    let empty = BTreeSet::new();
    places.push(build_place(
        Kind::Codex,
        file,
        text,
        entries,
        root,
        out,
        keep,
        &empty,
        &empty,
        file_problem,
    ));
}

pub(super) fn load(
    root: &Path,
    out: &Path,
    only: Option<Client>,
    keep: &BTreeSet<String>,
) -> Vec<Place> {
    let mut places = Vec::new();
    if !matches!(only, Some(Client::Codex)) {
        load_claude(&mut places, root, out, keep);
    }
    if !matches!(only, Some(Client::Claude)) {
        load_codex(&mut places, root, out, keep);
    }
    places
}
