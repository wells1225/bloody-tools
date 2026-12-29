use super::{
    super::{Manifest, index},
    sources::{self, Inventory, Scope, client_path},
};
use crate::{Error, Result};
use serde::Serialize;
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    env, fs,
    io::Write,
    path::{Path, PathBuf},
};

#[derive(Serialize)]
pub(super) struct Written {
    manifest: PathBuf,
    catalog: PathBuf,
    indexed: usize,
    pass_env: BTreeSet<String>,
    #[serde(flatten)]
    pub entries: Entries,
    steps: Vec<String>,
    #[serde(skip)]
    file_entry: bool,
}

#[derive(Serialize)]
pub(super) struct Entries {
    claude: Value,
    codex: String,
    claude_command: String,
    codex_command: String,
    claude_remove: Option<String>,
    codex_remove: Option<String>,
    warnings: Vec<String>,
}

fn default_dir() -> Result<PathBuf> {
    #[cfg(windows)]
    let dir = env::var_os("LOCALAPPDATA").map(|p| PathBuf::from(p).join("Brisk"));
    #[cfg(not(windows))]
    let dir = env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| env::home_dir().map(|p| p.join(".config")))
        .map(|p| p.join("brisk"));
    dir.filter(|p| p.is_absolute())
        .ok_or_else(|| Error::invalid("Choose an output directory with --out"))
}

fn outside(path: &Path, root: &Path) -> Result<PathBuf> {
    let canonical = path.canonicalize()?;
    if canonical.starts_with(root)
        || canonical
            .ancestors()
            .any(|a| same_file::is_same_file(a, root).unwrap_or(false))
    {
        return Err(Error::denied(
            "Choose an output directory outside the workspace root. Use --root PROJECT to select your project or --out DIR to move the output.",
        ));
    }
    Ok(canonical)
}

pub(super) fn destination(out: Option<PathBuf>, root: &Path) -> Result<PathBuf> {
    let path = match out {
        Some(path) => std::path::absolute(path)?,
        None => default_dir()?,
    };
    let parent = path
        .ancestors()
        .find(|p| p.exists())
        .ok_or_else(|| Error::invalid("No accessible output directory"))?;
    outside(parent, root)?;
    if path
        .strip_prefix(parent)
        .unwrap()
        .components()
        .any(|c| !matches!(c, std::path::Component::Normal(_)))
    {
        return Err(Error::invalid(
            "Use a direct output path without parent components",
        ));
    }
    Ok(path)
}

fn next_pair(dir: &Path) -> Result<(PathBuf, PathBuf)> {
    let mut last = 0u64;
    for entry in fs::read_dir(dir)? {
        let name = entry?.file_name().to_string_lossy().to_ascii_lowercase();
        if let Some(number) = name
            .strip_prefix("manifest-")
            .or_else(|| name.strip_prefix("catalog-"))
            .and_then(|s| s.strip_suffix(".json"))
            .and_then(|s| s.parse::<u64>().ok())
        {
            last = last.max(number);
        }
    }
    let n = last
        .checked_add(1)
        .ok_or_else(|| Error::limit("No unused setup number"))?;
    Ok((
        dir.join(format!("manifest-{n}.json")),
        dir.join(format!("catalog-{n}.json")),
    ))
}

impl Written {
    pub fn print(&self, w: &mut impl Write) -> Result<()> {
        self.entries.print_commands(w)?;
        if !self.pass_env.is_empty() {
            writeln!(
                w,
                "\nSet {} where Brisk runs. If needed, merge these settings into your client entry.\nClaude Code\n{:#}\nCodex\n{}",
                self.pass_env.iter().cloned().collect::<Vec<_>>().join(", "),
                self.entries.claude,
                self.entries.codex
            )?;
        } else if self.file_entry {
            writeln!(
                w,
                "\nFor a client with a JSON file, merge this entry.\n{:#}",
                self.entries.claude
            )?;
        }
        writeln!(w, "\n{}\n\n{}", self.steps[1], self.steps[2])?;
        writeln!(
            w,
            "\nFor settings and file paths, use --pick NAME=TOOL --json."
        )?;
        Ok(())
    }
}

fn quote(word: &str) -> String {
    if word
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
    {
        return word.to_owned();
    }
    if !cfg!(windows) {
        return format!("'{}'", word.replace('\'', "'\\''"));
    }
    let mut quoted = String::from("'");
    for c in word.chars() {
        // PowerShell treats smart single quotes as string delimiters too.
        if matches!(c, '\'' | '\u{2018}'..='\u{201b}') {
            quoted.push('\'');
        }
        quoted.push(c);
    }
    quoted.push('\'');
    quoted
}

fn path_arg(path: &Path) -> Result<&str> {
    client_path(path)
        .to_str()
        .filter(|s| !s.chars().any(char::is_control))
        .ok_or_else(|| Error::invalid("Use a UTF-8 path without control characters"))
}

pub(crate) fn shell_command() -> Result<String> {
    let exe = env::current_exe()?;
    if let Ok(found) = super::launch::resolve(Path::new("brisk"))
        && same_file::is_same_file(&found, &exe).unwrap_or(false)
        && !(cfg!(windows) && found.with_extension("ps1").exists())
    {
        return Ok("brisk".into());
    }
    let prefix = if cfg!(windows) { "& " } else { "" };
    Ok(format!("{prefix}{}", quote(path_arg(&exe)?)))
}

fn client_command(name: &str) -> String {
    // npm installs a .ps1 shim that Restricted PowerShell refuses to run.
    #[cfg(windows)]
    if let Ok(path) = super::launch::resolve(Path::new(name))
        && path.extension().is_some_and(|ext| ext == "cmd")
    {
        return format!("{name}.cmd");
    }
    name.to_owned()
}

fn removal(scope: Scope, name: &str, source: &str) -> String {
    let client = match scope {
        Scope::Claude(scope) => format!("{} mcp remove --scope {scope}", client_command("claude")),
        Scope::Codex => format!("{} mcp remove", client_command("codex")),
        Scope::File => {
            return format!(
                "Edit {} and remove {} from mcpServers.",
                super::clean(source),
                super::clean(name)
            );
        }
    };
    if name.is_empty()
        || name.chars().any(char::is_control)
        || (client.contains(".cmd ") && name.contains(['&', '|', '<', '>', '%', '^', '"']))
    {
        return format!(
            "Remove the entry named {:?} in {} settings.",
            super::clean(name),
            super::clean(source)
        );
    }
    let separator = if name.starts_with('-') { "-- " } else { "" };
    format!("{client} {separator}{}", quote(name))
}

fn previous_count(old: &Path, new: &Path) -> Option<usize> {
    // Only read a sibling of the catalog we just created.
    if old.parent() != new.parent() {
        return None;
    }
    old.file_name()?
        .to_str()?
        .strip_prefix("catalog-")?
        .strip_suffix(".json")?
        .parse::<u64>()
        .ok()?;
    let data = sources::read(old).ok()?;
    let catalog: Value = serde_json::from_slice(&data).ok()?;
    Some(catalog["servers"].as_object()?.len())
}

impl Entries {
    fn print_commands(&self, w: &mut impl Write) -> Result<()> {
        let shell = if cfg!(windows) { "PowerShell" } else { "sh" };
        writeln!(
            w,
            "\n1. Connect Brisk. Paste the commands for your client in {shell}."
        )?;
        for warning in &self.warnings {
            writeln!(w, "{warning}")?;
        }
        for (label, remove, add) in [
            ("Claude Code", &self.claude_remove, &self.claude_command),
            ("Codex", &self.codex_remove, &self.codex_command),
        ] {
            writeln!(w, "\n{label}")?;
            if let Some(command) = remove {
                writeln!(w, "{command}")?;
            }
            writeln!(w, "{add}")?;
        }
        Ok(())
    }

    pub fn print(&self, w: &mut impl Write) -> Result<()> {
        self.print_commands(w)?;
        writeln!(
            w,
            "\n2. Restart your client and ask your agent to list the files in this project with Brisk.\nFor other MCP clients, run setup with --json and use standalone.claude."
        )?;
        Ok(())
    }
}

pub(super) fn entries(
    connection: &super::Connection<'_>,
    catalog: Option<&Path>,
    pass_env: &BTreeSet<String>,
    inventory: &Inventory,
) -> Result<Entries> {
    let exe = env::current_exe()?.canonicalize()?;
    let command = path_arg(&exe)?;
    let mut args = Vec::new();
    for (flag, path) in [
        ("--root", connection.root),
        ("--catalog", catalog),
        ("--blood", connection.blood),
    ] {
        if let Some(path) = path {
            args.extend([flag, path_arg(path)?]);
        }
    }
    match &connection.browser {
        crate::blood::Browser::Off => (),
        crate::blood::Browser::Bundled => args.push("--allow-browser"),
        crate::blood::Browser::File(path) => args.extend(["--browser", path_arg(path)?]),
    }
    args.push("mcp");
    let launch = std::iter::once(command)
        .chain(args.iter().copied())
        .map(quote)
        .collect::<Vec<_>>()
        .join(" ");
    let mut claude = json!({"mcpServers":{"brisk":{"command":command,"args":args}}});
    let mut codex = format!(
        "[mcp_servers.brisk]\ncommand = {}\nargs = {}\nenv_vars = {}",
        json!(command),
        json!(args),
        json!(pass_env)
    );
    if !pass_env.is_empty() {
        for name in pass_env {
            claude["mcpServers"]["brisk"]["env"][name] = json!("<copy from the original entry>");
        }
        codex.push_str("\n# env_vars reads variables from the environment where Codex runs.\n# Copy values from original env tables into [mcp_servers.brisk.env].\n# Remove those names from env_vars.");
    }
    let mut claude_scope = "user";
    let mut claude_remove = None;
    let mut codex_remove = None;
    let mut warnings = Vec::new();
    if !inventory.connections.is_empty() {
        warnings
            .push("Save a private copy of the existing Brisk entry before replacing it.".into());
    }
    for &(scope, ref previous) in &inventory.connections {
        let remove = removal(scope, "brisk", "");
        let client = match scope {
            Scope::Claude(scope) => {
                claude_scope = scope;
                claude_remove = Some(remove);
                "Claude Code"
            }
            Scope::Codex => {
                codex_remove = Some(remove);
                "Codex"
            }
            Scope::File => continue,
        };
        if let Some(old) = previous {
            let count = catalog
                .and_then(|path| previous_count(old, path))
                .map(|n| match n {
                    1 => " (1 server)".to_owned(),
                    _ => format!(" ({n} servers)"),
                })
                .unwrap_or_default();
            let replacement = if catalog.is_some() {
                "replaces the current catalog"
            } else {
                "disconnects the current catalog"
            };
            warnings.push(format!("In {client}, this {replacement}{count}."));
        }
    }
    Ok(Entries {
        claude_remove,
        codex_remove,
        warnings,
        claude,
        codex,
        claude_command: format!(
            "{} mcp add --scope {claude_scope} brisk -- {launch}",
            client_command("claude")
        ),
        codex_command: format!("{} mcp add brisk -- {launch}", client_command("codex")),
    })
}

pub(super) fn write(
    dir: &Path,
    root: &Path,
    manifest: &Manifest,
    inventory: &Inventory,
    connection: &super::Connection<'_>,
) -> Result<Written> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(dir)?;
    let dir = outside(dir, root)?;
    let (source, dest) = next_pair(&dir)?;
    let catalog = client_path(&dest);
    let pass_env = manifest
        .servers
        .values()
        .flat_map(|s| s.pass_env.iter().cloned())
        .collect();
    let entries = entries(connection, Some(catalog), &pass_env, inventory)?;
    let origins = inventory
        .servers
        .iter()
        .filter(|s| manifest.servers.contains_key(&s.alias))
        .flat_map(|s| &s.origins);
    let file_entry = origins.clone().any(|o| o.scope == Scope::File);
    let originals = origins
        .map(|o| removal(o.scope, &o.name, &o.source))
        .collect::<Vec<_>>()
        .join("\n");
    let (alias, server) = manifest.servers.first_key_value().unwrap();
    let tool = &server.allow[0];
    let steps = vec![
        "1. Connect Brisk with the entry above for your client.".into(),
        format!(
            "2. Restart your client and ask your agent to try a tool.\n   \"Use {alias}__{tool} through Brisk. Ask me for any inputs you need.\""
        ),
        format!(
            "3. Only after that works, remove the originals in that client to free memory.\nSave a private copy first, including any environment values, headers or tokens.\n{originals}"
        ),
        "Set max_live to 1 in the manifest and re-index to use the least memory.".into(),
    ];
    let mut temp = tempfile::NamedTempFile::new_in(&dir)?;
    let bytes = serde_json::to_vec_pretty(manifest)
        .map_err(|_| Error::invalid("Cannot encode manifest"))?;
    temp.write_all(&bytes)?;
    temp.as_file().sync_all()?;
    let file = temp
        .persist_noclobber(&source)
        .map_err(|e| Error::from(e.error))?;
    let indexed = match index(&source, &dest, root) {
        Ok(count) => count,
        Err(e) => {
            drop(file);
            fs::remove_file(&source)?;
            return Err(e);
        }
    };
    Ok(Written {
        manifest: client_path(&source).to_path_buf(),
        catalog: catalog.to_path_buf(),
        indexed,
        pass_env,
        entries,
        steps,
        file_entry,
    })
}
