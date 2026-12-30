//! The person's own rules, hooks and files that depend on a server's name.
use super::places::{Kind, Place};
use crate::backends::hidden::Hidden;
use regex::Regex;
use serde_json::Value as Json;
use std::{
    collections::{BTreeMap, BTreeSet},
    env, fs,
    path::{Path, PathBuf},
};

const MAX_BYTES: u64 = 1024 * 1024;
const MAX_MARKDOWN: usize = 2_000;
const MAX_DEPTH: usize = 6;

#[derive(Clone, Copy, PartialEq)]
enum RuleKind {
    Deny,
    Ask,
    Allow,
}

struct Rule {
    kind: RuleKind,
    text: Hidden,
    label: String,
}

struct Hook {
    matcher: Hidden,
    label: String,
}

struct TextDoc {
    label: String,
    text: Hidden,
    markdown: bool,
}

#[derive(Clone)]
struct ProjectDir {
    folder: PathBuf,
    prefix: String,
}

/// The folders and limits one load reads. Tests build this directly.
#[derive(Clone)]
pub(super) struct Dirs {
    claude_config: Option<PathBuf>,
    projects: Vec<ProjectDir>,
    claude_managed: Vec<PathBuf>,
    claude_managed_plists: Vec<PathBuf>,
    claude_registry: bool,
    codex: Option<PathBuf>,
    project: Option<PathBuf>,
    codex_requirements: Option<PathBuf>,
    max_bytes: u64,
    max_markdown: usize,
}

impl Dirs {
    fn empty() -> Self {
        Self {
            claude_config: None,
            projects: vec![],
            claude_managed: vec![],
            claude_managed_plists: vec![],
            claude_registry: false,
            codex: None,
            project: None,
            codex_requirements: None,
            max_bytes: MAX_BYTES,
            max_markdown: MAX_MARKDOWN,
        }
    }
}

pub(super) struct Rules {
    rules: Vec<Rule>,
    hooks: Vec<Hook>,
    docs: Vec<TextDoc>,
    mcp_projects: Vec<BTreeSet<String>>,
    entry: String,
    aliases: BTreeMap<String, String>,
}

impl Rules {
    /// An error says why this client stays as it is.
    pub fn load(place: &Place, root: &Path) -> Result<Self, String> {
        let dirs = real_dirs(place, root);
        Self::load_from(&dirs, place, root)
    }

    fn load_from(dirs: &Dirs, place: &Place, _root: &Path) -> Result<Self, String> {
        let mut rules = Self {
            rules: vec![],
            hooks: vec![],
            docs: vec![],
            mcp_projects: vec![],
            entry: place.kind.entry_name().to_owned(),
            aliases: place
                .servers
                .iter()
                .map(|server| (server.name.clone(), server.alias.clone()))
                .collect(),
        };
        match place.kind {
            Kind::ClaudeUser | Kind::ClaudeProject(_) => rules.load_claude(dirs)?,
            Kind::Codex => rules.load_codex(dirs)?,
        }
        Ok(rules)
    }

    /// Checked before a server starts. Says which file names the server.
    pub fn mentions(&self, server: &str) -> Option<String> {
        for doc in &self.docs {
            let text = doc.text.expose();
            if mentions_mcp(text, server) || (doc.markdown && front_matter_names(text, server)) {
                return Some(format!("your file {}", doc.label));
            }
        }
        if self
            .mcp_projects
            .iter()
            .any(|servers| servers.contains(server))
        {
            return Some("the project file .mcp.json has a server with the same name".to_owned());
        }
        None
    }

    /// Why a server has to stay: a rule or hook would answer differently for the new names.
    pub fn stays(
        &self,
        server: &str,
        entry: &str,
        alias: &str,
        tools: &[String],
    ) -> Option<String> {
        let fallback = ["tool".to_owned()];
        let tools = if tools.is_empty() {
            &fallback[..]
        } else {
            tools
        };
        for rule in &self.rules {
            let text = rule.text.expose();
            for tool in tools {
                let (old, new) = sides(server, entry, alias, tool);
                match rule.kind {
                    RuleKind::Deny | RuleKind::Ask => {
                        if rule_matches(text, &old) != rule_matches(text, &new) {
                            let kind = if rule.kind == RuleKind::Deny {
                                "a deny"
                            } else {
                                "an ask"
                            };
                            return Some(format!(
                                "{kind} rule in {} is written for its old name",
                                rule.label
                            ));
                        }
                    }
                    RuleKind::Allow => {
                        if rule_matches(text, &new) && !rule_matches(text, &old) {
                            return Some(format!(
                                "an allow rule in {} is written for its new name",
                                rule.label
                            ));
                        }
                    }
                }
            }
        }
        for hook in &self.hooks {
            let matcher = hook.matcher.expose();
            for tool in tools {
                let (old, new) = sides(server, entry, alias, tool);
                match (hook_matches(matcher, &old), hook_matches(matcher, &new)) {
                    (Err(()), _) | (_, Err(())) => {
                        return Some(format!("a hook in {} cannot be read", hook.label));
                    }
                    (Ok(old), Ok(new)) if old != new => {
                        return Some(format!(
                            "a hook in {} is written for its old name",
                            hook.label
                        ));
                    }
                    _ => {}
                }
            }
        }
        None
    }

    /// True when an "always allow" rule no longer covers the new names.
    pub fn asks_again(&self, server: &str, tools: &[String]) -> bool {
        let entry = self.entry.as_str();
        let alias = self
            .aliases
            .get(server)
            .map(String::as_str)
            .unwrap_or(server);
        let fallback = ["tool".to_owned()];
        let tools = if tools.is_empty() {
            &fallback[..]
        } else {
            tools
        };
        self.rules
            .iter()
            .filter(|rule| rule.kind == RuleKind::Allow)
            .any(|rule| {
                let text = rule.text.expose();
                tools.iter().any(|tool| {
                    let (old, new) = sides(server, entry, alias, tool);
                    rule_matches(text, &old) && !rule_matches(text, &new)
                })
            })
    }
}

fn norm(name: &str) -> String {
    name.chars()
        .map(|c| {
            if c.is_alphanumeric() || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

struct Side {
    name: String,
    servers: Vec<String>,
}

fn sides(server: &str, entry: &str, alias: &str, tool: &str) -> (Side, Side) {
    let server = norm(server);
    let entry = norm(entry);
    let alias = norm(alias);
    let tool = norm(tool);
    (
        Side {
            name: format!("mcp__{server}__{tool}"),
            servers: vec![format!("mcp__{server}")],
        },
        Side {
            name: format!("mcp__{entry}__{alias}__{tool}"),
            servers: vec![format!("mcp__{entry}"), format!("mcp__{entry}__{alias}")],
        },
    )
}

fn glob_match(pattern: &str, text: &str) -> bool {
    let parts: Vec<&str> = pattern.split('*').collect();
    if parts.len() == 1 {
        return pattern == text;
    }
    let mut pos = 0;
    for (index, part) in parts.iter().enumerate() {
        if index == 0 {
            if !text.starts_with(part) {
                return false;
            }
            pos = part.len();
        } else if index + 1 == parts.len() {
            if text.len() - pos < part.len() || !text[pos..].ends_with(part) {
                return false;
            }
        } else {
            let Some(found) = text[pos..].find(part) else {
                return false;
            };
            pos += found + part.len();
        }
    }
    true
}

fn rule_matches(rule: &str, side: &Side) -> bool {
    if rule.contains('*') {
        glob_match(rule, &side.name)
    } else {
        rule == side.name || side.servers.iter().any(|server| server == rule)
    }
}

fn hook_matches(matcher: &str, side: &Side) -> Result<bool, ()> {
    if matcher.is_empty() || matcher == "*" {
        return Ok(true);
    }
    let plain = matcher
        .chars()
        .all(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | ' ' | ',' | '|'));
    if plain {
        return Ok(matcher
            .split([',', '|'])
            .map(str::trim)
            .filter(|part| !part.is_empty())
            .any(|part| part == side.name));
    }
    match Regex::new(matcher) {
        Ok(regex) => Ok(regex.is_match(&side.name)),
        Err(_) => Err(()),
    }
}

fn mentions_mcp(text: &str, server: &str) -> bool {
    let mut names = vec![server.to_owned()];
    let normalized = norm(server);
    if normalized != server {
        names.push(normalized);
    }
    names.iter().any(|name| {
        let needle = format!("mcp__{name}");
        let mut start = 0;
        while let Some(found) = text[start..].find(&needle) {
            let end = start + found + needle.len();
            let ok = match text[end..].chars().next() {
                None => true,
                Some(next) => !(next.is_alphanumeric() || next == '-'),
            };
            if ok {
                return true;
            }
            start = end;
        }
        false
    })
}

fn word_contains(text: &str, word: &str) -> bool {
    let mut start = 0;
    while let Some(found) = text[start..].find(word) {
        let begin = start + found;
        let end = begin + word.len();
        let before = text[..begin].chars().next_back();
        let after = text[end..].chars().next();
        let clear =
            |c: Option<char>| c.is_none_or(|c| !(c.is_alphanumeric() || c == '_' || c == '-'));
        if clear(before) && clear(after) {
            return true;
        }
        start = end;
    }
    false
}

fn front_matter_names(text: &str, server: &str) -> bool {
    let mut lines = text.lines();
    if lines.next().map(str::trim_end) != Some("---") {
        return false;
    }
    let mut in_tools = false;
    let mut key_indent = 0;
    for line in lines {
        if line.trim_end() == "---" {
            break;
        }
        let trimmed = line.trim_start();
        let indent = line.len() - trimmed.len();
        if let Some((key, rest)) = trimmed.split_once(':') {
            let key = key.trim();
            if key == "tools" || key == "mcpServers" {
                in_tools = true;
                key_indent = indent;
                if word_contains(rest, server) {
                    return true;
                }
                continue;
            }
            if indent <= key_indent && !trimmed.starts_with('-') {
                in_tools = false;
            }
        }
        if in_tools
            && (trimmed.starts_with('-') || indent > key_indent)
            && word_contains(trimmed, server)
        {
            return true;
        }
    }
    false
}

fn claude_config_dir() -> Option<PathBuf> {
    env::var_os("CLAUDE_CONFIG_DIR")
        .filter(|p| !p.is_empty())
        .map(PathBuf::from)
        .or_else(|| env::home_dir().map(|home| home.join(".claude")))
}

fn codex_dir() -> Option<PathBuf> {
    env::var_os("CODEX_HOME")
        .filter(|p| !p.is_empty())
        .map(PathBuf::from)
        .or_else(|| env::home_dir().map(|home| home.join(".codex")))
}

fn existing_dir(path: &Path) -> bool {
    match fs::symlink_metadata(path) {
        Ok(meta) => !meta.file_type().is_symlink() && meta.is_dir(),
        Err(_) => false,
    }
}

fn relative_label(base: &Path, path: &Path) -> String {
    path.strip_prefix(base)
        .unwrap_or(path)
        .components()
        .map(|part| part.as_os_str().to_string_lossy().into_owned())
        .collect::<Vec<_>>()
        .join("/")
}

fn project_prefix(home: Option<&Path>, folder: &Path) -> String {
    if let Some(home) = home
        && folder.starts_with(home)
    {
        let label = relative_label(home, folder);
        if !label.is_empty() {
            return label;
        }
    }
    folder
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default()
}

fn claude_projects(place: &Place, root: &Path) -> Vec<ProjectDir> {
    let mut projects = vec![ProjectDir {
        folder: root.to_path_buf(),
        prefix: String::new(),
    }];
    if let Kind::ClaudeUser = place.kind {
        let text = place.text.expose();
        let text = text.strip_prefix('\u{feff}').unwrap_or(text);
        if let Ok(Json::Object(obj)) = serde_json::from_str::<Json>(text)
            && let Some(Json::Object(map)) = obj.get("projects")
        {
            let home = env::home_dir();
            for key in map.keys() {
                let folder = PathBuf::from(key);
                if !existing_dir(&folder) {
                    continue;
                }
                let duplicate = projects.iter().any(|project| {
                    project.folder == folder
                        || same_file::is_same_file(&project.folder, &folder).unwrap_or(false)
                });
                if duplicate {
                    continue;
                }
                projects.push(ProjectDir {
                    prefix: project_prefix(home.as_deref(), &folder),
                    folder,
                });
            }
        }
    }
    projects
}

#[cfg(target_os = "macos")]
fn claude_managed_folders() -> Vec<PathBuf> {
    vec![PathBuf::from("/Library/Application Support/ClaudeCode")]
}

#[cfg(all(unix, not(target_os = "macos")))]
fn claude_managed_folders() -> Vec<PathBuf> {
    vec![PathBuf::from("/etc/claude-code")]
}

#[cfg(windows)]
fn claude_managed_folders() -> Vec<PathBuf> {
    let base = env::var_os("ProgramFiles")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Program Files"));
    vec![base.join("ClaudeCode")]
}

#[cfg(target_os = "macos")]
fn claude_managed_plists() -> Vec<PathBuf> {
    let dir = PathBuf::from("/Library/Managed Preferences");
    let mut paths = vec![dir.join("com.anthropic.claudecode.plist")];
    if let Some(user) = env::var_os("USER") {
        paths.push(dir.join(user).join("com.anthropic.claudecode.plist"));
    }
    paths
}

#[cfg(not(target_os = "macos"))]
fn claude_managed_plists() -> Vec<PathBuf> {
    vec![]
}

#[cfg(windows)]
fn claude_registry_policy() -> bool {
    use windows_sys::Win32::System::Registry::{
        HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, RRF_RT_ANY, RegGetValueW,
    };
    let subkey: Vec<u16> = "SOFTWARE\\Policies\\ClaudeCode"
        .encode_utf16()
        .chain([0])
        .collect();
    let value: Vec<u16> = "Settings".encode_utf16().chain([0]).collect();
    for root in [HKEY_LOCAL_MACHINE, HKEY_CURRENT_USER] {
        let mut data = [0u8; 16];
        let mut size = data.len() as u32;
        // SAFETY: both names are null-terminated and the buffer and its size are valid for the call.
        let result = unsafe {
            RegGetValueW(
                root,
                subkey.as_ptr(),
                value.as_ptr(),
                RRF_RT_ANY,
                std::ptr::null_mut(),
                data.as_mut_ptr().cast(),
                &mut size,
            )
        };
        if result == 0 || result == 234 {
            return true;
        }
    }
    false
}

#[cfg(not(windows))]
fn claude_registry_policy() -> bool {
    false
}

#[cfg(windows)]
fn codex_requirements_path() -> Option<PathBuf> {
    let base = env::var_os("ProgramData")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\ProgramData"));
    Some(base.join("OpenAI").join("Codex").join("requirements.toml"))
}

#[cfg(not(windows))]
fn codex_requirements_path() -> Option<PathBuf> {
    Some(PathBuf::from("/etc/codex/requirements.toml"))
}

fn real_dirs(place: &Place, root: &Path) -> Dirs {
    let mut dirs = Dirs::empty();
    match place.kind {
        Kind::ClaudeUser | Kind::ClaudeProject(_) => {
            dirs.claude_config = claude_config_dir();
            dirs.projects = claude_projects(place, root);
            dirs.claude_managed = claude_managed_folders();
            dirs.claude_managed_plists = claude_managed_plists();
            dirs.claude_registry = claude_registry_policy();
        }
        Kind::Codex => {
            dirs.codex = codex_dir();
            dirs.project = Some(root.to_path_buf());
            dirs.codex_requirements = codex_requirements_path();
        }
    }
    dirs
}

enum Present {
    Missing,
    Text(String),
}

fn read_limited(path: &Path, label: &str, max_bytes: u64) -> Result<Present, String> {
    let meta = match fs::metadata(path) {
        Ok(meta) => meta,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Present::Missing),
        Err(_) => return Err(format!("the file {label} cannot be read")),
    };
    if !meta.is_file() {
        return Err(format!("the file {label} cannot be read"));
    }
    if meta.len() > max_bytes {
        return Err(format!(
            "the file {label} is too large for Brisk to read safely"
        ));
    }
    let bytes = fs::read(path).map_err(|_| format!("the file {label} cannot be read"))?;
    if bytes.len() as u64 > max_bytes {
        return Err(format!(
            "the file {label} is too large for Brisk to read safely"
        ));
    }
    String::from_utf8(bytes)
        .map(Present::Text)
        .map_err(|_| format!("the file {label} cannot be read as text"))
}

struct Reader {
    max_bytes: u64,
    max_markdown: usize,
    markdown_seen: usize,
}

impl Reader {
    fn new(dirs: &Dirs) -> Self {
        Self {
            max_bytes: dirs.max_bytes,
            max_markdown: dirs.max_markdown,
            markdown_seen: 0,
        }
    }

    fn read(&self, path: &Path, label: &str) -> Result<Present, String> {
        read_limited(path, label, self.max_bytes)
    }

    fn count_markdown(&mut self) -> Result<(), String> {
        self.markdown_seen += 1;
        if self.markdown_seen > self.max_markdown {
            return Err("there are more Markdown files than Brisk can read safely".to_owned());
        }
        Ok(())
    }
}

fn is_markdown(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("md"))
}

fn collect_dir(
    dir: &Path,
    rel: &str,
    depth: usize,
    only_md: bool,
    reader: &mut Reader,
    out: &mut Vec<TextDoc>,
) -> Result<(), String> {
    let meta = match fs::symlink_metadata(dir) {
        Ok(meta) => meta,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(_) => return Err(format!("the folder {rel} cannot be read")),
    };
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return Ok(());
    }
    let mut entries = Vec::new();
    for entry in fs::read_dir(dir).map_err(|_| format!("the folder {rel} cannot be read"))? {
        entries.push(entry.map_err(|_| format!("the folder {rel} cannot be read"))?);
    }
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        let file_type = entry
            .file_type()
            .map_err(|_| format!("the folder {rel} cannot be read"))?;
        if file_type.is_symlink() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        let child_rel = if rel.is_empty() {
            name
        } else {
            format!("{rel}/{name}")
        };
        if file_type.is_dir() {
            if depth < MAX_DEPTH {
                collect_dir(&entry.path(), &child_rel, depth + 1, only_md, reader, out)?;
            }
        } else if file_type.is_file() {
            let markdown = is_markdown(&entry.path());
            if only_md && !markdown {
                continue;
            }
            if markdown {
                reader.count_markdown()?;
            }
            let text = match reader.read(&entry.path(), &child_rel)? {
                Present::Missing => continue,
                Present::Text(text) => text,
            };
            out.push(TextDoc {
                label: child_rel,
                text: Hidden::new(text),
                markdown,
            });
        }
    }
    Ok(())
}

fn project_label(prefix: &str, rel: &str) -> String {
    if prefix.is_empty() {
        rel.to_owned()
    } else {
        format!("{prefix}/{rel}")
    }
}

fn read_mcp_names(
    path: &Path,
    label: &str,
    reader: &Reader,
) -> Result<Option<BTreeSet<String>>, String> {
    let text = match reader.read(path, label)? {
        Present::Missing => return Ok(None),
        Present::Text(text) => text,
    };
    let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
    let value: Json =
        serde_json::from_str(text).map_err(|_| format!("the file {label} is not valid JSON"))?;
    let Some(obj) = value.as_object() else {
        return Err(format!("the file {label} cannot be read"));
    };
    let Some(servers) = obj.get("mcpServers") else {
        return Ok(Some(BTreeSet::new()));
    };
    let Some(map) = servers.as_object() else {
        return Err(format!("the file {label} cannot be read"));
    };
    Ok(Some(map.keys().cloned().collect()))
}

fn managed_claude(dirs: &Dirs) -> bool {
    if dirs.claude_registry {
        return true;
    }
    if dirs
        .claude_managed_plists
        .iter()
        .any(|path| path.try_exists().unwrap_or(false))
    {
        return true;
    }
    for dir in &dirs.claude_managed {
        if dir
            .join("managed-settings.json")
            .try_exists()
            .unwrap_or(false)
            || dir.join("managed-mcp.json").try_exists().unwrap_or(false)
        {
            return true;
        }
        let drop = dir.join("managed-settings.d");
        match fs::read_dir(&drop) {
            Ok(mut entries) => {
                if entries.next().is_some() {
                    return true;
                }
            }
            Err(_) => {
                if drop.try_exists().unwrap_or(false) {
                    return true;
                }
            }
        }
    }
    false
}

fn managed_codex_requirements(path: &Path, max_bytes: u64) -> Result<bool, String> {
    let label = "requirements.toml";
    let text = match read_limited(path, label, max_bytes)? {
        Present::Missing => return Ok(false),
        Present::Text(text) => text,
    };
    let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
    let table: toml::Table =
        toml::from_str(text).map_err(|_| format!("the file {label} cannot be read"))?;
    Ok(table.contains_key("mcp_servers"))
}

impl Rules {
    fn load_claude(&mut self, dirs: &Dirs) -> Result<(), String> {
        if managed_claude(dirs) {
            return Err("this computer has company-managed Claude Code settings".to_owned());
        }
        let mut reader = Reader::new(dirs);
        if let Some(config) = &dirs.claude_config {
            self.read_claude_settings(&config.join("settings.json"), "settings.json", &reader)?;
            for name in ["agents", "commands", "skills"] {
                collect_dir(
                    &config.join(name),
                    name,
                    0,
                    true,
                    &mut reader,
                    &mut self.docs,
                )?;
            }
        }
        for project in &dirs.projects {
            let settings = project_label(&project.prefix, ".claude/settings.json");
            self.read_claude_settings(
                &project.folder.join(".claude").join("settings.json"),
                &settings,
                &reader,
            )?;
            let local = project_label(&project.prefix, ".claude/settings.local.json");
            self.read_claude_settings(
                &project.folder.join(".claude").join("settings.local.json"),
                &local,
                &reader,
            )?;
            let mcp_label = project_label(&project.prefix, ".mcp.json");
            if let Some(names) =
                read_mcp_names(&project.folder.join(".mcp.json"), &mcp_label, &reader)?
            {
                self.mcp_projects.push(names);
            }
            for name in ["agents", "commands", "skills"] {
                let rel = project_label(&project.prefix, &format!(".claude/{name}"));
                collect_dir(
                    &project.folder.join(".claude").join(name),
                    &rel,
                    0,
                    true,
                    &mut reader,
                    &mut self.docs,
                )?;
            }
        }
        Ok(())
    }

    fn read_claude_settings(
        &mut self,
        path: &Path,
        label: &str,
        reader: &Reader,
    ) -> Result<(), String> {
        let text = match reader.read(path, label)? {
            Present::Missing => return Ok(()),
            Present::Text(text) => text,
        };
        let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
        let value: Json = serde_json::from_str(text)
            .map_err(|_| format!("the file {label} is not valid JSON"))?;
        let Some(obj) = value.as_object() else {
            return Err(format!("the file {label} cannot be read"));
        };
        if let Some(permissions) = obj.get("permissions") {
            let Some(map) = permissions.as_object() else {
                return Err(format!("the file {label} cannot be read"));
            };
            for (key, kind) in [
                ("deny", RuleKind::Deny),
                ("ask", RuleKind::Ask),
                ("allow", RuleKind::Allow),
            ] {
                let Some(value) = map.get(key) else {
                    continue;
                };
                let Some(items) = value.as_array() else {
                    return Err(format!("the file {label} cannot be read"));
                };
                for item in items {
                    let Some(rule) = item.as_str() else {
                        return Err(format!("the file {label} cannot be read"));
                    };
                    self.rules.push(Rule {
                        kind,
                        text: Hidden::new(rule.to_owned()),
                        label: label.to_owned(),
                    });
                }
            }
        }
        if let Some(hooks) = obj.get("hooks") {
            let Some(events) = hooks.as_object() else {
                return Err(format!("the file {label} cannot be read"));
            };
            for event in events.values() {
                let Some(items) = event.as_array() else {
                    return Err(format!("the file {label} cannot be read"));
                };
                for item in items {
                    let Some(item) = item.as_object() else {
                        return Err(format!("the file {label} cannot be read"));
                    };
                    let matcher = match item.get("matcher") {
                        None | Some(Json::Null) => continue,
                        Some(Json::String(matcher)) => matcher,
                        Some(_) => return Err(format!("the file {label} cannot be read")),
                    };
                    self.hooks.push(Hook {
                        matcher: Hidden::new(matcher.clone()),
                        label: label.to_owned(),
                    });
                }
            }
        }
        Ok(())
    }

    fn load_codex(&mut self, dirs: &Dirs) -> Result<(), String> {
        if let Some(path) = &dirs.codex_requirements
            && managed_codex_requirements(path, dirs.max_bytes)?
        {
            return Err("this computer has company-managed Codex settings".to_owned());
        }
        let mut reader = Reader::new(dirs);
        if let Some(codex) = &dirs.codex {
            self.add_doc(
                &codex.join("config.toml"),
                "config.toml",
                false,
                false,
                &mut reader,
            )?;
            self.add_doc(
                &codex.join("hooks.json"),
                "hooks.json",
                false,
                true,
                &mut reader,
            )?;
            self.add_doc(
                &codex.join("AGENTS.md"),
                "AGENTS.md",
                true,
                false,
                &mut reader,
            )?;
        }
        if let Some(project) = &dirs.project {
            self.add_doc(
                &project.join("AGENTS.md"),
                "AGENTS.md",
                true,
                false,
                &mut reader,
            )?;
            let codex_project = project.join(".codex");
            match fs::symlink_metadata(&codex_project) {
                Ok(meta) if meta.file_type().is_symlink() => {}
                Ok(meta) if meta.is_dir() => {
                    collect_dir(
                        &codex_project,
                        ".codex",
                        0,
                        false,
                        &mut reader,
                        &mut self.docs,
                    )?;
                }
                Ok(meta) if meta.is_file() => {
                    let markdown = is_markdown(&codex_project);
                    if let Present::Text(text) = reader.read(&codex_project, ".codex")? {
                        if markdown {
                            reader.count_markdown()?;
                        }
                        self.docs.push(TextDoc {
                            label: ".codex".to_owned(),
                            text: Hidden::new(text),
                            markdown,
                        });
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }

    fn add_doc(
        &mut self,
        path: &Path,
        label: &str,
        markdown: bool,
        require_json: bool,
        reader: &mut Reader,
    ) -> Result<(), String> {
        let text = match reader.read(path, label)? {
            Present::Missing => return Ok(()),
            Present::Text(text) => text,
        };
        if markdown {
            reader.count_markdown()?;
        }
        if require_json {
            let clean_text = text.strip_prefix('\u{feff}').unwrap_or(&text);
            if serde_json::from_str::<Json>(clean_text).is_err() {
                return Err(format!("the file {label} is not valid JSON"));
            }
        }
        self.docs.push(TextDoc {
            label: label.to_owned(),
            text: Hidden::new(text),
            markdown,
        });
        Ok(())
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
            brisk: None,
            blocked: None,
        }
    }

    fn claude_dirs(config: &Path) -> Dirs {
        Dirs {
            claude_config: Some(config.to_path_buf()),
            ..Dirs::empty()
        }
    }

    fn load(
        dirs: &Dirs,
        kind: Kind,
        text: &str,
        server: &str,
        alias: &str,
    ) -> Result<Rules, String> {
        let place = place(kind, text, server, alias);
        Rules::load_from(dirs, &place, Path::new("."))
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
        let dirs = claude_dirs(temp.path());
        let tools = vec!["delete_repo".to_owned()];
        let rule_cases = [
            ("deny", "mcp__github__delete_repo", true),
            ("deny", "mcp__github__*", true),
            ("deny", "mcp__github", true),
            ("ask", "mcp__github__*", true),
            ("deny", "mcp__*", false),
            ("deny", "Bash(rm:*)", false),
            ("allow", "mcp__github__*", false),
            ("allow", "mcp__brisk", true),
            ("allow", "mcp__brisk__*", true),
        ];
        for (section, rule, expected) in rule_cases {
            let settings = match section {
                "deny" => json!({"permissions": {"deny": [rule]}}).to_string(),
                "ask" => json!({"permissions": {"ask": [rule]}}).to_string(),
                _ => json!({"permissions": {"allow": [rule]}}).to_string(),
            };
            write(&temp.path().join("settings.json"), &settings);
            let rules = load(&dirs, Kind::ClaudeUser, "{}", "github", "github").unwrap();
            let stays = rules.stays("github", "brisk", "github", &tools);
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
            let stays = rules.stays("github", "brisk", "github", &tools);
            assert_eq!(stays.is_some(), expected, "hook {matcher:?}: {stays:?}");
        }
    }

    #[test]
    fn brisk_allow_rules_block_a_move() {
        let temp = tempfile::tempdir().unwrap();
        let dirs = claude_dirs(temp.path());
        let tools = vec!["delete_repo".to_owned()];
        for rule in ["mcp__brisk", "mcp__brisk*", "mcp__brisk__*"] {
            write(
                &temp.path().join("settings.json"),
                &json!({"permissions": {"allow": [rule]}}).to_string(),
            );
            let rules = load(&dirs, Kind::ClaudeUser, "{}", "github", "github").unwrap();
            assert!(
                rules.stays("github", "brisk", "github", &tools).is_some(),
                "{rule}"
            );
        }
        for rule in ["mcp__brisk-project", "mcp__brisk-project__*"] {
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
                    .stays("github", "brisk-project", "github", &tools)
                    .is_some(),
                "{rule}"
            );
        }
    }

    #[test]
    fn odd_server_names() {
        let temp = tempfile::tempdir().unwrap();
        let dirs = claude_dirs(temp.path());
        write(
            &temp.path().join("settings.json"),
            &json!({"permissions": {"deny": ["mcp__my_server_v2__run"]}}).to_string(),
        );
        write(
            &temp.path().join("agents/deploy.md"),
            "run mcp__my_server_v2__run please",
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
                .stays("my server.v2", "brisk", "my-server.v2", &tools)
                .is_some()
        );
        let mentioned = rules.mentions("my server.v2").unwrap_or_default();
        assert!(mentioned.contains("agents/deploy.md"), "{mentioned}");
    }

    #[test]
    fn managed_settings_block_claude() {
        let temp = tempfile::tempdir().unwrap();
        let managed = temp.path().join("managed");
        fs::create_dir_all(managed.join("managed-settings.d")).unwrap();
        let dirs = Dirs {
            claude_managed: vec![managed.clone()],
            ..Dirs::empty()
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
            claude_managed: vec![managed],
            ..Dirs::empty()
        };
        assert!(load(&dirs, Kind::ClaudeUser, "{}", "github", "github").is_err());
    }

    #[test]
    fn managed_settings_block_codex() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("requirements.toml");
        write(&path, "model = \"x\"\n");
        let dirs = Dirs {
            codex_requirements: Some(path.clone()),
            ..Dirs::empty()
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
        let dirs = claude_dirs(temp.path());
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
            claude_config: Some(temp.path().to_path_buf()),
            max_bytes: 16,
            ..Dirs::empty()
        };
        assert!(load(&dirs, Kind::ClaudeUser, "{}", "github", "github").is_err());

        let temp = tempfile::tempdir().unwrap();
        write(&temp.path().join("settings.json"), "{}");
        write(&temp.path().join("agents/one.md"), "one");
        write(&temp.path().join("agents/two.md"), "two");
        let dirs = Dirs {
            claude_config: Some(temp.path().to_path_buf()),
            max_markdown: 1,
            ..Dirs::empty()
        };
        let error = load(&dirs, Kind::ClaudeUser, "{}", "github", "github")
            .err()
            .unwrap();
        assert!(error.contains("Markdown"), "{error}");
    }

    #[test]
    fn a_name_inside_a_longer_name_does_not_count() {
        let temp = tempfile::tempdir().unwrap();
        let dirs = claude_dirs(temp.path());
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
        assert!(rules.stays("github", "brisk", "github", &tools).is_none());
        assert!(
            rules
                .stays("github-enterprise", "brisk", "github-enterprise", &tools)
                .is_some()
        );
    }
}
