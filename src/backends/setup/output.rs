use super::{
    super::{Manifest, index},
    sources::{Inventory, client_path},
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
}

#[derive(Serialize)]
pub(super) struct Entries {
    claude: Value,
    codex: String,
    claude_command: String,
    codex_command: String,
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
        writeln!(
            w,
            "\nNewest pair ({} tools)\n{}\n{}",
            self.indexed,
            self.manifest.display(),
            self.catalog.display()
        )?;
        if !self.pass_env.is_empty() {
            writeln!(
                w,
                "These servers need {}. Use the entries below to configure variables the client does not forward.",
                self.pass_env.iter().cloned().collect::<Vec<_>>().join(", ")
            )?;
        }
        self.entries.print_commands(w)?;
        writeln!(
            w,
            "\nOr merge one entry into your settings.\n\nClaude Code\n{:#}\n\nCodex\n{}\n",
            self.entries.claude, self.entries.codex
        )?;
        for step in &self.steps {
            writeln!(w, "{step}")?;
        }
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

impl Entries {
    fn print_commands(&self, w: &mut impl Write) -> Result<()> {
        let shell = if cfg!(windows) { "PowerShell" } else { "sh" };
        writeln!(
            w,
            "\nPaste one command in {shell}, then restart your client.\n\nClaude Code\n{}\n\nCodex\n{}",
            self.claude_command, self.codex_command
        )?;
        Ok(())
    }

    pub fn print(&self, w: &mut impl Write) -> Result<()> {
        self.print_commands(w)?;
        writeln!(
            w,
            "\nFor other MCP clients, run setup with --json and use standalone.claude."
        )?;
        Ok(())
    }
}

pub(super) fn entries(
    connection: &super::Connection<'_>,
    catalog: Option<&Path>,
    pass_env: &BTreeSet<String>,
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
    Ok(Entries {
        claude,
        codex,
        claude_command: format!(
            "{} mcp add --scope user brisk -- {launch}",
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
    let entries = entries(connection, Some(catalog), &pass_env)?;
    let originals = inventory
        .servers
        .iter()
        .filter(|s| manifest.servers.contains_key(&s.alias))
        .flat_map(|s| &s.origins)
        .map(|o| format!("{} ({})", super::clean(&o.name), super::clean(&o.source)))
        .collect::<Vec<_>>()
        .join(", ");
    let steps = vec![
        "1. Connect Brisk with the entry above for your client.".into(),
        "2. Check that a picked tool works through Brisk.".into(),
        format!("3. Keep a private copy of the original entries, then remove them: {originals}. You save memory only after removing them."),
        "Servers stay open while in use and close after their idle time. Set max_live to 1 in the manifest and re-index to use the least memory. Servers that keep a login or an open page between calls are a poor fit.".into(),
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
    })
}
