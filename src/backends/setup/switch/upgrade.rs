use super::{
    super::{bundled, sources},
    Kind, Place, entries,
    guard::Rules,
    journal::{self, FileChange, Slot},
    output, places,
};
use crate::{
    Error, Result,
    backends::hidden::Hidden,
    workspace::{is_link, limited, regular, text},
};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    env, fs,
    io::{self, BufRead, BufReader, Read, Write},
    path::{Path, PathBuf},
};

const LIMIT: usize = 8 * 1024 * 1024;

struct Upgrade {
    config: PathBuf,
    old_config: PathBuf,
    old_install: PathBuf,
    memory: PathBuf,
    old_memory: PathBuf,
    exe: PathBuf,
}

impl Upgrade {
    fn new() -> Result<Self> {
        let config = output::default_dir()?;
        let old_config = config.with_file_name(if cfg!(windows) { "Brisk" } else { "brisk" });
        #[cfg(windows)]
        let old_install = old_config.join("0.7.0");
        #[cfg(not(windows))]
        let old_install = env::home_dir()
            .ok_or_else(|| Error::invalid("No home directory"))?
            .join(".local/share/brisk/0.7.0");
        let memory =
            bundled::default_memory_file().ok_or_else(|| Error::invalid("No data directory"))?;
        let old_memory = memory
            .parent()
            .unwrap()
            .with_file_name("brisk-memory")
            .join("memory.jsonl");
        Ok(Self {
            config,
            old_config,
            old_install,
            memory,
            old_memory,
            exe: env::current_exe()?,
        })
    }

    fn mcp_arguments(&self, file: &Path, args: &mut [String]) -> Result<bool> {
        if !args.iter().any(|arg| arg == "mcp") {
            return Ok(false);
        }
        let ambiguous = || blocked(file, "Check the Brisk MCP command and its options");
        let mut mcp = false;
        let mut paths = BTreeMap::new();
        let mut iter = args.iter().enumerate();
        while let Some((i, arg)) = iter.next() {
            match arg.as_str() {
                "mcp" if !mcp => {
                    mcp = true;
                    continue;
                }
                "--json"
                | "--full"
                | "--trust-workspace-programs"
                | "--allow-write"
                | "--allow-git"
                | "--allow-system"
                | "--allow-browser" => continue,
                "--help" | "-h" => return Ok(false),
                _ if !mcp && !arg.starts_with('-') => return Ok(false),
                _ => {}
            }
            let (flag, index, start) = match arg.split_once('=') {
                Some((flag, _)) => (flag, i, flag.len() + 1),
                None => (arg.as_str(), iter.next().ok_or_else(ambiguous)?.0, 0),
            };
            if !matches!(
                flag,
                "--root" | "--catalog" | "--browser" | "--blood" | "--firecrawl"
            ) || args[index].len() == start
                || paths.insert(flag, (index, start)).is_some()
            {
                return Err(ambiguous());
            }
        }
        if !mcp {
            return Ok(false);
        }
        let catalog = paths.remove("--catalog");
        let blood = paths.remove("--blood");
        if let Some((i, start)) = catalog {
            let path = Path::new(&args[i][start..]);
            if path
                .parent()
                .is_some_and(|p| same_path(p, &self.old_config))
            {
                let dest = self.config.join(path.file_name().ok_or_else(ambiguous)?);
                if !fs::symlink_metadata(path).is_ok_and(|meta| meta.is_file() && !is_link(&meta)) {
                    return Err(blocked(
                        file,
                        "Check that --catalog names a regular local file",
                    ));
                }
                args[i].replace_range(start.., output::path_arg(&dest)?);
            }
        }
        if let Some((i, start)) = blood
            && same_path(
                Path::new(&args[i][start..]),
                &self.old_install.join("blood"),
            )
        {
            args[i].replace_range(
                start..,
                output::path_arg(&self.exe.with_file_name("blood"))?,
            );
        }
        Ok(true)
    }

    fn catalog(&self, file: &Path, bytes: Vec<u8>) -> Result<Vec<u8>> {
        let mut doc: Value = serde_json::from_slice(&bytes)
            .map_err(|_| Error::invalid(format!("Cannot read {}", file.display())))?;
        let Some(servers) = doc.get_mut("servers").and_then(Value::as_object_mut) else {
            return Ok(bytes);
        };
        let mut changed = false;
        for server in servers.values_mut() {
            let Some(command) = server["command"].as_str().map(Path::new) else {
                continue;
            };
            for tool in bundled::BUNDLED {
                let old_name = tool.program.replacen("bloody-tools-", "brisk-", 1);
                let suffix = env::consts::EXE_SUFFIX;
                if !same_path(
                    command,
                    &self
                        .old_install
                        .join("blood")
                        .join(format!("{old_name}{suffix}")),
                ) {
                    continue;
                }
                if server["server_name"].as_str() != Some(old_name.as_str()) {
                    return Err(blocked(
                        file,
                        "Check the server_name of the bundled program",
                    ));
                }
                let dest = self
                    .exe
                    .with_file_name("blood")
                    .join(format!("{}{suffix}", tool.program));
                if !dest.is_file() {
                    return Err(Error::invalid(
                        "This upgrade needs the full Bloody Tools archive",
                    ));
                }
                server["command"] = json!(output::path_arg(&dest)?);
                server["server_name"] = json!(tool.server_name);
                if tool.id == bundled::ToolId::Memory
                    && let Some(args) = server.get_mut("args").and_then(Value::as_array_mut)
                {
                    for i in 1..args.len() {
                        if args[i - 1] == "--file"
                            && args[i]
                                .as_str()
                                .is_some_and(|p| same_path(Path::new(p), &self.old_memory))
                        {
                            args[i] = json!(output::path_arg(&self.memory)?);
                        }
                    }
                }
                changed = true;
                break;
            }
        }
        if changed {
            serde_json::to_vec_pretty(&doc)
                .map_err(|_| blocked(file, "Cannot encode the updated settings"))
        } else {
            Ok(bytes)
        }
    }

    fn stage_tree(
        &self,
        old: &Path,
        new: &Path,
        depth: u8,
        pending: &mut Vec<Pending>,
    ) -> Result<bool> {
        if !directory(old)? {
            return Ok(false);
        }
        if depth > 12 {
            return Err(Error::limit("Earlier data has too many nested directories"));
        }
        directory(new)?;
        let mut found = false;
        for entry in fs::read_dir(old)? {
            let entry = entry?;
            let file = entry.path();
            let name = entry.file_name();
            let label = name.to_string_lossy();
            let dest = new.join(&name);
            let meta = fs::symlink_metadata(&file)?;
            if depth == 0
                && (label == "managed"
                    || label.starts_with("switch-")
                    || label.starts_with(".install.")
                    || label == ".upgrade-0.7.0"
                    || label == "brisk"
                    || label == "brisk.exe"
                    || meta.is_dir() && program_version(&label))
            {
                continue;
            }
            if is_link(&meta) || !(meta.is_file() || meta.is_dir()) {
                return Err(blocked(
                    &file,
                    "Expected a regular file or directory without links",
                ));
            }
            if meta.is_dir() {
                found |= self.stage_tree(&file, &dest, depth + 1, pending)?;
            } else {
                found = true;
                let source = regular(&file)?;
                if old == self.old_config
                    && (label.starts_with("catalog-") || label.starts_with("manifest-"))
                    && label.ends_with(".json")
                {
                    let bytes = self.catalog(&file, limited(source, LIMIT)?)?;
                    stage(dest, bytes.as_slice(), pending)?;
                } else {
                    stage(dest, source, pending)?;
                }
            }
        }
        Ok(found)
    }

    fn data_dirs(&self) -> Vec<(PathBuf, PathBuf)> {
        let mut dirs = vec![(self.old_config.clone(), self.config.clone())];
        #[cfg(not(windows))]
        {
            let data = self.memory.parent().unwrap().with_file_name("brisk");
            if data != self.old_config {
                let dest = data.with_file_name("bloody-tools");
                dirs.push((data, dest));
            }
        }
        dirs.push((
            self.old_memory.parent().unwrap().to_owned(),
            self.memory.parent().unwrap().to_owned(),
        ));
        dirs
    }
}

fn program_version(label: &str) -> bool {
    let core = label.split(['-', '+']).next().unwrap();
    core.split('.').count() == 3 && core.split('.').all(|n| n.parse::<u32>().is_ok())
}

fn same_path(a: &Path, b: &Path) -> bool {
    a == b || a.to_str().is_some_and(|s| sources::matches_root(s, b))
}

fn blocked(file: &Path, reason: &str) -> Error {
    Error::new(
        "conflict",
        format!("Cannot upgrade {}. {reason}.", file.display()),
    )
}

fn check_codex_tools(file: &Path, doc: &toml_edit::DocumentMut) -> Result<()> {
    let renamed = |tool: &str| tool.starts_with("brisk_") || tool.starts_with("bloody_tools_");
    for key in ["enabled_tools", "disabled_tools", "tools"] {
        let Some(item) = doc.get(key) else { continue };
        let affected = if key == "tools" {
            item.as_table_like()
                .is_none_or(|table| table.iter().any(|(name, _)| renamed(name)))
        } else {
            item.as_array()
                .is_none_or(|array| array.iter().any(|name| name.as_str().is_none_or(renamed)))
        };
        if affected {
            return Err(blocked(
                file,
                &format!(
                    "Review {key} in the Brisk MCP entry. Migrate the entry by hand and keep the same restrictions when renaming brisk_* to bloody_tools_*"
                ),
            ));
        }
    }
    Ok(())
}

fn directory(path: &Path) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_dir() && !is_link(&meta) => Ok(true),
        Ok(_) => Err(blocked(path, "Expected a directory without links")),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e.into()),
    }
}

struct Pending {
    temp: tempfile::TempPath,
    dest: PathBuf,
}

fn identical(source: impl Read, existing: fs::File) -> io::Result<bool> {
    let mut left = BufReader::new(source);
    let mut right = BufReader::new(existing);
    loop {
        let a = left.fill_buf()?;
        let b = right.fill_buf()?;
        let n = a.len().min(b.len());
        if n == 0 {
            return Ok(a.is_empty() && b.is_empty());
        }
        if a[..n] != b[..n] {
            return Ok(false);
        }
        left.consume(n);
        right.consume(n);
    }
}

fn stage(dest: PathBuf, mut source: impl Read, pending: &mut Vec<Pending>) -> Result<()> {
    let parent = dest.parent().unwrap();
    match fs::symlink_metadata(&dest) {
        Ok(meta) => {
            if is_link(&meta) || !meta.is_file() || !identical(source, regular(&dest)?)? {
                return Err(blocked(
                    &dest,
                    "The destination is a link or differs from the earlier file",
                ));
            }
            return Ok(());
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e.into()),
    }
    output::private_folder(parent)?;
    let mut temp = tempfile::Builder::new().make_in(parent, journal::create_private)?;
    io::copy(&mut source, &mut temp)?;
    temp.as_file().sync_all()?;
    pending.push(Pending {
        temp: temp.into_temp_path(),
        dest,
    });
    Ok(())
}

impl Upgrade {
    fn slot(
        &self,
        file: &Path,
        text: &str,
        kind: Kind,
        root: &Path,
        disabled: &[String],
    ) -> Result<Option<Slot>> {
        let listed = entries(&kind, text).map_err(|_| blocked(file, "Check the MCP settings"))?;
        let mut found = None;
        for (name, raw) in &listed {
            let Some(mut shape) = places::shape(&kind, raw.expose()) else {
                continue;
            };
            let Some(bin) = Path::new(&shape.command).file_name() else {
                continue;
            };
            if !bin.eq_ignore_ascii_case("brisk") && !bin.eq_ignore_ascii_case("brisk.exe") {
                continue;
            }
            if shape.malformed {
                return Err(blocked(file, "Check the Brisk MCP entry"));
            }
            if !self.mcp_arguments(file, &mut shape.args)? {
                continue;
            }
            if shape.remote() || found.is_some() {
                return Err(blocked(file, "Expected one local Brisk MCP entry"));
            }
            found = Some((name, raw, shape.args));
        }
        let Some((name, raw, args)) = found else {
            return Ok(None);
        };
        if disabled.contains(name) || disabled.iter().any(|n| n == kind.entry_name()) {
            return Err(blocked(
                file,
                "Review disabledMcpServers before renaming the MCP entry",
            ));
        }
        if listed.iter().any(|(n, _)| n == kind.entry_name()) {
            return Err(blocked(file, "A Bloody Tools MCP entry already exists"));
        }
        let place = Place {
            kind: kind.clone(),
            file: file.to_owned(),
            text: Hidden::new(text.to_owned()),
            servers: vec![],
            bloody_tools: None,
            blocked: None,
        };
        let rules = Rules::load(&place, root)
            .map_err(|_| blocked(file, "Check the client rules before renaming the MCP entry"))?;
        if let Some(reason) = rules
            .mentions(name)
            .or_else(|| rules.mentions(kind.entry_name()))
        {
            return Err(blocked(
                file,
                &format!("Review the MCP entry before renaming it because {reason}"),
            ));
        }
        let program = output::path_arg(&self.exe)?;
        let after = if kind == Kind::Codex {
            let mut doc: toml_edit::DocumentMut = raw
                .expose()
                .parse()
                .map_err(|_| blocked(file, "Check the Codex MCP entry"))?;
            check_codex_tools(file, &doc)?;
            doc["command"] = toml_edit::value(program);
            doc["args"] = toml_edit::value(toml_edit::Array::from_iter(args));
            doc.to_string()
        } else {
            let mut doc: Value = serde_json::from_str(raw.expose())
                .map_err(|_| blocked(file, "Check the Claude Code MCP entry"))?;
            doc["command"] = json!(program);
            doc["args"] = json!(args);
            doc.to_string()
        };
        Ok(Some(Slot {
            kind,
            removed: vec![(name.clone(), Hidden::new(raw.expose().to_owned()))],
            bloody_tools_before: None,
            bloody_tools_after: Hidden::new(after),
        }))
    }

    fn client(
        &self,
        file: PathBuf,
        text: &str,
        kind: Kind,
        root: &Path,
    ) -> Result<Option<FileChange>> {
        if !text.to_ascii_lowercase().contains("brisk") {
            return Ok(None);
        }
        let mut slots = vec![];
        let mut disabled = vec![];
        if kind == Kind::ClaudeUser {
            let doc: Value = serde_json::from_str(text.trim_start_matches('\u{feff}'))
                .map_err(|_| blocked(&file, "Check the Claude Code settings"))?;
            if let Some(projects) = doc["projects"].as_object() {
                for project in projects.values() {
                    if let Some(names) = project["disabledMcpServers"].as_array() {
                        disabled.extend(names.iter().filter_map(|v| v.as_str().map(str::to_owned)));
                    }
                }
                for (key, project) in projects {
                    let Some(map) = project["mcpServers"].as_object() else {
                        continue;
                    };
                    if !map.values().any(|entry| {
                        entry["command"]
                            .as_str()
                            .is_some_and(|c| c.to_ascii_lowercase().contains("brisk"))
                    }) {
                        continue;
                    }
                    let path = Path::new(key);
                    if !path.is_absolute() || places::network_or_device(path) {
                        return Err(blocked(&file, "Use an absolute local project path"));
                    }
                    slots.extend(self.slot(
                        &file,
                        text,
                        Kind::ClaudeProject(key.clone()),
                        path,
                        &disabled,
                    )?);
                }
            }
        }
        slots.extend(self.slot(&file, text, kind, root, &disabled)?);
        if slots.is_empty() {
            return Ok(None);
        }
        if !file.is_absolute() || is_link(&fs::symlink_metadata(&file)?) {
            return Err(blocked(
                &file,
                "Use an absolute settings path without links",
            ));
        }
        crate::change::replaceable(&file)?;
        Ok(Some(FileChange { file, slots }))
    }
}

pub(super) fn run(root: &Path, w: &mut impl Write) -> Result<u8> {
    let upgrade = Upgrade::new()?;
    directory(&upgrade.config)?;
    let dirs = upgrade.data_dirs();
    let mut changes = vec![];
    let mut unreadable = vec![];
    for (file, kind) in [
        (sources::claude_path(), Kind::ClaudeUser),
        (sources::codex_path(), Kind::Codex),
    ] {
        let Some(file) = file else { continue };
        let bytes = match sources::read(&file) {
            Err("file not found") => continue,
            result => result.ok(),
        };
        let Some(settings) = bytes.as_deref().and_then(|bytes| text(bytes).ok()) else {
            unreadable.push(file.display().to_string());
            continue;
        };
        changes.extend(upgrade.client(file, settings, kind, root)?);
    }
    if !unreadable.is_empty() {
        let absent = |path: &Path| {
            fs::symlink_metadata(path).is_err_and(|e| e.kind() == io::ErrorKind::NotFound)
        };
        if changes.is_empty()
            && dirs.iter().all(|(old, _)| absent(old))
            && absent(upgrade.old_install.parent().unwrap())
        {
            return Ok(0);
        }
        return Err(Error::new(
            "conflict",
            format!(
                "Cannot check {} for earlier MCP settings. Use a regular UTF-8 file up to 8 MiB and retry the upgrade.",
                unreadable.join(", ")
            ),
        ));
    }
    if !changes.is_empty() && journal::unfinished(&upgrade.config)?.is_some() {
        return Err(Error::invalid(
            "An earlier switch stopped halfway. Run bloody-tools switch --undo first.",
        ));
    }
    let done = upgrade.config.join(".upgrade-0.7.0");
    if changes.is_empty()
        && fs::symlink_metadata(&done).is_ok_and(|meta| meta.is_file() && !is_link(&meta))
    {
        return Ok(0);
    }
    let mut pending = Vec::new();
    let mut has_data = false;
    for (old, new) in dirs {
        has_data |= upgrade.stage_tree(&old, &new, 0, &mut pending)?;
    }
    let count = pending.len();
    if has_data || !changes.is_empty() {
        stage(done, b"0.8.0\n".as_slice(), &mut pending)?;
    }
    for copy in pending {
        copy.temp
            .persist_noclobber(copy.dest)
            .map_err(|e| e.error)?;
    }
    if count > 0 {
        writeln!(
            w,
            "Copied {count} files to Bloody Tools. The originals remain in place."
        )?;
        if changes.is_empty() {
            let connection = super::super::Connection {
                root: None,
                blood: None,
                browser: &crate::blood::Browser::Off,
            };
            output::entries(&connection, None, &Default::default(), &Default::default())?
                .print(w)?;
            writeln!(
                w,
                "To use a copied catalog, review it first. Add --catalog PATH to the MCP command only if you trust its programs."
            )?;
        }
    }
    if !changes.is_empty() {
        let applied = journal::apply(&upgrade.config, changes)?;
        writeln!(
            w,
            "Updated MCP connections to Bloody Tools. Restart your clients. Private backup: {}",
            applied.folder.display()
        )?;
        writeln!(
            w,
            "To restore the previous connections, run {} switch --undo",
            output::shell_command()?
        )?;
        writeln!(
            w,
            "Review any client rules that refer to the previous server or tool names."
        )?;
        if let Some(warning) = applied.warning {
            writeln!(w, "{warning}")?;
        }
    }
    Ok(0)
}
