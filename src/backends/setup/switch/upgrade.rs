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
    workspace::{is_link, limited, regular},
};
use serde_json::{Value, json};
use std::{
    env, fs,
    io::{self, Write},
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

    fn arguments(&self, args: &mut [String]) -> Result<()> {
        for i in 1..args.len() {
            let path = Path::new(&args[i]);
            if args[i - 1] == "--catalog" && path.parent() == Some(&self.old_config) {
                let name = path.file_name().ok_or_else(conflict)?;
                let dest = self.config.join(name);
                if !path.is_file() || is_link(&fs::symlink_metadata(path)?) {
                    return Err(conflict());
                }
                args[i] = output::path_arg(&dest)?.to_owned();
            } else if args[i - 1] == "--blood" && path == self.old_install.join("blood") {
                args[i] = output::path_arg(&self.exe.with_file_name("blood"))?.to_owned();
            }
        }
        Ok(())
    }

    fn catalog(&self, bytes: Vec<u8>) -> Result<Vec<u8>> {
        let mut doc: Value = serde_json::from_slice(&bytes)
            .map_err(|_| Error::invalid("Cannot read an earlier catalog or manifest"))?;
        let Some(servers) = doc.get_mut("servers").and_then(Value::as_object_mut) else {
            return Ok(bytes);
        };
        let mut changed = false;
        for server in servers.values_mut() {
            let Some(command) = server["command"].as_str().map(Path::new) else {
                continue;
            };
            if command.parent() != Some(&self.old_install.join("blood")) {
                continue;
            }
            for name in ["memory", "time", "thinking"] {
                let suffix = env::consts::EXE_SUFFIX;
                if command.file_name()
                    != Some(std::ffi::OsStr::new(&format!("brisk-{name}{suffix}")))
                {
                    continue;
                }
                let dest = self
                    .exe
                    .with_file_name("blood")
                    .join(format!("bloody-tools-{name}{suffix}"));
                if !dest.is_file() {
                    return Err(Error::invalid(
                        "This upgrade needs the full Bloody Tools archive",
                    ));
                }
                server["command"] = json!(output::path_arg(&dest)?);
                if name == "memory"
                    && let Some(args) = server["args"].as_array_mut()
                {
                    for i in 1..args.len() {
                        if args[i - 1] == "--file"
                            && args[i].as_str().map(Path::new) == Some(&self.old_memory)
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
            serde_json::to_vec_pretty(&doc).map_err(|_| conflict())
        } else {
            Ok(bytes)
        }
    }

    fn copy_tree(&self, old: &Path, new: &Path, depth: u8) -> Result<usize> {
        if !directory(old)? {
            return Ok(0);
        }
        if depth > 12 {
            return Err(Error::limit("Earlier data has too many nested directories"));
        }
        directory(new)?;
        let mut count = 0;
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
                    || label.split('.').count() == 3
                        && label.split('.').all(|n| n.parse::<u32>().is_ok()))
            {
                continue;
            }
            if is_link(&meta) {
                return Err(conflict());
            }
            if meta.is_dir() {
                count += self.copy_tree(&file, &dest, depth + 1)?;
            } else {
                let mut bytes = limited(regular(&file)?, LIMIT)?;
                if old == self.old_config
                    && (label.starts_with("catalog-") || label.starts_with("manifest-"))
                    && label.ends_with(".json")
                {
                    bytes = self.catalog(bytes)?;
                }
                count += copy_new(&dest, &bytes)?;
            }
        }
        Ok(count)
    }

    fn copy_data(&self) -> Result<usize> {
        let mut count = self.copy_tree(&self.old_config, &self.config, 0)?;
        #[cfg(not(windows))]
        {
            let data = self.memory.parent().unwrap().with_file_name("brisk");
            if data != self.old_config {
                count += self.copy_tree(&data, &data.with_file_name("bloody-tools"), 0)?;
            }
        }
        let old = self.old_memory.parent().unwrap();
        let new = self.memory.parent().unwrap();
        count += self.copy_tree(old, new, 0)?;
        Ok(count)
    }
}

fn conflict() -> Error {
    Error::new(
        "conflict",
        "Cannot safely upgrade existing settings or data. Check for conflicting files, links or MCP entries. Your earlier files are unchanged.",
    )
}

fn directory(path: &Path) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_dir() && !is_link(&meta) => Ok(true),
        Ok(_) => Err(conflict()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e.into()),
    }
}

fn copy_new(dest: &Path, bytes: &[u8]) -> Result<usize> {
    let parent = dest.parent().unwrap();
    output::private_folder(parent)?;
    if dest.try_exists()? {
        if is_link(&fs::symlink_metadata(dest)?) || limited(regular(dest)?, LIMIT)? != bytes {
            return Err(conflict());
        }
        return Ok(0);
    }
    let mut temp = tempfile::Builder::new().make_in(parent, journal::create_private)?;
    temp.write_all(bytes)?;
    temp.as_file().sync_all()?;
    temp.persist_noclobber(dest).map_err(|e| e.error)?;
    Ok(1)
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
        let listed = entries(&kind, text).map_err(|_| conflict())?;
        let mut matches = listed.iter().filter_map(|(name, raw)| {
            let shape = places::shape(&kind, raw.expose())?;
            let bin = Path::new(&shape.command).file_name()?.to_str()?;
            (["brisk", "brisk.exe"]
                .iter()
                .any(|s| bin.eq_ignore_ascii_case(s))
                && !shape.remote()
                && shape.args.last().is_some_and(|a| a == "mcp"))
            .then_some((name, raw, shape))
        });
        let Some((name, raw, mut shape)) = matches.next() else {
            return Ok(None);
        };
        if matches.next().is_some()
            || shape.malformed
            || disabled.contains(name)
            || disabled.iter().any(|n| n == kind.entry_name())
            || listed.iter().any(|(n, _)| n == kind.entry_name())
        {
            return Err(conflict());
        }
        let place = Place {
            kind: kind.clone(),
            file: file.to_owned(),
            text: Hidden::new(text.to_owned()),
            servers: vec![],
            bloody_tools: None,
            blocked: None,
        };
        let rules = Rules::load(&place, root).map_err(|_| conflict())?;
        if rules.mentions(name).is_some() || rules.mentions(kind.entry_name()).is_some() {
            return Err(conflict());
        }
        let program = output::path_arg(&self.exe)?;
        self.arguments(&mut shape.args)?;
        let after = if kind == Kind::Codex {
            let mut doc: toml_edit::DocumentMut = raw.expose().parse().map_err(|_| conflict())?;
            doc["command"] = toml_edit::value(program);
            doc["args"] = toml_edit::value(toml_edit::Array::from_iter(shape.args));
            doc.to_string()
        } else {
            let mut doc: Value = serde_json::from_str(raw.expose()).map_err(|_| conflict())?;
            doc["command"] = json!(program);
            doc["args"] = json!(shape.args);
            doc.to_string()
        };
        Ok(Some(Slot {
            kind,
            removed: vec![(name.clone(), Hidden::new(raw.expose().to_owned()))],
            bloody_tools_before: None,
            bloody_tools_after: Hidden::new(after),
        }))
    }

    fn client(&self, file: PathBuf, kind: Kind, root: &Path) -> Result<Option<FileChange>> {
        let bytes = match sources::read(&file) {
            Err("file not found") => return Ok(None),
            Err(_) => return Err(conflict()),
            Ok(bytes) => bytes,
        };
        let text = std::str::from_utf8(&bytes).map_err(|_| conflict())?;
        if !text.to_ascii_lowercase().contains("brisk") {
            return Ok(None);
        }
        let mut slots = vec![];
        let mut disabled = vec![];
        if kind == Kind::ClaudeUser {
            let doc: Value = serde_json::from_str(text.trim_start_matches('\u{feff}'))
                .map_err(|_| conflict())?;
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
                        return Err(conflict());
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
            return Err(conflict());
        }
        crate::change::replaceable(&file)?;
        Ok(Some(FileChange { file, slots }))
    }
}

pub(super) fn run(root: &Path, w: &mut impl Write) -> Result<u8> {
    let upgrade = Upgrade::new()?;
    directory(&upgrade.config)?;
    let mut changes = vec![];
    if let Some(path) = sources::claude_path() {
        changes.extend(upgrade.client(path, Kind::ClaudeUser, root)?);
    }
    if let Some(path) = sources::codex_path() {
        changes.extend(upgrade.client(path, Kind::Codex, root)?);
    }
    if !changes.is_empty() && journal::unfinished(&upgrade.config)?.is_some() {
        return Err(Error::invalid(
            "An earlier switch stopped halfway. Run bloody-tools switch --undo first.",
        ));
    }
    let done = upgrade.config.join(".upgrade-0.7.0");
    if changes.is_empty() && done.is_file() {
        return Ok(0);
    }
    let count = upgrade.copy_data()?;
    if count > 0 {
        writeln!(
            w,
            "Copied {count} files to Bloody Tools. The originals remain in place."
        )?;
    }
    if count > 0 || !changes.is_empty() {
        copy_new(&done, b"0.8.0\n")?;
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
        if let Some(warning) = applied.warning {
            writeln!(w, "{warning}")?;
        }
    }
    Ok(0)
}
