//! Starts the servers that move, writes their catalog and tests the new entry.
use super::super::{
    clean,
    output::{self, path_arg},
    sources::client_path,
};
use super::{
    guard::Rules,
    places::{self, Found, Kind, Place, State},
};
use crate::{
    Error, Result,
    backends::{
        Backends, Client, MAX_CATALOG, Request, Server, check_catalog,
        hidden::{Hidden, Overlay},
        index_server, valid_name,
    },
    child::{Captured, Managed},
};
use serde_json::{Map, Value, json, value::RawValue};
use std::{
    collections::{BTreeMap, BTreeSet},
    env, fs,
    io::Write,
    path::{Path, PathBuf},
    process::Command,
    sync::Arc,
    time::{Duration, Instant},
};

const MAX_FULL_NAME: usize = 128;

pub(super) struct Moved {
    pub name: String,
    pub asks_again: bool,
}

pub(super) struct Files {
    pub manifest: PathBuf,
    pub catalog: PathBuf,
}

/// The files and the entry that replace the servers that move.
pub(super) struct Pair {
    pub files: Files,
    /// The new Bloody Tools entry, ready for `Edit::put`.
    pub entry: Hidden,
}

impl Files {
    /// For a switch that does not happen after all.
    pub fn delete(&self) {
        let _ = fs::remove_file(&self.manifest);
        let _ = fs::remove_file(&self.catalog);
    }
}

pub(super) struct Built {
    /// `None` when nothing moves.
    pub pair: Option<Pair>,
    pub moved: Vec<Moved>,
    /// Name and reason.
    pub stayed: Vec<(String, String)>,
}

/// An error says why the whole place stays as it is. It leaves no files behind.
pub(super) fn build(
    place: &Place,
    rules: &Rules,
    root: &Path,
    out: &Path,
    notice: &mut dyn FnMut(&str),
) -> Result<Built> {
    let previous = place.bloody_tools.as_ref();
    let (env, forward) = previous
        .and_then(|previous| places::shape(&place.kind, previous.raw.expose()))
        .map(places::Shape::environment)
        .unwrap_or_default();
    let mut shared = Shared::default();
    shared.add(&env, &forward);
    let mut lists = Lists::load(previous.and_then(|previous| previous.catalog.as_deref()))?;
    shared.earlier = lists
        .servers
        .values()
        .flat_map(|server| &server.pass_env)
        .map(|name| variable_key(name))
        .collect();
    let mut new = BTreeMap::new();
    let mut moved = vec![];
    let mut stayed = vec![];
    for found in &place.servers {
        let (launch, env, forward) = match &found.state {
            State::Move {
                launch,
                env,
                forward,
            } => (launch, env, forward),
            State::Stay(reason) => {
                stayed.push((found.name.clone(), reason.clone()));
                continue;
            }
        };
        let started = shared
            .conflict(env, forward)
            .and_then(|()| start(place, found, launch.server(), env, root, rules, notice))
            .and_then(|server| lists.add(&found.alias, &server).map(|()| server));
        match started {
            Ok(server) => {
                shared.add(env, forward);
                moved.push(Moved {
                    name: found.name.clone(),
                    asks_again: rules.asks_again(&found.name, &server.allow),
                });
                new.insert(found.alias.clone(), server);
            }
            Err(reason) => stayed.push((found.name.clone(), reason)),
        }
    }
    let pair = if new.is_empty() {
        None
    } else {
        Some(write(place, &lists, &shared, &new, root, out)?)
    };
    Ok(Built {
        pair,
        moved,
        stayed,
    })
}

/// Lists one server. An error is the reason it stays.
fn start(
    place: &Place,
    found: &Found,
    mut server: Server,
    env: &Overlay,
    root: &Path,
    rules: &Rules,
    notice: &mut dyn FnMut(&str),
) -> std::result::Result<Server, String> {
    notice(&found.name);
    crate::backends::check_server_roots(root, &found.alias, &server, false)
        .map_err(|error| clean(&error.message))?;
    let entry = place.kind.entry_name();
    let probe = Client::start_with(Arc::new(server.clone()), root, None, env)
        .and_then(|client| client.request(Request::Probe).into_result());
    let listed = probe.ok().and_then(|probe| {
        let tools: Vec<_> = probe["tools"].as_object()?.keys().cloned().collect();
        Some((probe["name"].as_str()?.to_owned(), tools))
    });
    let Some((name, tools)) = listed else {
        return Err("it did not start".into());
    };
    if tools.is_empty() {
        return Err("it has no tools".into());
    }
    for tool in &tools {
        if !valid_name(tool) {
            return Err(format!(
                "its tool `{}` has a name Bloody Tools cannot use",
                clean(tool)
            ));
        }
        if format!("mcp__{entry}__{}__{tool}", found.alias).len() > MAX_FULL_NAME {
            return Err(format!(
                "its tool `{}` would have a name over {MAX_FULL_NAME} characters",
                clean(tool)
            ));
        }
    }
    if let Some(reason) = rules.stays(&found.name, entry, &found.alias, &tools) {
        return Err(reason);
    }
    server.server_name = name;
    server.allow = tools;
    server.extras = true;
    let mut server = index_server(&found.alias, &server, root, env, &mut Default::default())
        .map_err(|error| clean(&error.message))?;
    // Only for later calls. Listing keeps the shorter limits of setup.
    server.timeout_ms = 300_000;
    server.idle_ms = 60_000;
    Ok(server)
}

#[derive(Default)]
struct Shared<'a> {
    /// What the one Bloody Tools entry hands to its servers: a value, or `None` for a forwarded name.
    held: BTreeMap<String, (&'a str, Option<&'a Hidden>)>,
    /// Names requested by servers already in the catalog, even if absent from the Bloody Tools entry.
    earlier: BTreeSet<String>,
}

/// Windows does not tell names apart by case.
fn variable_key(name: &str) -> String {
    if cfg!(windows) {
        name.to_ascii_uppercase()
    } else {
        name.to_owned()
    }
}

fn variables<'a>(
    env: &'a Overlay,
    forward: &'a BTreeSet<String>,
) -> impl Iterator<Item = (String, &'a str, Option<&'a Hidden>)> {
    env.iter()
        .map(|(name, value)| (name, Some(value)))
        .chain(forward.iter().map(|name| (name, None)))
        .map(|(name, value)| (variable_key(name), name.as_str(), value))
}

impl<'a> Shared<'a> {
    fn conflict(
        &self,
        env: &Overlay,
        forward: &BTreeSet<String>,
    ) -> std::result::Result<(), String> {
        for (key, name, value) in variables(env, forward) {
            let same = match (self.held.get(&key), value) {
                (None, _) if self.earlier.contains(&key) => {
                    return Err(format!(
                        "adding {} to Bloody Tools could change what another server receives",
                        clean(name)
                    ));
                }
                (None, _) | (Some((_, None)), None) => true,
                (Some((_, Some(held))), Some(value)) => held.same(value),
                _ => false,
            };
            if !same {
                return Err(format!(
                    "another server uses {} with a different value",
                    clean(name)
                ));
            }
        }
        Ok(())
    }

    fn add(&mut self, env: &'a Overlay, forward: &'a BTreeSet<String>) {
        for (key, name, value) in variables(env, forward) {
            self.held.entry(key).or_insert((name, value));
        }
    }

    fn values(&self) -> impl Iterator<Item = (&'a str, &'a str)> {
        self.held
            .values()
            .filter_map(|(name, value)| Some((*name, value.as_ref()?.expose())))
    }

    fn forwarded(&self) -> impl Iterator<Item = &'a str> {
        self.held
            .values()
            .filter(|(_, value)| value.is_none())
            .map(|(name, _)| *name)
    }
}

/// A manifest or catalog. Everything that was in it keeps its exact text.
#[derive(Clone)]
struct List(BTreeMap<String, Box<RawValue>>);

impl List {
    fn new() -> Self {
        Self(serde_json::from_str(r#"{"version":1,"servers":{}}"#).expect("valid JSON"))
    }

    fn read(path: &Path) -> Result<Self> {
        let file = crate::workspace::regular(path).map_err(|_| unreadable())?;
        let bytes = crate::workspace::limited(file, MAX_CATALOG).map_err(|_| unreadable())?;
        serde_json::from_slice(crate::without_bom(&bytes))
            .map(Self)
            .map_err(|_| unreadable())
    }

    fn servers<T: serde::de::DeserializeOwned>(&self) -> Result<BTreeMap<String, T>> {
        let servers = self.0.get("servers").ok_or_else(unreadable)?;
        serde_json::from_str(servers.get()).map_err(|_| unreadable())
    }

    fn add(&mut self, alias: &str, server: &Server) -> Result<()> {
        let mut servers = self.servers::<Box<RawValue>>()?;
        let cannot = |_| Error::new("catalog", "Cannot write Bloody Tools' list");
        servers.insert(
            alias.to_owned(),
            serde_json::value::to_raw_value(server).map_err(cannot)?,
        );
        let servers = serde_json::value::to_raw_value(&servers).map_err(cannot)?;
        self.0.insert("servers".into(), servers);
        Ok(())
    }

    fn bytes(&self) -> Vec<u8> {
        serde_json::to_vec(&self.0).expect("raw JSON")
    }
}

struct Lists {
    manifest: List,
    catalog: List,
    servers: BTreeMap<String, Server>,
}

impl Lists {
    fn load(catalog: Option<&Path>) -> Result<Self> {
        let (manifest, catalog) = match catalog {
            Some(path) => (
                List::read(&places::manifest_path(path).ok_or_else(unreadable)?)?,
                List::read(path)?,
            ),
            None => (List::new(), List::new()),
        };
        Ok(Self {
            manifest,
            servers: catalog.servers()?,
            catalog,
        })
    }

    /// An error is the reason the server stays.
    fn add(&mut self, alias: &str, server: &Server) -> std::result::Result<(), String> {
        if let Some(address) = self
            .servers
            .values()
            .find_map(|other| server.offered.clash(&other.offered))
        {
            return Err(format!(
                "another server already claims the address {}",
                clean(&address)
            ));
        }
        let mut catalog = self.catalog.clone();
        catalog.add(alias, server).map_err(|error| error.message)?;
        let bytes = catalog.bytes();
        let mut servers = self.servers.clone();
        servers.insert(alias.to_owned(), server.clone());
        if check_catalog(&servers).is_err()
            || bytes.len() > MAX_CATALOG
            || crate::document::check_complexity(&bytes).is_err()
        {
            return Err("Bloody Tools' list is full".into());
        }
        let mut source = server.clone();
        source.tools.clear();
        source.offered = Default::default();
        self.manifest
            .add(alias, &source)
            .map_err(|error| error.message)?;
        self.catalog = catalog;
        self.servers = servers;
        Ok(())
    }
}

fn unreadable() -> Error {
    Error::new("catalog", "the earlier Bloody Tools list cannot be read")
}

/// Writes the two files and tests the new entry. Leaves no files behind when that fails.
fn write(
    place: &Place,
    lists: &Lists,
    shared: &Shared<'_>,
    new: &BTreeMap<String, Server>,
    root: &Path,
    out: &Path,
) -> Result<Pair> {
    output::private_folder(out)?;
    let (manifest, catalog) = output::next_pair(out)?;
    let entry = entry(place, path_arg(&catalog)?, shared)?;
    let files = Files {
        manifest,
        catalog: client_path(&catalog).to_path_buf(),
    };
    let done = write_new(&files.manifest, &lists.manifest.bytes())
        .and_then(|()| write_new(&files.catalog, &lists.catalog.bytes()))
        .and_then(|()| {
            if works(&place.kind, &entry, new, root) {
                return Ok(());
            }
            Err(Error::new(
                "backend",
                "the new Bloody Tools entry did not pass its test",
            ))
        });
    match done {
        Ok(()) => Ok(Pair { files, entry }),
        Err(error) => {
            files.delete();
            Err(error)
        }
    }
}

fn write_new(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut temp = tempfile::NamedTempFile::new_in(path.parent().unwrap_or(Path::new(".")))?;
    temp.write_all(bytes)?;
    temp.as_file().sync_all()?;
    temp.persist_noclobber(path)
        .map_err(|e| Error::from(e.error))?;
    Ok(())
}

/// The text of the Bloody Tools entry. Settings of an earlier entry stay.
fn entry(place: &Place, catalog: &str, shared: &Shared<'_>) -> Result<Hidden> {
    let bad = || Error::new("catalog", "Cannot write the Bloody Tools entry");
    let program = env::current_exe()?.canonicalize()?;
    let program = path_arg(&program)?;
    let args = ["--catalog", catalog, "mcp"];
    let previous = place
        .bloody_tools
        .as_ref()
        .map(|previous| previous.raw.expose());
    if place.kind == Kind::Codex {
        let mut entry: toml_edit::DocumentMut =
            previous.unwrap_or_default().parse().map_err(|_| bad())?;
        entry["command"] = toml_edit::value(program);
        entry["args"] = toml_edit::value(toml_edit::Array::from_iter(args));
        let env = toml_edit::InlineTable::from_iter(shared.values());
        if !env.is_empty() {
            entry["env"] = toml_edit::value(env);
        }
        let forwarded = toml_edit::Array::from_iter(shared.forwarded());
        if !forwarded.is_empty() {
            entry["env_vars"] = toml_edit::value(forwarded);
        }
        return Ok(Hidden::new(entry.to_string()));
    }
    let mut entry: Map<String, Value> =
        serde_json::from_str(previous.unwrap_or(r#"{"type":"stdio"}"#)).map_err(|_| bad())?;
    entry.insert("command".into(), json!(program));
    entry.insert("args".into(), json!(args));
    let env: Map<_, _> = shared
        .values()
        .map(|(name, value)| (name.to_owned(), json!(value)))
        .collect();
    if !env.is_empty() {
        entry.insert("env".into(), env.into());
    }
    Ok(Hidden::new(Value::Object(entry).to_string()))
}

/// Starts exactly what the new entry says and looks for every new tool.
fn works(kind: &Kind, entry: &Hidden, new: &BTreeMap<String, Server>, root: &Path) -> bool {
    let Some(shape) = places::shape(kind, entry.expose()) else {
        return false;
    };
    if shape.remote() {
        return false;
    }
    let mut command = Command::new(&shape.command);
    command
        .args(&shape.args)
        .current_dir(shape.cwd.as_deref().map_or(root, Path::new));
    for (name, value) in shape.environment().0 {
        // The standard library panics or misreads these.
        if name.is_empty() || name.contains(['=', '\0']) || value.expose().contains('\0') {
            return false;
        }
        command.env(name, value.expose());
    }
    let input = [
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"bloody-tools","version":crate::VERSION}}}),
        json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
        json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}),
    ]
    .map(|message| format!("{message}\n"))
    .concat();
    let captured = Managed::capture(
        command,
        Some(input.into_bytes()),
        4 * 1024 * 1024,
        Instant::now() + Duration::from_secs(15),
        || Error::new("timeout", "Bloody Tools took too long"),
    );
    let Ok(Captured::Complete(status, bytes)) = captured else {
        return false;
    };
    let listed = serde_json::Deserializer::from_slice(&bytes)
        .into_iter::<Value>()
        .map_while(serde_json::Result::ok)
        .find(|message| message["id"] == 2)
        .and_then(|mut message| match message["result"]["tools"].take() {
            Value::Array(tools) => Some(tools),
            _ => None,
        })
        .unwrap_or_default();
    status.success()
        && new.iter().all(|(alias, server)| {
            server.tools.iter().all(|(name, tool)| {
                listed.contains(&Backends::public_tool(format!("{alias}__{name}"), tool))
            })
        })
}

#[cfg(test)]
mod tests {
    use super::super::places::Previous;
    use super::*;

    fn place(kind: Kind, bloody_tools: Option<&str>) -> Place {
        Place {
            kind,
            file: PathBuf::new(),
            text: Hidden::new(String::new()),
            servers: vec![],
            bloody_tools: bloody_tools.map(|raw| Previous {
                raw: Hidden::new(raw.into()),
                catalog: None,
            }),
            blocked: None,
        }
    }

    #[test]
    fn the_entry_gives_back_every_name_and_value() {
        let odd = [
            ("PLAIN", "SENTINEL"),
            ("WITH.DOT", "a \"quote\" and a \\ and 'more'"),
            ("WITH SPACE", "two\nlines\tand é"),
            ("QUOTE\"NAME", ""),
        ];
        let env: Overlay = odd
            .iter()
            .map(|(name, value)| ((*name).to_owned(), Hidden::new((*value).to_owned())))
            .collect();
        let forward = BTreeSet::from(["FORWARDED.NAME".to_owned()]);
        let mut shared = Shared::default();
        shared.add(&env, &forward);
        for (kind, previous) in [
            (Kind::ClaudeUser, None),
            (
                Kind::ClaudeUser,
                Some(r#"{"command":"old","args":["mcp"],"env":{"PLAIN":"SENTINEL"}}"#),
            ),
            (Kind::Codex, None),
            (
                Kind::Codex,
                Some("command = 'old'\nargs = ['mcp']\ncwd = '/x'\n[env]\nPLAIN = 'SENTINEL'\n"),
            ),
        ] {
            let kept_cwd = kind == Kind::Codex && previous.is_some();
            let text = entry(&place(kind.clone(), previous), "catalog-1.json", &shared).unwrap();
            let shape = places::shape(&kind, text.expose()).unwrap();
            assert_eq!(shape.args, ["--catalog", "catalog-1.json", "mcp"]);
            assert_ne!(shape.command, "old");
            assert_eq!(shape.cwd.as_deref(), kept_cwd.then_some("/x"));
            let codex = kind == Kind::Codex;
            let (back, names) = shape.environment();
            let back: Vec<_> = back
                .iter()
                .map(|(name, value)| (name.as_str(), value.expose()))
                .collect();
            let mut expected = odd.to_vec();
            expected.sort_unstable();
            assert_eq!(back, expected);
            // Claude Code passes its whole environment on and has no such list.
            assert_eq!(names.len(), usize::from(codex));
        }
    }

    #[test]
    fn one_name_has_one_meaning() {
        let text = |value: &str| Hidden::new(value.to_owned());
        let first = Overlay::from([("KEY".to_owned(), text("a"))]);
        let none = BTreeSet::new();
        let forward = BTreeSet::from(["TOKEN".to_owned()]);
        let mut shared = Shared::default();
        shared.add(&first, &forward);
        let value = |name: &str, value: &str| Overlay::from([(name.to_owned(), text(value))]);
        assert!(shared.conflict(&value("KEY", "a"), &none).is_ok());
        assert!(shared.conflict(&value("KEY", "b"), &none).is_err());
        assert!(shared.conflict(&value("TOKEN", "b"), &none).is_err());
        assert!(shared.conflict(&Overlay::new(), &forward).is_ok());
        let key = BTreeSet::from(["KEY".to_owned()]);
        assert!(shared.conflict(&Overlay::new(), &key).is_err());
        assert_eq!(
            shared.conflict(&value("key", "b"), &none).is_err(),
            cfg!(windows)
        );
        // An earlier server gets this one from the shell.
        shared.earlier = ["KEY", "SHELL_KEY"].map(variable_key).into();
        assert!(shared.conflict(&value("KEY", "a"), &none).is_ok());
        assert!(shared.conflict(&value("SHELL_KEY", "b"), &none).is_err());
        let shell = BTreeSet::from(["SHELL_KEY".to_owned()]);
        assert!(shared.conflict(&Overlay::new(), &shell).is_err());
    }

    #[test]
    fn the_new_entry_must_list_every_tool_as_it_was() {
        let dir = tempfile::tempdir().unwrap();
        let tool = |name: &str, read_only: bool| {
            json!({"name": name, "description": "d", "inputSchema": {"type": "object"},
                "annotations": {"readOnlyHint": read_only}})
        };
        let mut server: Server = serde_json::from_value(json!({
            "server_name": "a", "command": "a", "allow": ["one", "two"]
        }))
        .unwrap();
        for name in ["one", "two"] {
            let schema = serde_json::from_value(tool(name, false)).unwrap();
            server.tools.insert(name.into(), schema);
        }
        let new = BTreeMap::from([("a".to_owned(), server)]);
        // A program that answers with this list, whatever it is asked.
        let passes = |tools: Vec<Value>| {
            let answer = dir.path().join("answer");
            let line = json!({"jsonrpc": "2.0", "id": 2, "result": {"tools": tools}});
            fs::write(&answer, format!("{line}\n")).unwrap();
            let answer = answer.to_str().unwrap();
            let entry = if cfg!(windows) {
                json!({"command": "cmd", "args": ["/D", "/C", "type", answer]})
            } else {
                json!({"command": "cat", "args": [answer]})
            };
            let entry = Hidden::new(entry.to_string());
            works(&Kind::ClaudeUser, &entry, &new, dir.path())
        };
        let (one, two) = (tool("a__one", false), tool("a__two", false));
        assert!(passes(vec![one.clone(), two.clone()]));
        assert!(!passes(vec![one.clone()]));
        assert!(!passes(vec![one, tool("a__two", true)]));
        assert!(!passes(vec![]));
    }

    #[test]
    fn list_read_strips_bom_and_enforces_size_limit() {
        let dir = tempfile::tempdir().unwrap();
        let with_bom = dir.path().join("catalog-1.json");
        fs::write(&with_bom, "\u{feff}{\"version\":1,\"servers\":{}}").unwrap();
        let list = List::read(&with_bom).unwrap();
        assert!(list.servers::<Value>().unwrap().is_empty());

        let huge = dir.path().join("catalog-2.json");
        let padding = " ".repeat(MAX_CATALOG);
        fs::write(
            &huge,
            format!("{{\"version\":1,\"servers\":{{}}}}{padding}"),
        )
        .unwrap();
        assert!(List::read(&huge).is_err());
    }
}
