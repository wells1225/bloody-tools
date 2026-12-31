use super::{
    bundled::{BUNDLED, BundledTool, resolve_binary},
    launch::{Entry, Launch},
};
use crate::workspace::{limited, regular};
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use std::{
    collections::BTreeMap,
    env,
    path::{Path, PathBuf},
};

const MAX_CONFIG: usize = 8 * 1024 * 1024;

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Scope {
    Claude(&'static str),
    Codex,
    File,
}

#[derive(Serialize)]
pub(super) struct Origin {
    #[serde(skip)]
    pub variables: BTreeMap<String, bool>,
    pub source: String,
    pub name: String,
    #[serde(skip)]
    pub scope: Scope,
}

impl Origin {
    pub fn label(&self) -> String {
        let source = match self.scope {
            Scope::Claude(scope) => format!("Claude Code, {scope}"),
            _ => super::clean(&self.source),
        };
        format!("{} ({source})", super::clean(&self.name))
    }
}

pub(super) enum Outcome {
    Ready(Launch),
    Skipped(&'static str),
}

pub(super) struct Candidate {
    pub alias: String,
    pub origins: Vec<Origin>,
    pub outcome: Outcome,
    /// Present for standalone bundled rows added at the end of the list (no client origin).
    pub bundled: Option<&'static BundledTool>,
}

#[derive(Default)]
pub(super) struct Inventory {
    pub servers: Vec<Candidate>,
    pub notices: Vec<String>,
    pub connections: Vec<(Scope, Option<PathBuf>, BTreeMap<String, bool>)>,
    pub skipped_official_memory: bool,
}

#[derive(Deserialize)]
struct Claude<'a> {
    #[serde(borrow, rename = "mcpServers")]
    servers: Option<BTreeMap<String, &'a RawValue>>,
    #[serde(borrow, default)]
    projects: BTreeMap<String, &'a RawValue>,
}

#[derive(Deserialize)]
struct Codex {
    #[serde(default)]
    mcp_servers: BTreeMap<String, CodexEntry>,
}

struct CodexEntry(Option<Entry>);

impl<'de> Deserialize<'de> for CodexEntry {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        // TOML has parsed the document. Keep a field error local to its server.
        Ok(Self(Entry::deserialize(deserializer).ok()))
    }
}

pub(super) fn alias(name: &str) -> String {
    let mut alias = String::new();
    for c in name.chars().take(64) {
        match c {
            '_' if alias.is_empty() || alias.ends_with('_') => (),
            '.' | '-' | '_' => alias.push(c),
            c if c.is_ascii_alphanumeric() => alias.push(c),
            _ => alias.push('-'),
        }
    }
    let alias = alias.trim_end_matches('_');
    if alias.is_empty() {
        "server".to_owned()
    } else if alias.starts_with("bloody-tools") {
        format!("server-{alias}")
    } else {
        alias.to_owned()
    }
}

pub(super) fn client_path(path: &Path) -> &Path {
    #[cfg(windows)]
    if let Some(value) = path.to_str().and_then(|p| p.strip_prefix(r"\\?\"))
        && Path::new(value).is_absolute()
    {
        return Path::new(value);
    }
    path
}

pub(super) fn matches_root(project: &str, root: &Path) -> bool {
    #[cfg(windows)]
    {
        let project = project.replace('/', r"\");
        client_path(Path::new(&project))
            .as_os_str()
            .eq_ignore_ascii_case(client_path(root).as_os_str())
    }
    #[cfg(not(windows))]
    {
        Path::new(project) == root
    }
}

pub(super) fn claude_path() -> Option<PathBuf> {
    env::var_os("CLAUDE_CONFIG_DIR")
        .filter(|p| !p.is_empty())
        .map(PathBuf::from)
        .or_else(env::home_dir)
        .map(|p| p.join(".claude.json"))
}

pub(super) fn codex_path() -> Option<PathBuf> {
    env::var_os("CODEX_HOME")
        .filter(|p| !p.is_empty())
        .map(PathBuf::from)
        .or_else(|| env::home_dir().map(|p| p.join(".codex")))
        .map(|p| p.join("config.toml"))
}

pub(super) fn read(path: &Path) -> Result<Vec<u8>, &'static str> {
    let file = regular(path).map_err(|e| match e.code {
        "not_found" => "file not found",
        _ => "cannot open config as a regular file",
    })?;
    limited(file, MAX_CONFIG).map_err(|e| match e.code {
        "limit" => "client config exceeds 8 MiB",
        _ => "cannot read config",
    })
}

impl Inventory {
    fn add(
        &mut self,
        scope: Scope,
        source: &str,
        name: String,
        entry: Result<Entry, &'static str>,
    ) {
        let mut variables = entry.as_ref().map(|e| e.variables()).unwrap_or_default();
        let entry = if name == "bloody-tools" && scope != Scope::File {
            self.connections.push((
                scope,
                entry.ok().and_then(|e| e.catalog()),
                std::mem::take(&mut variables),
            ));
            Err(super::launch::SELF_LAUNCH)
        } else {
            entry
        };
        let origin = Origin {
            variables,
            scope,
            source: source.to_owned(),
            name,
        };
        let maybe_mem = entry.as_ref().is_ok_and(Entry::is_official_memory);
        let outcome =
            match entry.and_then(Entry::resolve) {
                Ok(launch) => {
                    if let Some(server) = self.servers.iter_mut().find(
                        |s| matches!(&s.outcome, Outcome::Ready(existing) if *existing == launch),
                    ) {
                        server.origins.push(origin);
                        return;
                    }
                    Outcome::Ready(launch)
                }
                Err(reason) => {
                    if maybe_mem {
                        self.skipped_official_memory = true;
                    }
                    Outcome::Skipped(reason)
                }
            };
        let base = alias(&origin.name);
        let mut alias = base.clone();
        let mut suffix = 2;
        while self.servers.iter().any(|s| s.alias == alias) {
            alias = format!("{base}-{suffix}");
            suffix += 1;
        }
        self.servers.push(Candidate {
            alias,
            origins: vec![origin],
            outcome,
            bundled: None,
        });
    }

    fn json(
        &mut self,
        scope: Scope,
        source: &str,
        data: &str,
        root: Option<&Path>,
    ) -> Result<(), &'static str> {
        let config: Claude = serde_json::from_str(data).map_err(|_| "invalid JSON config")?;
        if root.is_none() && config.servers.is_none() {
            return Err("expected a top-level mcpServers object");
        }
        for (name, value) in config.servers.unwrap_or_default() {
            self.add(
                scope,
                source,
                name,
                serde_json::from_str(value.get()).map_err(|_| "invalid server configuration"),
            );
        }
        if let Some(root) = root {
            for (project, value) in config.projects {
                if matches_root(&project, root) {
                    let scoped: Claude = serde_json::from_str(value.get())
                        .map_err(|_| "invalid Claude project config")?;
                    for (name, value) in scoped.servers.unwrap_or_default() {
                        self.add(
                            Scope::Claude("local"),
                            "Claude Code (project)",
                            name,
                            serde_json::from_str(value.get())
                                .map_err(|_| "invalid server configuration"),
                        );
                    }
                }
            }
        }
        Ok(())
    }

    fn source(
        &mut self,
        name: &str,
        path: Option<PathBuf>,
        report_missing: bool,
        parse: impl FnOnce(&mut Self, &str) -> Result<(), &'static str>,
    ) {
        let result = path
            .ok_or("home directory unavailable")
            .and_then(|p| read(&p))
            .and_then(|data| {
                let text =
                    std::str::from_utf8(crate::without_bom(&data)).map_err(|_| "expected UTF-8")?;
                parse(self, text)
            });
        if let Err(reason) = result
            && (report_missing || reason != "file not found")
        {
            self.notices.push(format!("{name}: {reason}"));
        }
    }

    fn add_bundled(&mut self, bundled_dir: Option<&Path>) {
        let Some(dir) = bundled_dir else {
            return;
        };
        for tool in BUNDLED {
            let Some(exe) = resolve_binary(Some(dir), tool) else {
                continue;
            };
            // B3: Leave out the extra row when the list already has a server this row could replace.
            let already_present = self.servers.iter().any(|s| {
                matches!(&s.outcome, Outcome::Ready(l) if l.official.as_ref().is_some_and(|m| m.tool_id == tool.id))
            });
            if already_present {
                continue;
            }
            let base = tool.alias;
            let mut name = base.to_owned();
            let mut suffix = 2;
            while self.servers.iter().any(|s| s.alias == name) {
                name = format!("{base}-{suffix}");
                suffix += 1;
            }
            let launch = Launch::bundled(tool, exe, vec![], None, vec![]);
            self.servers.push(Candidate {
                alias: name,
                origins: vec![],
                outcome: Outcome::Ready(launch),
                bundled: Some(tool),
            });
        }
    }

    pub fn load(root: &Path, files: &[PathBuf], json: bool, bundled_dir: Option<&Path>) -> Self {
        let mut inventory = Self::default();
        let claude = claude_path();
        inventory.source("Claude Code", claude, json, |inv, data| {
            inv.json(
                Scope::Claude("user"),
                "Claude Code (user)",
                data,
                Some(root),
            )
        });
        let codex = codex_path();
        inventory.source("Codex", codex, json, |inv, data| {
            let config: Codex = toml::from_str(data).map_err(|_| "invalid TOML config")?;
            for (name, CodexEntry(entry)) in config.mcp_servers {
                inv.add(
                    Scope::Codex,
                    "Codex",
                    name,
                    entry.ok_or("invalid server configuration"),
                );
            }
            Ok(())
        });
        let local = root.join(".mcp.json");
        for file in files {
            let scope = if same_file::is_same_file(file, &local).unwrap_or(false) {
                Scope::Claude("project")
            } else {
                Scope::File
            };
            let name = file.display().to_string();
            inventory.source(&name, Some(file.clone()), true, |inv, data| {
                inv.json(scope, &name, data, None)
            });
        }
        if local.try_exists().unwrap_or(false)
            && !files
                .iter()
                .any(|f| same_file::is_same_file(f, &local).unwrap_or(false))
        {
            inventory.notices.push(format!(
                "Found .mcp.json. After reviewing it, pass --from \"{}\"",
                client_path(&local).display()
            ));
        }
        inventory.add_bundled(bundled_dir);
        inventory
    }
}
