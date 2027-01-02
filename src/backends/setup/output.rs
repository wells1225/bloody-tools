use super::{
    super::{Manifest, index},
    sources::{self, Inventory, Scope, client_path},
};
use crate::{Error, Result};
use serde::Serialize;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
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
    #[serde(skip_serializing_if = "Vec::is_empty")]
    notes: Vec<String>,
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

pub(super) fn default_dir() -> Result<PathBuf> {
    #[cfg(windows)]
    let dir = env::var_os("LOCALAPPDATA").map(|p| PathBuf::from(p).join("Bloody Tools"));
    #[cfg(not(windows))]
    let dir = env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| env::home_dir().map(|p| p.join(".config")))
        .map(|p| p.join("bloody-tools"));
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

pub(super) fn next_pair(dir: &Path) -> Result<(PathBuf, PathBuf)> {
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
        for note in &self.notes {
            writeln!(w, "{note}")?;
        }
        self.entries.print_commands(w)?;
        if self.file_entry && self.pass_env.is_empty() {
            writeln!(
                w,
                "\nFor a client with a JSON file, merge this entry.\n{:#}",
                self.entries.claude
            )?;
        }
        writeln!(w, "\n{}", self.steps[1])?;
        if let Some(step3) = self.steps.get(2)
            && step3.starts_with("3. ")
        {
            writeln!(w, "\n{step3}")?;
        }
        let cmd = shell_command()?;
        writeln!(
            w,
            "\nFor settings and file paths, run {cmd} setup --pick NAME=TOOL --json."
        )?;
        Ok(())
    }
}

pub(super) fn quote(word: &str) -> String {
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

pub(super) fn path_arg(path: &Path) -> Result<&str> {
    client_path(path)
        .to_str()
        .filter(|s| !s.chars().any(char::is_control))
        .ok_or_else(|| Error::invalid("Use a UTF-8 path without control characters"))
}

pub(crate) fn shell_command() -> Result<String> {
    let exe = env::current_exe()?;
    if let Ok(found) = super::launch::resolve(Path::new("bloody-tools"))
        && same_file::is_same_file(&found, &exe).unwrap_or(false)
        && !(cfg!(windows) && found.with_extension("ps1").exists())
    {
        return Ok("bloody-tools".into());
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

fn batch_unsafe(text: &str) -> bool {
    text.chars().any(|c| {
        matches!(
            c,
            '&' | '|' | '<' | '>' | '%' | '^' | '"' | '!' | '(' | ')' | '\r' | '\n'
        )
    })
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
        || (client.contains(".cmd ") && batch_unsafe(name))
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
        let where_to = if cfg!(windows) {
            "in PowerShell"
        } else {
            "in your terminal"
        };
        writeln!(
            w,
            "\n1. Connect Bloody Tools. Paste the commands for your client {where_to}."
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
        let cmd = shell_command()?;
        writeln!(
            w,
            "\n2. Restart your client and ask your agent to list the files in this project with Bloody Tools.\nFor Cursor or Claude Desktop, run {cmd} setup --json and copy the \"bloody-tools\" object from the standalone.claude JSON block into your client's list of MCP servers."
        )?;
        Ok(())
    }
}

pub(super) fn entries(
    connection: &super::Connection<'_>,
    catalog: Option<&Path>,
    variables: &BTreeMap<String, bool>,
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
    let mut claude_env = variables.clone();
    let mut codex_env = variables.clone();
    let mut claude_scope = "user";
    let mut claude_remove = None;
    let mut codex_remove = None;
    let mut warnings = Vec::new();
    if !inventory.connections.is_empty() {
        warnings.push(
            "Save a private copy of the existing Bloody Tools entry before replacing it.".into(),
        );
    }
    for (scope, previous, old_env) in &inventory.connections {
        let scope = *scope;
        let remove = removal(scope, "bloody-tools", "");
        let client = match scope {
            Scope::Claude(scope) => {
                claude_scope = scope;
                claude_remove = Some(remove);
                merge_variables(&mut claude_env, old_env);
                "Claude Code"
            }
            Scope::Codex => {
                codex_remove = Some(remove);
                merge_variables(&mut codex_env, old_env);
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
    let mut claude = json!({"mcpServers":{"bloody-tools":{"command":command,"args":args}}});
    let mut codex = format!(
        "[mcp_servers.bloody-tools]\ncommand = {}\nargs = {}\nenv_vars = {}",
        json!(command),
        json!(args),
        json!(codex_env.keys().collect::<Vec<_>>())
    );
    if !codex_env.is_empty() {
        codex.push_str("\n# env_vars reads variables from the environment where Codex runs.\n# Copy values from original env tables into [mcp_servers.bloody-tools.env].\n# Remove those names from env_vars.");
    }
    let mut claude_flags = String::new();
    let env_names: Vec<String> = claude_env.keys().chain(codex_env.keys()).cloned().collect();
    for (name, explicit) in claude_env {
        if explicit || env::var_os(&name).is_none() {
            claude["mcpServers"]["bloody-tools"]["env"][&name] =
                json!("<copy from the original entry>");
            claude_flags.push_str(&format!(" -e '{name}=REPLACE_ME'"));
        }
    }
    let mut codex_flags = String::new();
    for (name, explicit) in codex_env {
        let assignment =
            if explicit || env::var_os(&name).is_none() || name.as_bytes()[0].is_ascii_digit() {
                format!("'{name}=REPLACE_ME'")
            } else if cfg!(windows) {
                format!("\"{name}=$env:{name}\"")
            } else {
                format!("\"{name}=${{{name}}}\"")
            };
        codex_flags.push_str(&format!(" --env {assignment}"));
    }
    if codex_flags.contains("=$") {
        warnings.push("The Codex command saves the current values of forwarded variables. Use env_vars in the settings file to keep forwarding them.".into());
    }
    if !claude_flags.is_empty() || codex_flags.contains("=REPLACE_ME") {
        warnings.push(
            "Before pasting, replace each REPLACE_ME with the value from the original entry."
                .into(),
        );
        warnings.push("Your shell may save the command in its history, so use --json for the entry if you prefer to edit the settings file.".into());
    }
    let mut data = vec![command.to_owned()];
    data.extend(args.iter().map(|s| (*s).to_owned()));
    data.extend(env_names);
    data.push(claude_scope.to_owned());
    let unsafe_batch = data.iter().any(|part| batch_unsafe(part));
    let claude_launcher = client_command("claude");
    let codex_launcher = client_command("codex");
    let claude_command = if claude_launcher.ends_with(".cmd") && unsafe_batch {
        "Paste the JSON entry from --json. claude.cmd cannot safely quote these paths in PowerShell."
            .to_owned()
    } else {
        format!(
            "{claude_launcher} mcp add --scope {claude_scope} bloody-tools{claude_flags} -- {launch}"
        )
    };
    let codex_command = if codex_launcher.ends_with(".cmd")
        && (unsafe_batch || codex_flags.contains("=$"))
    {
        "Paste the TOML entry from --json. codex.cmd cannot safely quote these paths in PowerShell."
            .to_owned()
    } else {
        format!("{codex_launcher} mcp add bloody-tools{codex_flags} -- {launch}")
    };
    Ok(Entries {
        claude_remove,
        codex_remove,
        warnings,
        claude,
        codex,
        claude_command,
        codex_command,
    })
}

fn merge_variables(names: &mut BTreeMap<String, bool>, source: &BTreeMap<String, bool>) {
    for (name, explicit) in source {
        *names.entry(name.clone()).or_default() |= explicit;
    }
}

/// Give each new directory its own protected ACL. Leave existing directories alone.
#[cfg(windows)]
pub(super) fn private_folder(dir: &Path) -> Result<()> {
    let missing: Vec<_> = dir
        .ancestors()
        .take_while(|path| !path.as_os_str().is_empty() && !path.is_dir())
        .collect();
    for path in missing.into_iter().rev() {
        match crate::change::private_dir(path) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists && path.is_dir() => {}
            Err(e) => return Err(e.into()),
        }
    }
    Ok(())
}

#[cfg(not(windows))]
pub(super) fn private_folder(dir: &Path) -> Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    Ok(builder.create(dir)?)
}

pub(super) fn write(
    dir: &Path,
    root: &Path,
    manifest: &Manifest,
    inventory: &Inventory,
    connection: &super::Connection<'_>,
    notes: Vec<String>,
) -> Result<Written> {
    private_folder(dir)?;
    let dir = outside(dir, root)?;
    let (source, dest) = next_pair(&dir)?;
    let catalog = client_path(&dest);
    let origins = inventory
        .servers
        .iter()
        .filter(|s| manifest.servers.contains_key(&s.alias))
        .flat_map(|s| &s.origins);
    let mut variables = BTreeMap::new();
    for origin in origins.clone() {
        merge_variables(&mut variables, &origin.variables);
    }
    let entries = entries(connection, Some(catalog), &variables, inventory)?;
    let pass_env = variables.into_keys().collect();
    let file_entry = origins.clone().any(|o| o.scope == Scope::File);
    let originals = origins
        .map(|o| removal(o.scope, &o.name, &o.source))
        .collect::<Vec<_>>()
        .join("\n");
    let tools = manifest
        .servers
        .iter()
        .map(|(alias, server)| format!("{alias}__{}", server.allow[0]))
        .collect::<Vec<_>>()
        .join(", ");
    let mut steps = vec![
        "1. Connect Bloody Tools with the entry above for your client.".into(),
        format!(
            "2. Restart your client and test one tool from each server.\n   \"Use {tools} through Bloody Tools. Ask me for any inputs you need.\""
        ),
    ];
    if !originals.is_empty() {
        steps.push(format!(
            "3. Remove only the servers whose tool worked in that client.\nSave a private copy first, including any environment values, headers or tokens.\n{originals}"
        ));
    }
    steps.push("Set max_live to 1 in the manifest and re-index to use the least memory.".into());
    let mut temp = tempfile::NamedTempFile::new_in(&dir)?;
    let bytes = serde_json::to_vec_pretty(manifest)
        .map_err(|_| Error::invalid("Cannot encode manifest"))?;
    temp.write_all(&bytes)?;
    temp.as_file().sync_all()?;
    let file = temp
        .persist_noclobber(&source)
        .map_err(|e| Error::from(e.error))?;
    let indexed = match index(&source, &dest, root, false) {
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
        notes,
        entries,
        steps,
        file_entry,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn batch_unsafe_catches_cmd_metacharacters() {
        for c in ['&', '|', '<', '>', '%', '^', '"', '!', '(', ')'] {
            assert!(batch_unsafe(&format!("a{c}b")), "{c}");
        }
        assert!(!batch_unsafe(r"C:\Users\me\bloody-tools.exe"));
        assert!(!batch_unsafe("America/New_York"));
        assert!(batch_unsafe("line\nbreak"));
    }
}
