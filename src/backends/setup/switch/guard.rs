//! The person's own rules, hooks and files that depend on a server's name.
use super::places::{Kind, Place, network_or_device};
use crate::{
    backends::hidden::Hidden,
    workspace::{limited, regular},
};
use regex::Regex;
use serde_json::Value as Json;
use std::{
    collections::{BTreeMap, BTreeSet},
    env, fs,
    io::{self, ErrorKind},
    path::{Path, PathBuf},
};

const MAX_BYTES: usize = 1024 * 1024;
const MAX_FILES: usize = 2_000;
const MAX_DEPTH: usize = 6;
const MANAGED_CODEX: &str = "this computer has company-managed Codex settings";

#[derive(Clone, Copy, PartialEq)]
enum RuleKind {
    Deny,
    Ask,
    Allow,
}

impl RuleKind {
    fn text(self) -> &'static str {
        match self {
            Self::Deny => "a deny rule",
            Self::Ask => "an ask rule",
            Self::Allow => "an allow rule",
        }
    }
}

struct Rule {
    kind: RuleKind,
    text: Hidden,
    file: String,
}

struct Hook {
    /// `None` when it cannot be read.
    matcher: Option<Matcher>,
    /// The `if` of every command. It is written like a permission rule.
    conditions: Vec<Hidden>,
    /// The whole hook, because its conditions and commands may name a tool too.
    text: Hidden,
    file: String,
}

struct Doc {
    text: Hidden,
    file: String,
    markdown: bool,
}

pub(super) struct Rules {
    rules: Vec<Rule>,
    hooks: Vec<Hook>,
    docs: Vec<Doc>,
    /// Servers that a project's own file defines, with that file.
    project_servers: Vec<(String, BTreeSet<String>)>,
    entry: String,
    aliases: BTreeMap<String, String>,
}

impl Rules {
    /// An error says why this client stays as it is.
    pub fn load(place: &Place, root: &Path) -> Result<Self, String> {
        Self::load_from(&Dirs::real(place, root)?, place)
    }

    fn load_from(dirs: &Dirs, place: &Place) -> Result<Self, String> {
        let mut rules = Self {
            rules: vec![],
            hooks: vec![],
            docs: vec![],
            project_servers: vec![],
            entry: place.kind.entry_name().to_owned(),
            aliases: place
                .servers
                .iter()
                .map(|server| (server.name.clone(), server.alias.clone()))
                .collect(),
        };
        let mut reader = Reader {
            dirs,
            files: 0,
            folders: BTreeSet::new(),
        };
        match place.kind {
            Kind::ClaudeUser | Kind::ClaudeProject(_) => rules.load_claude(&mut reader)?,
            Kind::Codex => rules.load_codex(&mut reader)?,
        }
        // One of the two would hide the other in that project.
        let own = |(_, servers): &&(String, BTreeSet<String>)| servers.contains(&rules.entry);
        if let Some((file, _)) = rules.project_servers.iter().find(own) {
            return Err(format!(
                "the project file {file} has its own `{}` entry",
                rules.entry
            ));
        }
        Ok(rules)
    }

    /// Checked before a server starts. Says which rule, hook or file names the server.
    pub fn mentions(&self, server: &str) -> Option<String> {
        let rule = self
            .rules
            .iter()
            .find(|rule| rule.kind != RuleKind::Allow && names_server(rule.text.expose(), server));
        if let Some(rule) = rule {
            return Some(format!("{} in {} names it", rule.kind.text(), rule.file));
        }
        if let Some(hook) = self
            .hooks
            .iter()
            .find(|hook| names_server(hook.text.expose(), server))
        {
            return Some(format!("a hook in {} names it", hook.file));
        }
        if let Some(doc) = self.docs.iter().find(|doc| {
            let text = doc.text.expose();
            names_server(text, server) || (doc.markdown && front_matter_names(text, server))
        }) {
            return Some(format!("your file {} names it", doc.file));
        }
        self.project_servers
            .iter()
            .find(|(_, servers)| servers.contains(server))
            .map(|(file, _)| format!("the project file {file} has a server with the same name"))
    }

    /// Why a server has to stay: a rule or hook would answer differently for the new names.
    pub fn stays(
        &self,
        server: &str,
        entry: &str,
        alias: &str,
        tools: &[String],
    ) -> Option<String> {
        let names = names(server, entry, alias, tools);
        for rule in &self.rules {
            let text = rule.text.expose();
            let changes = names.iter().any(|(old, new)| {
                let (old, new) = (old.covered_by(text), new.covered_by(text));
                old != new && (new || rule.kind != RuleKind::Allow)
            });
            if changes {
                let why = match rule.kind {
                    RuleKind::Allow => "would let its tools run without asking",
                    _ => "is written for its old name",
                };
                return Some(format!("{} in {} {why}", rule.kind.text(), rule.file));
            }
        }
        for hook in &self.hooks {
            let Some(matcher) = &hook.matcher else {
                return Some(format!("a hook in {} cannot be read", hook.file));
            };
            let condition = |text: &Hidden| rule_splits(text.expose(), &names);
            if matcher.splits(&names) || hook.conditions.iter().any(condition) {
                return Some(format!(
                    "a hook in {} is written for its old name",
                    hook.file
                ));
            }
        }
        self.docs
            .iter()
            .filter(|doc| doc.markdown)
            .find(|doc| front_matter_splits(doc.text.expose(), &names))
            .map(|doc| {
                format!(
                    "your file {} would treat its new name differently",
                    doc.file
                )
            })
    }

    /// True when an "always allow" rule no longer covers the new names.
    pub fn asks_again(&self, server: &str, tools: &[String]) -> bool {
        let alias = self.aliases.get(server).map_or(server, String::as_str);
        let names = names(server, &self.entry, alias, tools);
        self.rules
            .iter()
            .filter(|rule| rule.kind == RuleKind::Allow)
            .any(|rule| {
                let text = rule.text.expose();
                names
                    .iter()
                    .any(|(old, new)| old.covered_by(text) && !new.covered_by(text))
            })
    }

    fn load_claude(&mut self, reader: &mut Reader<'_>) -> Result<(), String> {
        let dirs = reader.dirs;
        if dirs.policy || dirs.managed.as_deref().is_some_and(managed_claude) {
            return Err("this computer has company-managed Claude Code settings".into());
        }
        if let Some(config) = &dirs.config {
            self.claude_folder(config, "", reader)?;
        }
        for project in &dirs.projects {
            let (folder, label) = (&project.folder, project.label.as_str());
            self.claude_folder(&folder.join(".claude"), &under(label, ".claude"), reader)?;
            for name in ["CLAUDE.md", "CLAUDE.local.md"] {
                self.doc(&folder.join(name), &under(label, name), reader)?;
            }
            let file = under(label, ".mcp.json");
            if let Some(value) = reader.json(&folder.join(".mcp.json"), &file)? {
                self.project_file(file, value.get("mcpServers"))?;
            }
        }
        Ok(())
    }

    fn claude_folder(
        &mut self,
        folder: &Path,
        label: &str,
        reader: &mut Reader<'_>,
    ) -> Result<(), String> {
        for name in ["settings.json", "settings.local.json"] {
            let file = under(label, name);
            if let Some(settings) = reader.json(&folder.join(name), &file)? {
                self.claude_settings(&settings, &file)?;
            }
        }
        self.doc(
            &folder.join("CLAUDE.md"),
            &under(label, "CLAUDE.md"),
            reader,
        )?;
        for name in ["agents", "commands", "skills", "rules"] {
            reader.folder(
                &folder.join(name),
                &under(label, name),
                true,
                0,
                &mut self.docs,
            )?;
        }
        reader.folder(
            &folder.join("hooks"),
            &under(label, "hooks"),
            false,
            0,
            &mut self.docs,
        )
    }

    fn claude_settings(&mut self, settings: &Json, file: &str) -> Result<(), String> {
        let bad = || format!("the file {file} cannot be read");
        if ["allowedMcpServers", "deniedMcpServers"]
            .iter()
            .any(|key| settings.get(key).is_some_and(|value| !value.is_null()))
        {
            return Err(format!("the file {file} limits which servers may run"));
        }
        if let Some(permissions) = settings.get("permissions") {
            let permissions = permissions.as_object().ok_or_else(bad)?;
            for (key, kind) in [
                ("deny", RuleKind::Deny),
                ("ask", RuleKind::Ask),
                ("allow", RuleKind::Allow),
            ] {
                let Some(rules) = permissions.get(key) else {
                    continue;
                };
                for rule in rules.as_array().ok_or_else(bad)? {
                    self.rules.push(Rule {
                        kind,
                        text: Hidden::new(rule.as_str().ok_or_else(bad)?.to_owned()),
                        file: file.to_owned(),
                    });
                }
            }
        }
        self.hooks(settings, file, false)
    }

    fn hooks(&mut self, settings: &Json, file: &str, codex: bool) -> Result<(), String> {
        let bad = || format!("the file {file} cannot be read");
        let Some(events) = settings.get("hooks") else {
            return Ok(());
        };
        for hooks in events.as_object().ok_or_else(bad)?.values() {
            // Codex also keeps other tables here, such as the hooks you trust.
            if codex && !hooks.is_array() {
                continue;
            }
            for hook in hooks.as_array().ok_or_else(bad)? {
                if !hook.is_object() {
                    return Err(bad());
                }
                let matcher = match hook.get("matcher") {
                    None | Some(Json::Null) => Some(Matcher::All),
                    Some(matcher) => Matcher::read(matcher.as_str().ok_or_else(bad)?, codex),
                };
                let commands = hook.get("hooks").and_then(Json::as_array);
                let conditions = commands
                    .into_iter()
                    .flatten()
                    .filter_map(|command| Some(Hidden::new(command.get("if")?.as_str()?.into())));
                self.hooks.push(Hook {
                    matcher,
                    conditions: conditions.collect(),
                    text: Hidden::new(hook.to_string()),
                    file: file.to_owned(),
                });
            }
        }
        Ok(())
    }

    fn load_codex(&mut self, reader: &mut Reader<'_>) -> Result<(), String> {
        let dirs = reader.dirs;
        if dirs.policy {
            return Err(MANAGED_CODEX.into());
        }
        if let Some(folder) = &dirs.managed {
            let label = folder.to_string_lossy().replace('\\', "/");
            self.codex_settings(folder, &label, true, reader)?;
        }
        if let Some(config) = &dirs.config {
            self.codex_folder(config, "", reader)?;
        }
        for project in &dirs.projects {
            let (folder, label) = (&project.folder, project.label.as_str());
            for name in ["AGENTS.md", "AGENTS.override.md"] {
                self.doc(&folder.join(name), &under(label, name), reader)?;
            }
            let own = folder.join(".codex");
            if dirs
                .config
                .as_ref()
                .is_some_and(|config| same_file::is_same_file(config, &own).unwrap_or(false))
            {
                continue;
            }
            let label = under(label, ".codex");
            self.codex_folder(&own, &label, reader)?;
            let file = under(&label, "config.toml");
            if let Some(value) = reader.toml(&own.join("config.toml"), &file)? {
                self.project_file(file, value.get("mcp_servers"))?;
            }
        }
        Ok(())
    }

    fn codex_folder(
        &mut self,
        folder: &Path,
        label: &str,
        reader: &mut Reader<'_>,
    ) -> Result<(), String> {
        self.codex_settings(folder, label, false, reader)?;
        for name in ["AGENTS.md", "AGENTS.override.md"] {
            self.doc(&folder.join(name), &under(label, name), reader)?;
        }
        for (name, markdown) in [
            ("prompts", true),
            ("skills", true),
            ("agents", false),
            ("hooks", false),
        ] {
            reader.folder(
                &folder.join(name),
                &under(label, name),
                markdown,
                0,
                &mut self.docs,
            )?;
        }
        Ok(())
    }

    fn codex_settings(
        &mut self,
        folder: &Path,
        label: &str,
        managed: bool,
        reader: &Reader<'_>,
    ) -> Result<(), String> {
        for name in [
            "requirements.toml",
            "managed_config.toml",
            "config.toml",
            "hooks.json",
        ] {
            let (path, file) = (folder.join(name), under(label, name));
            let settings = if name == "hooks.json" {
                reader.json(&path, &file)?
            } else {
                reader.toml(&path, &file)?
            };
            let Some(settings) = settings else {
                continue;
            };
            if (managed || name != "config.toml") && settings.get("mcp_servers").is_some() {
                return Err(MANAGED_CODEX.into());
            }
            self.hooks(&settings, &file, true)?;
            self.doc(&path, &file, reader)?;
        }
        Ok(())
    }

    fn project_file(&mut self, file: String, servers: Option<&Json>) -> Result<(), String> {
        if let Some(servers) = servers {
            let servers = servers
                .as_object()
                .ok_or_else(|| format!("the file {file} cannot be read"))?;
            self.project_servers
                .push((file, servers.keys().cloned().collect()));
        }
        Ok(())
    }

    fn doc(&mut self, path: &Path, file: &str, reader: &Reader<'_>) -> Result<(), String> {
        if let Some(text) = reader.read(path, file)? {
            self.docs.push(Doc {
                text: Hidden::new(text),
                file: file.to_owned(),
                markdown: is_markdown(path),
            });
        }
        Ok(())
    }
}

/// A tool's full name and the shorter names that stand for all tools of a server.
struct ToolName {
    tool: String,
    servers: Vec<String>,
}

impl ToolName {
    fn covered_by(&self, rule: &str) -> bool {
        let rule = rule
            .strip_suffix(')')
            .and_then(|rule| rule.split_once('('))
            .map_or(rule, |(name, _)| name);
        if rule.contains('*') {
            wildcard(rule, &self.tool)
        } else {
            rule == self.tool || self.servers.iter().any(|server| server == rule)
        }
    }
}

/// The old and the new name of each tool. A server without tools gets one made-up tool.
fn names(server: &str, entry: &str, alias: &str, tools: &[String]) -> Vec<(ToolName, ToolName)> {
    let made_up = ["tool".to_owned()];
    let tools = if tools.is_empty() { &made_up } else { tools };
    let old = format!("mcp__{}", in_names(server));
    let bloody_tools = format!("mcp__{}", in_names(entry));
    let new = format!("{bloody_tools}__{}", in_names(alias));
    tools
        .iter()
        .map(|tool| {
            let tool = in_names(tool);
            (
                ToolName {
                    tool: format!("{old}__{tool}"),
                    servers: vec![old.clone()],
                },
                ToolName {
                    tool: format!("{new}__{tool}"),
                    servers: vec![bloody_tools.clone(), new.clone()],
                },
            )
        })
        .collect()
}

/// Clients replace every other character in a tool's full name.
fn in_names(name: &str) -> String {
    name.replace(
        |c: char| !(c.is_ascii_alphanumeric() || matches!(c, '_' | '-')),
        "_",
    )
}

/// `*` stands for any text.
fn wildcard(pattern: &str, text: &str) -> bool {
    let Some((start, rest)) = pattern.split_once('*') else {
        return pattern == text;
    };
    let Some(mut text) = text.strip_prefix(start) else {
        return false;
    };
    let (middle, end) = rest.rsplit_once('*').unwrap_or(("", rest));
    for part in middle.split('*') {
        let Some(found) = text.find(part) else {
            return false;
        };
        text = &text[found + part.len()..];
    }
    text.ends_with(end)
}

/// True when a permission rule fits only one of a tool's two names.
fn rule_splits(rule: &str, names: &[(ToolName, ToolName)]) -> bool {
    names
        .iter()
        .any(|(old, new)| old.covered_by(rule) != new.covered_by(rule))
}

/// How a client reads the `matcher` of a hook.
enum Matcher {
    All,
    Names(Vec<String>),
    Pattern(Regex),
}

impl Matcher {
    /// Claude Code compares a plain name as a whole. Codex always reads a pattern.
    fn read(text: &str, codex: bool) -> Option<Self> {
        if text.is_empty() || text == "*" {
            return Some(Self::All);
        }
        let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | ' ' | ',' | '|');
        if !codex && text.chars().all(plain) {
            let names = text.split([',', '|']).map(|name| name.trim().to_owned());
            return Some(Self::Names(names.collect()));
        }
        Regex::new(text).ok().map(Self::Pattern)
    }

    fn covers(&self, tool: &str) -> bool {
        match self {
            Self::All => true,
            Self::Names(names) => names.iter().any(|name| name == tool),
            Self::Pattern(pattern) => pattern.is_match(tool),
        }
    }

    /// True when it fits only one of a tool's two names.
    fn splits(&self, names: &[(ToolName, ToolName)]) -> bool {
        names
            .iter()
            .any(|(old, new)| self.covers(&old.tool) != self.covers(&new.tool))
    }
}

/// `mcp__<server>`, but not as the start of a longer server name.
fn names_server(text: &str, server: &str) -> bool {
    [server.to_owned(), in_names(server)].iter().any(|name| {
        let name = format!("mcp__{name}");
        text.match_indices(&name).any(|(at, _)| {
            !text[at + name.len()..].starts_with(|c: char| c.is_alphanumeric() || c == '-')
        })
    })
}

/// The lines between the two `---` at the start of a Markdown file.
fn front_matter(text: &str) -> impl Iterator<Item = &str> {
    let mut lines = text.lines();
    let found = lines.next().map(str::trim_end) == Some("---");
    lines.take_while(move |line| found && line.trim_end() != "---")
}

/// Agents, skills and commands can have tool lists and hooks of their own.
fn front_matter_splits(text: &str, names: &[(ToolName, ToolName)]) -> bool {
    let splits = |text: &str, fail_closed: bool| {
        let splits_one = |text: &str| {
            rule_splits(text, names)
                || Matcher::read(text, false).map_or(fail_closed, |matcher| matcher.splits(names))
        };
        // YAML double quotes turn a doubled backslash into one regex backslash.
        text.contains("mcp__")
            && (splits_one(text)
                || (text.contains(r"\\") && splits_one(&text.replace(r"\\", r"\"))))
    };
    front_matter(text)
        .filter(|line| !line.starts_with("description:"))
        .any(|line| {
            let line = line.trim().trim_start_matches("- ");
            let (key, value) = line.split_once(": ").unwrap_or(("", line));
            let value = value.trim();
            // An inline YAML map is not itself a regex. Check its fields below.
            let inline_map = value.starts_with('{') && value.ends_with('}');
            (!inline_map && splits(value.trim_matches(['"', '\'']), key.trim() == "matcher"))
                || line
                    .split([' ', ',', '"', '\'', '[', ']', '{', '}'])
                    .any(|token| splits(token, token.contains("(?") || line.contains("matcher")))
        })
}

/// A `tools:` or `mcpServers:` line, or the list below it, that has the server as a word.
fn front_matter_names(text: &str, server: &str) -> bool {
    let mut inside = None;
    for line in front_matter(text) {
        let trimmed = line.trim_start();
        let indent = line.len() - trimmed.len();
        let mut value = trimmed;
        if let Some((key, rest)) = trimmed.split_once(':') {
            if matches!(key.trim(), "tools" | "mcpServers") {
                inside = Some(indent);
                value = rest;
            } else if inside.is_some_and(|key| indent <= key) && !trimmed.starts_with('-') {
                inside = None;
            }
        }
        if inside.is_some() && has_word(value, server) {
            return true;
        }
    }
    false
}

fn has_word(text: &str, word: &str) -> bool {
    let part_of_word = |c: char| c.is_alphanumeric() || matches!(c, '_' | '-');
    text.match_indices(word).any(|(at, _)| {
        !text[..at].ends_with(part_of_word) && !text[at + word.len()..].starts_with(part_of_word)
    })
}

struct Project {
    folder: PathBuf,
    /// Empty for the current project.
    label: String,
}

/// Where one load looks, and how much it reads. Tests build this directly.
struct Dirs {
    /// The client's own folder.
    config: Option<PathBuf>,
    projects: Vec<Project>,
    /// The folder for company-managed settings.
    managed: Option<PathBuf>,
    /// The system has a company policy for this client.
    policy: bool,
    max_bytes: usize,
    max_files: usize,
}

impl Dirs {
    fn real(place: &Place, root: &Path) -> Result<Self, String> {
        Self::real_with_codex(place, root, super::super::sources::codex_path())
    }

    fn real_with_codex(
        place: &Place,
        root: &Path,
        codex_path: Option<PathBuf>,
    ) -> Result<Self, String> {
        let codex = matches!(place.kind, Kind::Codex);
        let config = if codex {
            codex_path
                .as_deref()
                .and_then(Path::parent)
                .map(Path::to_path_buf)
        } else {
            env::var_os("CLAUDE_CONFIG_DIR")
                .filter(|folder| !folder.is_empty())
                .map(PathBuf::from)
                .or_else(|| env::home_dir().map(|home| home.join(".claude")))
        };
        Ok(Self {
            config,
            projects: projects(place, root)?,
            managed: Some(managed_folder(codex)),
            policy: if codex {
                mac_policy("com.openai.codex.plist")
            } else {
                claude_policy()
            },
            max_bytes: MAX_BYTES,
            max_files: MAX_FILES,
        })
    }
}

/// The current project, and for a place that serves all projects the listed ones that exist.
fn projects(place: &Place, root: &Path) -> Result<Vec<Project>, String> {
    let text = place.text.expose();
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let settings = match place.kind {
        Kind::ClaudeUser => serde_json::from_str::<Json>(text).ok(),
        Kind::ClaudeProject(_) => None,
        Kind::Codex => toml::from_str::<toml::Table>(text)
            .ok()
            .and_then(|table| serde_json::to_value(table).ok()),
    };
    let listed = settings
        .as_ref()
        .and_then(|settings| settings.get("projects")?.as_object())
        .into_iter()
        .flat_map(|projects| projects.keys());
    let home = env::home_dir();
    let mut projects = vec![Project {
        folder: root.to_path_buf(),
        label: String::new(),
    }];
    for key in listed {
        let folder = Path::new(key);
        if !folder.is_absolute() || folder == root {
            continue;
        }
        if network_or_device(folder) {
            return Err("Bloody Tools leaves network and device paths unopened, so it cannot check the rules of a listed project".into());
        }
        let exists = folder.try_exists().map_err(
            |_| "Bloody Tools cannot check a listed project folder. It may be offline or unreadable",
        )?;
        if !exists || same_file::is_same_file(root, folder).unwrap_or(false) {
            continue;
        }
        let short = home
            .as_ref()
            .and_then(|home| folder.strip_prefix(home).ok())
            .filter(|short| !short.as_os_str().is_empty())
            .unwrap_or(folder);
        projects.push(Project {
            label: short.to_string_lossy().replace('\\', "/"),
            folder: folder.to_path_buf(),
        });
    }
    Ok(projects)
}

fn managed_folder(codex: bool) -> PathBuf {
    #[cfg(windows)]
    {
        let (variable, default, folder) = if codex {
            ("ProgramData", r"C:\ProgramData", r"OpenAI\Codex")
        } else {
            ("ProgramFiles", r"C:\Program Files", "ClaudeCode")
        };
        PathBuf::from(env::var_os(variable).unwrap_or_else(|| default.into())).join(folder)
    }
    #[cfg(not(windows))]
    {
        PathBuf::from(if codex {
            "/etc/codex"
        } else if cfg!(target_os = "macos") {
            "/Library/Application Support/ClaudeCode"
        } else {
            "/etc/claude-code"
        })
    }
}

/// A file that cannot be looked at counts as there.
fn managed_claude(folder: &Path) -> bool {
    ["managed-settings.json", "managed-mcp.json"]
        .iter()
        .any(|name| folder.join(name).try_exists().unwrap_or(true))
        || match fs::read_dir(folder.join("managed-settings.d")) {
            Ok(mut files) => files.next().is_some(),
            Err(error) => !missing(&error),
        }
}

#[cfg(windows)]
fn claude_policy() -> bool {
    use windows_sys::Win32::System::Registry::{
        HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, RRF_RT_ANY, RegGetValueW,
    };
    use windows_sys::w;
    [HKEY_LOCAL_MACHINE, HKEY_CURRENT_USER].iter().any(|root| {
        // SAFETY: the names are null-terminated, and without a buffer only the value's presence is checked.
        let status = unsafe {
            RegGetValueW(
                *root,
                w!("SOFTWARE\\Policies\\ClaudeCode"),
                w!("Settings"),
                RRF_RT_ANY,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        status == 0
    })
}

#[cfg(not(windows))]
fn claude_policy() -> bool {
    mac_policy("com.anthropic.claudecode.plist")
}

fn mac_policy(file: &str) -> bool {
    let folder = Path::new("/Library/Managed Preferences");
    cfg!(target_os = "macos")
        && (folder.join(file).exists()
            || env::var_os("USER").is_some_and(|user| folder.join(user).join(file).exists()))
}

/// Follows links, because people keep their agents and skills in linked folders.
struct Reader<'a> {
    dirs: &'a Dirs,
    files: usize,
    /// Folders already read, for Markdown only or for all files, so that a link back up ends.
    folders: BTreeSet<(bool, PathBuf)>,
}

impl Reader<'_> {
    /// `None` for a missing file. A file that is there but cannot be read is an error.
    fn read(&self, path: &Path, file: &str) -> Result<Option<String>, String> {
        let bad = || format!("the file {file} cannot be read");
        let real = match fs::canonicalize(path) {
            Ok(real) => real,
            Err(error) if missing(&error) => return Ok(None),
            Err(_) => return Err(bad()),
        };
        // A link can lead to a device that never ends.
        let opened = regular(&real).map_err(|_| bad())?;
        let bytes = limited(opened, self.dirs.max_bytes).map_err(|error| match error.code {
            "limit" => format!("the file {file} is too large for Bloody Tools to check"),
            _ => bad(),
        })?;
        let text = String::from_utf8_lossy(&bytes);
        Ok(Some(
            text.strip_prefix('\u{feff}').unwrap_or(&text).to_owned(),
        ))
    }

    fn json(&self, path: &Path, file: &str) -> Result<Option<Json>, String> {
        let Some(text) = self.read(path, file)? else {
            return Ok(None);
        };
        serde_json::from_str(&text)
            .ok()
            .filter(Json::is_object)
            .map(Some)
            .ok_or_else(|| format!("the file {file} is not valid JSON"))
    }

    fn toml(&self, path: &Path, file: &str) -> Result<Option<Json>, String> {
        let Some(text) = self.read(path, file)? else {
            return Ok(None);
        };
        toml::from_str::<toml::Table>(&text)
            .ok()
            .and_then(|table| serde_json::to_value(table).ok())
            .map(Some)
            .ok_or_else(|| format!("the file {file} is not valid TOML"))
    }

    /// Scripts and other files over the size limit are skipped, Markdown files are not.
    fn folder(
        &mut self,
        folder: &Path,
        label: &str,
        only_markdown: bool,
        depth: usize,
        docs: &mut Vec<Doc>,
    ) -> Result<(), String> {
        let bad = |_| format!("the folder {label} cannot be read");
        let real = match fs::canonicalize(folder) {
            Ok(real) => real,
            Err(error) if missing(&error) => return Ok(()),
            Err(error) => return Err(bad(error)),
        };
        if !real.is_dir() || !self.folders.insert((only_markdown, real)) {
            return Ok(());
        }
        let mut entries = fs::read_dir(folder)
            .and_then(Iterator::collect::<io::Result<Vec<_>>>)
            .map_err(bad)?;
        entries.sort_by_key(fs::DirEntry::file_name);
        for entry in entries {
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().into_owned();
            let file = under(label, &name);
            if path.is_dir() {
                if depth < MAX_DEPTH && !matches!(name.as_str(), "node_modules" | ".git") {
                    self.folder(&path, &file, only_markdown, depth + 1, docs)?;
                }
                continue;
            }
            let markdown = is_markdown(&path);
            let large =
                || fs::metadata(&path).is_ok_and(|found| found.len() > self.dirs.max_bytes as u64);
            if !markdown && (only_markdown || large()) {
                continue;
            }
            self.files += 1;
            if self.files > self.dirs.max_files {
                return Err(format!(
                    "there are more than {} agent, skill and hook files to check",
                    self.dirs.max_files
                ));
            }
            if let Some(text) = self.read(&path, &file)? {
                docs.push(Doc {
                    text: Hidden::new(text),
                    file,
                    markdown,
                });
            }
        }
        Ok(())
    }
}

fn missing(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        ErrorKind::NotFound | ErrorKind::NotADirectory | ErrorKind::InvalidFilename
    )
}

fn is_markdown(path: &Path) -> bool {
    path.extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("md"))
}

fn under(label: &str, name: &str) -> String {
    if label.is_empty() {
        name.to_owned()
    } else {
        format!("{label}/{name}")
    }
}

#[cfg(test)]
mod tests {
    use super::super::places::{Found, State};
    use super::*;
    use serde_json::json;

    fn place(kind: Kind, text: &str, server: &str, alias: &str) -> Place {
        Place {
            kind,
            file: PathBuf::from("settings.json"),
            text: Hidden::new(text.to_owned()),
            servers: vec![Found {
                name: server.to_owned(),
                alias: alias.to_owned(),
                raw: Hidden::new("{}".to_owned()),
                state: State::Stay(String::new()),
            }],
            bloody_tools: None,
            blocked: None,
        }
    }

    fn no_dirs() -> Dirs {
        Dirs {
            config: None,
            projects: vec![],
            managed: None,
            policy: false,
            max_bytes: MAX_BYTES,
            max_files: MAX_FILES,
        }
    }

    fn config_dirs(config: &Path) -> Dirs {
        Dirs {
            config: Some(config.to_path_buf()),
            ..no_dirs()
        }
    }

    fn link_folder(from: &Path, to: &Path) {
        #[cfg(unix)]
        std::os::unix::fs::symlink(to, from).unwrap();
        #[cfg(windows)]
        assert!(
            std::process::Command::new("cmd")
                .args(["/C", "mklink", "/J"])
                .args([from, to])
                .output()
                .unwrap()
                .status
                .success()
        );
    }

    fn load(
        dirs: &Dirs,
        kind: Kind,
        text: &str,
        server: &str,
        alias: &str,
    ) -> Result<Rules, String> {
        let place = place(kind, text, server, alias);
        Rules::load_from(dirs, &place)
    }

    fn write(path: &Path, text: &str) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(path, text).unwrap();
    }

    #[test]
    fn old_and_new_names_get_the_same_answer() {
        let temp = tempfile::tempdir().unwrap();
        let dirs = config_dirs(temp.path());
        let tools = vec!["delete_repo".to_owned()];
        let rule_cases = [
            ("deny", "mcp__github__delete_repo", true),
            ("deny", "mcp__github__*", true),
            ("deny", "mcp__github", true),
            ("ask", "mcp__github__*", true),
            ("deny", "mcp__*", false),
            ("deny", "Bash(rm:*)", false),
            ("allow", "mcp__github__*", false),
            ("allow", "mcp__bloody-tools", true),
            ("allow", "mcp__bloody-tools__*", true),
        ];
        for (section, rule, expected) in rule_cases {
            let settings = match section {
                "deny" => json!({"permissions": {"deny": [rule]}}).to_string(),
                "ask" => json!({"permissions": {"ask": [rule]}}).to_string(),
                _ => json!({"permissions": {"allow": [rule]}}).to_string(),
            };
            write(&temp.path().join("settings.json"), &settings);
            let rules = load(&dirs, Kind::ClaudeUser, "{}", "github", "github").unwrap();
            let stays = rules.stays("github", "bloody-tools", "github", &tools);
            assert_eq!(stays.is_some(), expected, "{section} {rule}: {stays:?}");
            if section == "allow" && rule == "mcp__github__*" {
                assert!(rules.asks_again("github", &tools), "asks_again");
            }
        }
        let hook_cases = [
            ("mcp__github__.*", true),
            ("^mcp__github", true),
            ("(?!x)y", true),
            ("mcp__.*__delete_repo", false),
            (".*", false),
            ("*", false),
            ("", false),
            ("Bash", false),
            ("Edit|Write", false),
            ("mcp__github__delete_repo", true),
        ];
        for (matcher, expected) in hook_cases {
            let settings = json!({"hooks": {"PreToolUse": [{"matcher": matcher}]}}).to_string();
            write(&temp.path().join("settings.json"), &settings);
            let rules = load(&dirs, Kind::ClaudeUser, "{}", "github", "github").unwrap();
            let stays = rules.stays("github", "bloody-tools", "github", &tools);
            assert_eq!(stays.is_some(), expected, "hook {matcher:?}: {stays:?}");
        }
    }

    #[test]
    fn a_hook_condition_is_compared_too() {
        let temp = tempfile::tempdir().unwrap();
        let dirs = config_dirs(temp.path());
        let tools = vec!["delete_repo".to_owned()];
        for (condition, expected) in [
            ("mcp__git*", true),
            ("mcp__bloody-tools__*", true),
            ("mcp__*__delete_repo", false),
            ("Bash(rm *)", false),
        ] {
            let group = json!({"matcher": "mcp__.*",
                "hooks": [{"type": "command", "if": condition, "command": "check"}]});
            let settings = json!({"hooks": {"PreToolUse": [group]}}).to_string();
            write(&temp.path().join("settings.json"), &settings);
            let rules = load(&dirs, Kind::ClaudeUser, "{}", "github", "github").unwrap();
            let stays = rules.stays("github", "bloody-tools", "github", &tools);
            assert_eq!(stays.is_some(), expected, "{condition}: {stays:?}");
        }
    }

    #[test]
    fn codex_hooks_get_the_same_answer_everywhere() {
        let tools = vec!["delete_repo".to_owned()];
        // Codex reads a pattern, also when it looks like a plain name.
        let cases = [
            ("^mcp__git", true),
            ("mcp__git.*", true),
            ("mcp__git", true),
            ("^mcp__(github|gitlab)__delete", true),
            ("^mcp__bloody-tools__.*", true),
            ("(?!x)y", true),
            ("github__delete_repo", false),
            ("mcp__.*", false),
            ("^Bash$", false),
            ("*", false),
            ("", false),
        ];
        for file in ["hooks.json", "config.toml", "requirements.toml"] {
            for (folder, managed) in [("config", false), ("work/.codex", false), ("etc", true)] {
                for (matcher, expected) in cases {
                    let temp = tempfile::tempdir().unwrap();
                    let text = if file == "hooks.json" {
                        json!({"hooks": {"PreToolUse": [{"matcher": matcher}]}}).to_string()
                    } else {
                        format!(
                            "[hooks.state.\"a:0\"]\ntrusted_hash = \"x\"\n[[hooks.PreToolUse]]\nmatcher = '{matcher}'\n"
                        )
                    };
                    write(&temp.path().join(folder).join(file), &text);
                    let dirs = Dirs {
                        projects: vec![Project {
                            folder: temp.path().join("work"),
                            label: String::new(),
                        }],
                        managed: managed.then(|| temp.path().join(folder)),
                        ..config_dirs(&temp.path().join("config"))
                    };
                    let rules = load(&dirs, Kind::Codex, "", "github", "github").unwrap();
                    let stays = rules.stays("github", "bloody-tools", "github", &tools);
                    let case = format!("{folder}/{file} {matcher:?}: {stays:?}");
                    assert_eq!(stays.is_some(), expected, "{case}");
                    assert!(stays.is_none_or(|why| why.contains(file)), "{case}");
                }
            }
        }
    }

    #[test]
    fn patterns_in_agent_and_skill_files_are_compared() {
        let temp = tempfile::tempdir().unwrap();
        let dirs = config_dirs(temp.path());
        let tools = vec!["delete_repo".to_owned()];
        for (lines, expected) in [
            ("hooks:\n  PreToolUse:\n    - matcher: \"mcp__git.*\"", true),
            (
                "hooks:\n  PreToolUse:\n    - matcher: \"mcp__git\\\\w+__.*\"",
                true,
            ),
            (
                "hooks:\n  PreToolUse:\n    - matcher: \"mcp__(?!bloody-tools).*\"",
                true,
            ),
            (
                "hooks:\n  PreToolUse:\n    - matcher: mcp__(github|gitlab)__.*",
                true,
            ),
            ("hooks: {PreToolUse: [{matcher: 'mcp__git.*'}]}", true),
            (
                "hooks: {PreToolUse: [{matcher: 'mcp__(?!bloody-tools).*'}]}",
                true,
            ),
            ("hooks:\n  PreToolUse:\n    - matcher: 'mcp__.* ('", true),
            ("hooks: {PreToolUse: [{matcher: 'mcp__.*'}]}", false),
            ("allowed-tools: Read, mcp__bloody-tools__*", true),
            ("tools:\n  - Read\n  - mcp__bloody-tools", true),
            ("tools: [Read, mcp__git*]", true),
            ("hooks:\n  PreToolUse:\n    - matcher: \"mcp__.*\"", false),
            ("tools: Read, mcp__bloody-tools__git__status", false),
            ("description: Uses mcp__bloody-tools__* a lot", false),
            (
                "tools: Read, Bash(git *)\n---\nPrefer mcp__bloody-tools__* here",
                false,
            ),
        ] {
            let file = temp.path().join("agents").join("deploy.md");
            write(&file, &format!("---\nname: deploy\n{lines}\n---\nText\n"));
            let rules = load(&dirs, Kind::ClaudeUser, "{}", "github", "github").unwrap();
            assert_eq!(rules.mentions("github"), None, "{lines}");
            let stays = rules.stays("github", "bloody-tools", "github", &tools);
            assert_eq!(stays.is_some(), expected, "{lines}: {stays:?}");
            assert!(stays.is_none_or(|why| why.contains("agents/deploy.md")));
        }
    }

    #[test]
    fn agent_front_matter_leaves_unrelated_servers_free_to_move() {
        let temp = tempfile::tempdir().unwrap();
        let dirs = config_dirs(temp.path());
        let file = temp.path().join("agents/browser.md");
        let tools = ["delete_repo".to_owned()];
        for (lines, blocked) in [
            ("tools: [Read, mcp__chrome-devtools__click]", None),
            ("allowed-tools: Bash(*), mcp__linear__list", None),
            ("allowed-tools: Read(**/*.md), mcp__linear__list", None),
            ("{matcher: 'mcp__.*', hooks: [{command: pre-check}]}", None),
            ("description: >\n  note (see mcp__other__tool", None),
            (
                "description: >\n  Search issues (see mcp__linear__list).",
                None,
            ),
            (
                "description: |\n  Search (mcp__linear__list, mcp__linear__get)",
                None,
            ),
            ("allowed-tools: mcp__linear__list(*)", None),
            ("description: >\n  **mcp__other__tool**", None),
            ("when_to_use: Search (via mcp__other__tool)", None),
            ("tools: [Read, mcp__github__delete_repo]", Some("github")),
        ] {
            write(&file, &format!("---\n{lines}\n---\n"));
            for server in ["github", "files"] {
                let rules = load(&dirs, Kind::ClaudeUser, "{}", server, server).unwrap();
                let stays = rules
                    .mentions(server)
                    .or_else(|| rules.stays(server, "bloody-tools", server, &tools));
                assert_eq!(
                    stays.is_some(),
                    blocked == Some(server),
                    "{server}: {lines}: {stays:?}"
                );
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_link_to_a_device_is_not_read() {
        let temp = tempfile::tempdir().unwrap();
        let dirs = Dirs {
            projects: vec![Project {
                folder: temp.path().to_path_buf(),
                label: String::new(),
            }],
            ..no_dirs()
        };
        std::os::unix::fs::symlink("/dev/zero", temp.path().join(".mcp.json")).unwrap();
        let error = load(&dirs, Kind::ClaudeUser, "{}", "github", "github");
        assert_eq!(
            error.err().as_deref(),
            Some("the file .mcp.json cannot be read")
        );
    }

    #[test]
    fn bloody_tools_allow_rules_block_a_move() {
        let temp = tempfile::tempdir().unwrap();
        let dirs = config_dirs(temp.path());
        let tools = vec!["delete_repo".to_owned()];
        for rule in [
            "mcp__bloody-tools",
            "mcp__bloody-tools*",
            "mcp__bloody-tools__*",
        ] {
            write(
                &temp.path().join("settings.json"),
                &json!({"permissions": {"allow": [rule]}}).to_string(),
            );
            let rules = load(&dirs, Kind::ClaudeUser, "{}", "github", "github").unwrap();
            assert!(
                rules
                    .stays("github", "bloody-tools", "github", &tools)
                    .is_some(),
                "{rule}"
            );
        }
        for rule in ["mcp__bloody-tools-project", "mcp__bloody-tools-project__*"] {
            write(
                &temp.path().join("settings.json"),
                &json!({"permissions": {"allow": [rule]}}).to_string(),
            );
            let rules = load(
                &dirs,
                Kind::ClaudeProject("work".to_owned()),
                "{}",
                "github",
                "github",
            )
            .unwrap();
            assert!(
                rules
                    .stays("github", "bloody-tools-project", "github", &tools)
                    .is_some(),
                "{rule}"
            );
        }
    }

    #[test]
    fn odd_server_names() {
        let temp = tempfile::tempdir().unwrap();
        let dirs = config_dirs(temp.path());
        write(
            &temp.path().join("settings.json"),
            &json!({"permissions": {"deny": ["mcp__my_server_v2__run"]}}).to_string(),
        );
        let rules = load(
            &dirs,
            Kind::ClaudeUser,
            "{}",
            "my server.v2",
            "my-server.v2",
        )
        .unwrap();
        let tools = vec!["run".to_owned()];
        assert!(
            rules
                .stays("my server.v2", "bloody-tools", "my-server.v2", &tools)
                .is_some()
        );
        assert_eq!(
            rules.mentions("my server.v2").as_deref(),
            Some("a deny rule in settings.json names it")
        );
    }

    #[test]
    fn managed_settings_block_claude() {
        let temp = tempfile::tempdir().unwrap();
        let managed = temp.path().join("managed");
        fs::create_dir_all(managed.join("managed-settings.d")).unwrap();
        let dirs = Dirs {
            managed: Some(managed.clone()),
            ..no_dirs()
        };
        assert!(load(&dirs, Kind::ClaudeUser, "{}", "github", "github").is_ok());
        write(&managed.join("managed-settings.json"), "{}");
        let error = load(&dirs, Kind::ClaudeUser, "{}", "github", "github")
            .err()
            .unwrap();
        assert!(
            error.contains("company-managed Claude Code settings"),
            "{error}"
        );
        let temp = tempfile::tempdir().unwrap();
        let managed = temp.path().join("managed");
        fs::create_dir_all(managed.join("managed-settings.d")).unwrap();
        write(&managed.join("managed-settings.d").join("rule.json"), "{}");
        let dirs = Dirs {
            managed: Some(managed),
            ..no_dirs()
        };
        assert!(load(&dirs, Kind::ClaudeUser, "{}", "github", "github").is_err());
    }

    #[test]
    fn managed_settings_block_codex() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("requirements.toml");
        write(&path, "model = \"x\"\n");
        let dirs = Dirs {
            managed: Some(temp.path().to_path_buf()),
            ..no_dirs()
        };
        assert!(load(&dirs, Kind::Codex, "{}", "github", "github").is_ok());
        write(&path, "[mcp_servers.github]\ncommand = \"x\"\n");
        let error = load(&dirs, Kind::Codex, "{}", "github", "github")
            .err()
            .unwrap();
        assert!(error.contains("company-managed Codex settings"), "{error}");
    }

    #[test]
    fn unreadable_rules_file_keeps_everything() {
        let temp = tempfile::tempdir().unwrap();
        let dirs = config_dirs(temp.path());
        write(&temp.path().join("settings.json"), "{broken");
        let error = load(&dirs, Kind::ClaudeUser, "{}", "github", "github")
            .err()
            .unwrap();
        assert!(error.contains("settings.json"), "{error}");
    }

    #[test]
    fn too_much_to_read_keeps_everything() {
        let temp = tempfile::tempdir().unwrap();
        write(
            &temp.path().join("settings.json"),
            &json!({"permissions": {"deny": ["mcp__github__delete_repo"]}}).to_string(),
        );
        let dirs = Dirs {
            config: Some(temp.path().to_path_buf()),
            max_bytes: 16,
            ..no_dirs()
        };
        assert!(load(&dirs, Kind::ClaudeUser, "{}", "github", "github").is_err());

        let temp = tempfile::tempdir().unwrap();
        write(&temp.path().join("settings.json"), "{}");
        write(&temp.path().join("agents/one.md"), "one");
        write(&temp.path().join("agents/two.md"), "two");
        let dirs = Dirs {
            config: Some(temp.path().to_path_buf()),
            max_files: 1,
            ..no_dirs()
        };
        let error = load(&dirs, Kind::ClaudeUser, "{}", "github", "github")
            .err()
            .unwrap();
        assert!(error.contains("more than 1 agent"), "{error}");
    }

    #[test]
    fn a_name_inside_a_longer_name_does_not_count() {
        let temp = tempfile::tempdir().unwrap();
        let dirs = config_dirs(temp.path());
        write(
            &temp.path().join("settings.json"),
            &json!({"permissions": {"deny": ["mcp__github-enterprise"]}}).to_string(),
        );
        write(
            &temp.path().join("agents/marker.md"),
            "use mcp__github-enterprise__tool",
        );
        write(
            &temp.path().join("agents/front.md"),
            "---\ntools: github-enterprise\n---\nbody",
        );
        let rules = load(&dirs, Kind::ClaudeUser, "{}", "github", "github").unwrap();
        assert!(rules.mentions("github").is_none());
        assert!(rules.mentions("github-enterprise").is_some());
        let tools = vec!["run".to_owned()];
        assert!(
            rules
                .stays("github", "bloody-tools", "github", &tools)
                .is_none()
        );
        assert!(
            rules
                .stays(
                    "github-enterprise",
                    "bloody-tools",
                    "github-enterprise",
                    &tools
                )
                .is_some()
        );
    }

    #[test]
    fn what_names_it_is_seen_before_it_starts() {
        let named = |settings: Json| {
            let temp = tempfile::tempdir().unwrap();
            write(&temp.path().join("settings.json"), &settings.to_string());
            load(
                &config_dirs(temp.path()),
                Kind::ClaudeUser,
                "{}",
                "github",
                "github",
            )
            .unwrap()
            .mentions("github")
        };
        assert_eq!(
            named(json!({"permissions": {"deny": ["mcp__github__not_in_todays_list"]}})).as_deref(),
            Some("a deny rule in settings.json names it")
        );
        assert_eq!(
            named(json!({"hooks": {"PreToolUse": [{"hooks": [{"if": "mcp__github__*"}]}]}}))
                .as_deref(),
            Some("a hook in settings.json names it")
        );
        assert_eq!(
            named(json!({"permissions": {"allow": ["mcp__github"]}})),
            None
        );
        let temp = tempfile::tempdir().unwrap();
        write(
            &temp.path().join("settings.json"),
            r#"{"deniedMcpServers": []}"#,
        );
        assert!(
            load(
                &config_dirs(temp.path()),
                Kind::ClaudeUser,
                "{}",
                "github",
                "github"
            )
            .is_err()
        );
    }

    #[test]
    fn linked_folders_and_scripts_are_read() {
        let temp = tempfile::tempdir().unwrap();
        let shared = temp.path().join("shared");
        let config = temp.path().join("config");
        write(&shared.join("SKILL.md"), "allowed-tools: mcp__github__read");
        fs::create_dir_all(config.join("skills")).unwrap();
        link_folder(&config.join("skills").join("review"), &shared);
        // A link back up must end.
        link_folder(&shared.join("up"), &config);
        write(
            &config.join("hooks/check.py"),
            "if tool == 'mcp__files__delete':",
        );
        write(&config.join("hooks/large.bin"), &"x".repeat(2_000_000));
        let rules = load(
            &config_dirs(&config),
            Kind::ClaudeUser,
            "{}",
            "github",
            "github",
        )
        .unwrap();
        assert_eq!(
            rules.mentions("github").as_deref(),
            Some("your file skills/review/SKILL.md names it")
        );
        assert_eq!(
            rules.mentions("files").as_deref(),
            Some("your file hooks/check.py names it")
        );
    }

    #[test]
    fn codex_in_the_home_folder_and_in_projects() {
        let home = tempfile::tempdir().unwrap();
        let config = home.path().join(".codex");
        write(
            &config.join("config.toml"),
            "[mcp_servers.github]\ncommand = \"x\"\n",
        );
        write(&config.join("sessions/long.jsonl"), &"x".repeat(2_000_000));
        let project = home.path().join("work");
        let dirs = Dirs {
            config: Some(config),
            projects: vec![
                Project {
                    folder: home.path().to_path_buf(),
                    label: String::new(),
                },
                Project {
                    folder: project.clone(),
                    label: "work".into(),
                },
            ],
            ..no_dirs()
        };
        let load = || load(&dirs, Kind::Codex, "", "github", "github").unwrap();
        assert_eq!(load().mentions("github"), None);
        write(
            &project.join(".codex/config.toml"),
            "[mcp_servers.github]\nenabled = false\n",
        );
        assert_eq!(
            load().mentions("github").as_deref(),
            Some("the project file work/.codex/config.toml has a server with the same name")
        );
    }

    #[test]
    fn codex_config_folder_uses_codex_home_not_link_target() {
        let temp = tempfile::tempdir().unwrap();
        let target = temp.path().join("dotfiles");
        let codex_home = temp.path().join("codex");
        fs::create_dir_all(&target).unwrap();
        fs::create_dir_all(&codex_home).unwrap();
        let mut codex_place = place(Kind::Codex, "", "github", "github");
        codex_place.file = target.join("config.toml");
        let dirs = Dirs::real_with_codex(
            &codex_place,
            temp.path(),
            Some(codex_home.join("config.toml")),
        )
        .unwrap();
        assert_eq!(dirs.config.as_deref(), Some(codex_home.as_path()));
    }

    #[test]
    fn non_object_hook_is_an_error() {
        let temp = tempfile::tempdir().unwrap();
        let dirs = config_dirs(temp.path());
        write(
            &temp.path().join("settings.json"),
            r#"{"hooks":{"PreToolUse":[42]}}"#,
        );
        assert!(load(&dirs, Kind::ClaudeUser, "{}", "github", "github").is_err());
    }
}
