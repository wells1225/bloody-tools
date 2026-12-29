use super::sources::client_path;
use crate::{Error, Result};
use std::{
    env, fs,
    io::{self, Write},
    path::{Path, PathBuf},
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ToolId {
    Memory,
    Thinking,
    Time,
}

#[derive(Clone, Copy)]
pub(super) struct BundledTool {
    pub id: ToolId,
    pub alias: &'static str,
    pub display_name: &'static str,
    pub row_label: &'static str,
    pub runtime: &'static str,
    pub program: &'static str,
    pub server_name: &'static str,
    pub timeout_ms: u64,
}

/// Single authoritative table of MCP servers bundled with Brisk.
pub(super) const BUNDLED: &[BundledTool] = &[
    BundledTool {
        id: ToolId::Memory,
        alias: "memory",
        display_name: "Memory",
        row_label: "Memory (included with Brisk, no Node needed)",
        runtime: "Node",
        program: "brisk-memory",
        server_name: "brisk-memory",
        // brisk-memory waits up to 60 s for another writer's lock; allow margin above that.
        timeout_ms: 70_000,
    },
    BundledTool {
        id: ToolId::Thinking,
        alias: "sequential-thinking",
        display_name: "Sequential Thinking",
        row_label: "Sequential Thinking (included with Brisk, no Node needed)",
        runtime: "Node",
        program: "brisk-thinking",
        server_name: "brisk-thinking",
        timeout_ms: 15_000,
    },
    BundledTool {
        id: ToolId::Time,
        alias: "time",
        display_name: "Time",
        row_label: "Time (included with Brisk, no Python needed)",
        runtime: "Python",
        program: "brisk-time",
        server_name: "brisk-time",
        timeout_ms: 15_000,
    },
];

pub(super) fn find_tool(id: ToolId) -> &'static BundledTool {
    BUNDLED.iter().find(|t| t.id == id).unwrap()
}

pub(super) fn resolve_binary(dir: Option<&Path>, tool: &BundledTool) -> Option<PathBuf> {
    let dir = dir?;
    crate::blood::bundled_file(dir, tool.program)
}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct OfficialMatch {
    pub tool_id: ToolId,
    pub pinned_version: Option<String>,
    pub local_timezone: Option<String>,
}

impl OfficialMatch {
    pub fn tool(&self) -> &'static BundledTool {
        find_tool(self.tool_id)
    }
}

fn launcher_stem(command: &str) -> &str {
    Path::new(command)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or_default()
}

fn is_launcher(command: &str, names: &[&str]) -> bool {
    let file_name = Path::new(command)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or_default();
    let stem = launcher_stem(command);
    names.iter().any(|&name| {
        #[cfg(windows)]
        {
            file_name.eq_ignore_ascii_case(name)
                || (stem.eq_ignore_ascii_case(name)
                    && Path::new(command).extension().is_some_and(|e| {
                        e.eq_ignore_ascii_case("exe") || e.eq_ignore_ascii_case("cmd")
                    }))
        }
        #[cfg(not(windows))]
        {
            file_name == name || stem == name && Path::new(command).extension().is_none()
        }
    })
}

fn strip_npx_prefix<'a>(command: &str, args: &'a [String]) -> Option<&'a [String]> {
    if is_launcher(command, &["npx"]) {
        return Some(args);
    }
    #[cfg(windows)]
    if is_launcher(command, &["cmd"])
        && let [flag, sub, rest @ ..] = args
        && flag.eq_ignore_ascii_case("/c")
        && is_launcher(sub, &["npx"])
    {
        return Some(rest);
    }
    None
}

fn parse_npm_pkg<'a>(arg: &'a str, base: &str) -> Option<Option<&'a str>> {
    if arg == base {
        return Some(None);
    }
    let rest = arg.strip_prefix(base)?.strip_prefix('@')?;
    if rest.is_empty() || rest.chars().any(char::is_whitespace) {
        return None;
    }
    Some(Some(rest))
}

fn parse_time_tail(tail: &[String]) -> Option<Option<String>> {
    match tail {
        [] => Some(None),
        [flag, value] if flag == "--local-timezone" && !value.is_empty() => {
            Some(Some(value.clone()))
        }
        [single] => {
            let value = single.strip_prefix("--local-timezone=")?;
            (!value.is_empty()).then(|| Some(value.to_owned()))
        }
        _ => None,
    }
}

/// Match ONLY the exact official server launches listed in Section A.
/// Any other command or extra argument returns `None` and stays an ordinary server.
pub(super) fn match_official(command: &str, args: &[String]) -> Option<OfficialMatch> {
    if let Some(npx_args) = strip_npx_prefix(command, args) {
        let pkg = match npx_args {
            [pkg] => pkg.as_str(),
            [flag, pkg] if flag == "-y" => pkg.as_str(),
            _ => return None,
        };
        if let Some(ver) = parse_npm_pkg(pkg, "@modelcontextprotocol/server-memory") {
            return Some(OfficialMatch {
                tool_id: ToolId::Memory,
                pinned_version: ver.map(str::to_owned),
                local_timezone: None,
            });
        }
        if let Some(ver) = parse_npm_pkg(pkg, "@modelcontextprotocol/server-sequential-thinking") {
            return Some(OfficialMatch {
                tool_id: ToolId::Thinking,
                pinned_version: ver.map(str::to_owned),
                local_timezone: None,
            });
        }
        return None;
    }

    if is_launcher(command, &["uvx"]) {
        let (first, tail) = args.split_first()?;
        let ver = if first == "mcp-server-time" {
            None
        } else {
            let v = first.strip_prefix("mcp-server-time==")?;
            if v.is_empty() || v.chars().any(char::is_whitespace) {
                return None;
            }
            Some(v.to_owned())
        };
        let tz = parse_time_tail(tail)?;
        return Some(OfficialMatch {
            tool_id: ToolId::Time,
            pinned_version: ver,
            local_timezone: tz,
        });
    }

    if is_launcher(command, &["python", "python3", "py"]) {
        let [flag, module, tail @ ..] = args else {
            return None;
        };
        if flag != "-m" || module != "mcp_server_time" {
            return None;
        }
        let tz = parse_time_tail(tail)?;
        return Some(OfficialMatch {
            tool_id: ToolId::Time,
            pinned_version: None,
            local_timezone: tz,
        });
    }

    None
}

/// Default notes file path for `brisk-memory`, outside Brisk's own folders:
/// - Windows: `%LOCALAPPDATA%\brisk-memory\memory.jsonl`
/// - Unix: `$XDG_DATA_HOME/brisk-memory/memory.jsonl` or `~/.local/share/brisk-memory/memory.jsonl`
pub(super) fn default_memory_file() -> Option<PathBuf> {
    #[cfg(windows)]
    let base = env::var_os("LOCALAPPDATA").map(PathBuf::from);
    #[cfg(not(windows))]
    let base = env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| env::home_dir().map(|p| p.join(".local/share")));
    base.filter(|p| p.is_absolute())
        .map(|p| p.join("brisk-memory").join("memory.jsonl"))
}

fn npmrc_sets_cache(path: &Path) -> Option<&'static str> {
    match fs::read_to_string(path) {
        Ok(text) => {
            for line in text.lines() {
                let trimmed = line.trim();
                if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with(';') {
                    continue;
                }
                if let Some((key, val)) = trimmed.split_once('=')
                    && key.trim().eq_ignore_ascii_case("cache")
                    && !val.trim().is_empty()
                {
                    return Some("npm cache is configured in .npmrc");
                }
            }
            None
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => None,
        Err(_) => Some("cannot read .npmrc"),
    }
}

fn npm_cache_customized(entry_env: &[String], project_dirs: &[&Path]) -> Option<&'static str> {
    for name in entry_env {
        if name.eq_ignore_ascii_case("npm_config_cache") {
            return Some("npm_config_cache is set in the server entry");
        }
        if name.eq_ignore_ascii_case("npm_config_userconfig") {
            return Some("npm_config_userconfig is set in the server entry");
        }
    }
    let mut userconfig_override: Option<PathBuf> = None;
    for (k, v) in env::vars_os() {
        if let Some(name) = k.to_str()
            && !v.is_empty()
        {
            if name.eq_ignore_ascii_case("npm_config_cache") {
                return Some("npm_config_cache is set");
            }
            if name.eq_ignore_ascii_case("npm_config_userconfig") {
                userconfig_override = Some(PathBuf::from(v));
            }
        }
    }
    let user_npmrc = userconfig_override.or_else(|| env::home_dir().map(|h| h.join(".npmrc")));
    if let Some(path) = user_npmrc
        && let Some(why) = npmrc_sets_cache(&path)
    {
        return Some(why);
    }
    for dir in project_dirs {
        if let Some(why) = npmrc_sets_cache(&dir.join(".npmrc")) {
            return Some(why);
        }
    }
    None
}

fn default_npm_npx_dir() -> Option<PathBuf> {
    #[cfg(windows)]
    let cache = env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .map(|p| p.join("npm-cache").join("_npx"));
    #[cfg(not(windows))]
    let cache = env::home_dir()
        .filter(|p| p.is_absolute())
        .map(|p| p.join(".npm").join("_npx"));
    cache
}

#[derive(Default)]
struct NpmNotes {
    jsonl: Vec<PathBuf>,
    json: Vec<PathBuf>,
}

fn scan_npm_memory_notes(
    entry_env: &[String],
    project_dirs: &[&Path],
) -> std::result::Result<NpmNotes, String> {
    if let Some(why) = npm_cache_customized(entry_env, project_dirs) {
        return Err(format!(
            "Could not check npm cache for existing Memory notes ({why}); keeping the official server. Set MEMORY_FILE_PATH to choose your notes file."
        ));
    }
    let Some(npx_dir) = default_npm_npx_dir() else {
        return Err(
            "Could not locate the default npm cache to check for existing Memory notes; keeping the official server. Set MEMORY_FILE_PATH to choose your notes file."
                .into(),
        );
    };
    let entries = match fs::read_dir(&npx_dir) {
        Ok(it) => it,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(NpmNotes::default()),
        Err(_) => {
            return Err(format!(
                "Could not read npm cache at {} to check for existing Memory notes; keeping the official server. Set MEMORY_FILE_PATH to choose your notes file.",
                client_path(&npx_dir).display()
            ));
        }
    };
    let mut found = NpmNotes::default();
    for entry in entries {
        let entry = entry.map_err(|_| {
            format!(
                "Could not read npm cache at {} to check for existing Memory notes; keeping the official server.",
                client_path(&npx_dir).display()
            )
        })?;
        let dist = entry
            .path()
            .join("node_modules")
            .join("@modelcontextprotocol")
            .join("server-memory")
            .join("dist");
        for (name, target) in [
            ("memory.jsonl", &mut found.jsonl),
            ("memory.json", &mut found.json),
        ] {
            let file = dist.join(name);
            match fs::symlink_metadata(&file) {
                Ok(meta) if meta.is_file() => target.push(file),
                Ok(_) => {}
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
                    ) => {}
                Err(_) => {
                    return Err(format!(
                        "Could not read {} while checking for existing Memory notes; keeping the official server.",
                        client_path(&file).display()
                    ));
                }
            }
        }
    }
    found.jsonl.sort();
    found.json.sort();
    Ok(found)
}

pub(super) struct NotesPlan {
    /// Destination path when passing `--file`, or `None` when using `MEMORY_FILE_PATH`.
    pub file: Option<PathBuf>,
    /// Deferred one-time copy from npm cache `memory.jsonl` to `file` (executed only after final confirm).
    pub copy_from: Option<PathBuf>,
}

impl NotesPlan {
    pub fn display_line(&self) -> String {
        match &self.file {
            Some(path) => format!("Memory notes: {}", client_path(path).display()),
            None => "Memory notes: from MEMORY_FILE_PATH".into(),
        }
    }
}

pub(super) enum NotesDecision {
    Ready {
        plan: NotesPlan,
        notices: Vec<String>,
    },
    RefuseSwitch(String),
}

pub(super) fn plan_memory_notes(
    replacing_official: bool,
    has_memory_file_env: bool,
    entry_env: &[String],
    project_dirs: &[&Path],
    skipped_official_memory: bool,
) -> NotesDecision {
    if has_memory_file_env {
        return NotesDecision::Ready {
            plan: NotesPlan {
                file: None,
                copy_from: None,
            },
            notices: vec![],
        };
    }
    let Some(default_path) = default_memory_file() else {
        return NotesDecision::RefuseSwitch(
            "Could not determine a default folder for Memory notes; set MEMORY_FILE_PATH to choose one."
                .into(),
        );
    };
    if !replacing_official {
        let mut notices = Vec::new();
        match scan_npm_memory_notes(entry_env, project_dirs) {
            Ok(found) => {
                let mut all: Vec<String> = found
                    .jsonl
                    .iter()
                    .chain(found.json.iter())
                    .map(|p| client_path(p).display().to_string())
                    .collect();
                all.sort();
                if !all.is_empty() {
                    let dest = client_path(&default_path).display();
                    let msg = if fs::symlink_metadata(&default_path).is_ok() {
                        format!(
                            "Found older Memory notes in npm cache ({}). Brisk will keep using your existing notes in {dest}.",
                            all.join(", "),
                        )
                    } else if found.jsonl.len() == 1 && found.json.is_empty() {
                        format!(
                            "Found existing Memory notes in npm cache ({}). Brisk will use {dest}. To keep the old notes, copy that file to {dest} before you save anything.",
                            all.join(", "),
                        )
                    } else {
                        format!(
                            "Found existing Memory notes in npm cache ({}). Brisk will use {dest}.",
                            all.join(", "),
                        )
                    };
                    notices.push(msg);
                }
            }
            Err(_) if skipped_official_memory => {
                notices.push(format!(
                    "Could not check npm cache for existing Memory notes; Brisk will use {}.",
                    client_path(&default_path).display()
                ));
            }
            Err(_) => {}
        }
        return NotesDecision::Ready {
            plan: NotesPlan {
                file: Some(default_path),
                copy_from: None,
            },
            notices,
        };
    }

    let found = match scan_npm_memory_notes(entry_env, project_dirs) {
        Ok(f) => f,
        Err(msg) => return NotesDecision::RefuseSwitch(msg),
    };
    let total = found.jsonl.len() + found.json.len();
    if total == 0 {
        return NotesDecision::Ready {
            plan: NotesPlan {
                file: Some(default_path),
                copy_from: None,
            },
            notices: vec![],
        };
    }
    if found.jsonl.len() == 1 && found.json.is_empty() {
        let src = found.jsonl[0].clone();
        if let Ok(dest_meta) = fs::symlink_metadata(&default_path) {
            if dest_meta.is_file()
                && let (Ok(src_bytes), Ok(dest_bytes)) = (fs::read(&src), fs::read(&default_path))
                && src_bytes == dest_bytes
            {
                let notice = format!(
                    "Memory notes at {} already match {}; using {}.",
                    client_path(&src).display(),
                    client_path(&default_path).display(),
                    client_path(&default_path).display()
                );
                return NotesDecision::Ready {
                    plan: NotesPlan {
                        file: Some(default_path),
                        copy_from: None,
                    },
                    notices: vec![notice],
                };
            }
            return NotesDecision::RefuseSwitch(format!(
                "Found existing Memory notes in both {} and {}. Brisk will not merge them; keeping the official server. Set MEMORY_FILE_PATH to the file you want to keep.",
                client_path(&src).display(),
                client_path(&default_path).display()
            ));
        }
        let notice = format!(
            "Found Memory notes at {}; will copy to {} after confirmation (original stays untouched).",
            client_path(&src).display(),
            client_path(&default_path).display()
        );
        return NotesDecision::Ready {
            plan: NotesPlan {
                file: Some(default_path),
                copy_from: Some(src),
            },
            notices: vec![notice],
        };
    }
    let mut all: Vec<String> = found
        .jsonl
        .iter()
        .chain(found.json.iter())
        .map(|p| client_path(p).display().to_string())
        .collect();
    all.sort();
    let why = if total == 1 && !found.json.is_empty() {
        "Found legacy memory.json notes"
    } else {
        "Found multiple Memory notes files"
    };
    NotesDecision::RefuseSwitch(format!(
        "{why} ({}); keeping the official server. Set MEMORY_FILE_PATH to the file you want to use.",
        all.join(", ")
    ))
}

#[derive(Default)]
pub(super) struct NotesCommit {
    created_dir: Option<PathBuf>,
    copied_file: Option<(PathBuf, Vec<u8>)>,
}

impl NotesCommit {
    /// Create the default notes directory (private on Unix) and perform any planned copy
    /// without ever replacing an existing file. Call ONLY after final confirmation or in `--pick`.
    pub fn apply(plan: &NotesPlan) -> Result<Self> {
        let Some(dest) = &plan.file else {
            return Ok(Self::default());
        };
        let parent = dest
            .parent()
            .ok_or_else(|| Error::invalid("Invalid default Memory notes path"))?;
        let mut commit = Self::default();
        if !parent.exists() {
            let mut builder = fs::DirBuilder::new();
            builder.recursive(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                builder.mode(0o700);
            }
            builder.create(parent)?;
            commit.created_dir = Some(parent.to_path_buf());
        }
        if let Some(src) = &plan.copy_from {
            let data = fs::read(src).map_err(|e| {
                commit.rollback();
                Error::new(
                    "io",
                    format!(
                        "Could not read Memory notes at {}: {e}",
                        client_path(src).display()
                    ),
                )
            })?;
            let mut opts = fs::OpenOptions::new();
            opts.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                opts.mode(0o600);
            }
            let mut file = opts.open(dest).map_err(|e| {
                commit.rollback();
                Error::new(
                    "io",
                    format!(
                        "Could not create Memory notes at {}: {e}",
                        client_path(dest).display()
                    ),
                )
            })?;
            if let Err(e) = file.write_all(&data).and_then(|()| file.sync_all()) {
                drop(file);
                let _ = fs::remove_file(dest);
                commit.rollback();
                return Err(Error::new(
                    "io",
                    format!(
                        "Could not write Memory notes at {}: {e}",
                        client_path(dest).display()
                    ),
                ));
            }
            commit.copied_file = Some((dest.clone(), data));
        }
        Ok(commit)
    }

    /// Undo ONLY what this run created, and never remove a file whose content changed after copy.
    pub fn rollback(&mut self) {
        if let Some((file, expected)) = self.copied_file.take() {
            match fs::read(&file) {
                Ok(actual) if actual == expected => {
                    let _ = fs::remove_file(&file);
                }
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                _ => {
                    eprintln!(
                        "brisk: kept modified Memory notes at {}",
                        client_path(&file).display()
                    );
                }
            }
        }
        if let Some(dir) = self.created_dir.take() {
            // fs::remove_dir removes only an empty directory.
            let _ = fs::remove_dir(dir);
        }
    }
}

pub(super) fn switch_question(m: &OfficialMatch, has_memory_file_env: bool) -> String {
    let tool = m.tool();
    let mut q = match &m.pinned_version {
        Some(ver) => format!(
            "Use Brisk's own {} for this (replaces pinned {ver})? It gives the same answers and needs no {}.",
            tool.display_name, tool.runtime
        ),
        None => format!(
            "Use Brisk's own {} for this? It gives the same answers and needs no {}.",
            tool.display_name, tool.runtime
        ),
    };
    if m.tool_id == ToolId::Memory && has_memory_file_env {
        q.push_str(" Use a full path in MEMORY_FILE_PATH.");
    }
    q
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(items: &[&str]) -> Vec<String> {
        items.iter().map(|v| (*v).to_owned()).collect()
    }

    #[test]
    fn matches_only_exact_table_launches() {
        let m = match_official("npx", &s(&["-y", "@modelcontextprotocol/server-memory"])).unwrap();
        assert_eq!(m.tool_id as u8, ToolId::Memory as u8);
        assert_eq!(m.pinned_version, None);

        let m2 = match_official("npx", &s(&["@modelcontextprotocol/server-memory@0.6.2"])).unwrap();
        assert_eq!(m2.pinned_version.as_deref(), Some("0.6.2"));

        assert!(
            match_official(
                "npx",
                &s(&["-y", "@modelcontextprotocol/server-memory", "--extra"])
            )
            .is_none()
        );

        let th = match_official(
            "npx",
            &s(&[
                "-y",
                "@modelcontextprotocol/server-sequential-thinking@2.2.2",
            ]),
        )
        .unwrap();
        assert_eq!(th.tool_id as u8, ToolId::Thinking as u8);
        assert_eq!(th.pinned_version.as_deref(), Some("2.2.2"));

        let t1 = match_official(
            "uvx",
            &s(&["mcp-server-time==2026.12.25", "--local-timezone", "UTC"]),
        )
        .unwrap();
        assert_eq!(t1.tool_id as u8, ToolId::Time as u8);
        assert_eq!(t1.pinned_version.as_deref(), Some("2026.12.25"));
        assert_eq!(t1.local_timezone.as_deref(), Some("UTC"));

        let t2 = match_official(
            "python3",
            &s(&["-m", "mcp_server_time", "--local-timezone=America/New_York"]),
        )
        .unwrap();
        assert_eq!(t2.tool_id as u8, ToolId::Time as u8);
        assert_eq!(t2.local_timezone.as_deref(), Some("America/New_York"));

        let t3 = match_official("py", &s(&["-m", "mcp_server_time"])).unwrap();
        assert_eq!(t3.tool_id as u8, ToolId::Time as u8);
        assert_eq!(t3.local_timezone, None);

        assert!(match_official("python", &s(&["-u", "-m", "mcp_server_time"])).is_none());
        assert!(
            match_official(
                "uvx",
                &s(&["mcp-server-time", "--local-timezone", "UTC", "--other"])
            )
            .is_none()
        );
    }

    #[test]
    fn notes_commit_unreadable_src_rolls_back_dir_and_names_path() {
        let td = tempfile::tempdir().unwrap();
        let dest = td.path().join("brisk-memory").join("memory.jsonl");
        let missing_src = td.path().join("missing-source.jsonl");
        let plan = NotesPlan {
            file: Some(dest.clone()),
            copy_from: Some(missing_src.clone()),
        };
        let err = NotesCommit::apply(&plan).err().unwrap();
        assert!(
            err.message.contains("missing-source.jsonl"),
            "error should name source path: {}",
            err.message
        );
        assert!(
            !dest.parent().unwrap().exists(),
            "created dir should be rolled back on read failure"
        );
    }

    #[test]
    fn notes_commit_rollback_keeps_modified_file() {
        let td = tempfile::tempdir().unwrap();
        let src = td.path().join("src.jsonl");
        let dest = td.path().join("brisk-memory").join("memory.jsonl");
        fs::write(&src, b"note1\n").unwrap();
        let plan = NotesPlan {
            file: Some(dest.clone()),
            copy_from: Some(src),
        };
        let mut commit = NotesCommit::apply(&plan).unwrap();
        fs::write(&dest, b"note1\nnote2\n").unwrap();
        commit.rollback();
        assert_eq!(fs::read_to_string(&dest).unwrap(), "note1\nnote2\n");
    }
}
