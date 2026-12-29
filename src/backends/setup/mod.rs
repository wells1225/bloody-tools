mod choose;
mod launch;
mod output;
mod sources;

pub(crate) use output::shell_command;

use super::{Client, Manifest, Request, Server, valid_name};
use crate::{Error, Result, blood::Browser};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sources::{Candidate, Inventory, Outcome};
use std::{
    collections::BTreeMap,
    env,
    io::{self, IsTerminal, Write},
    path::{Path, PathBuf},
    sync::Arc,
    time::Instant,
};

const GUIDE: &str = "brisk setup [--root DIR] [--from FILE] [--out DIR] [--allow-browser] [--json]
brisk setup --inspect NAME [--inspect NAME ...]
brisk setup --pick NAME=TOOL,TOOL [--pick NAME=TOOL ...]

Use the server name or its listed alias. Inspecting or picking starts the server.
Without --root, Brisk follows the client project. Use --root DIR to pin it.
Bundled data tools work by default. --allow-browser enables unaudited browsing for trusted pages only.
Use --json to list without prompts. Setup never changes client settings.";

pub(crate) fn help(json: bool, w: &mut impl Write) -> Result<u8> {
    if json {
        writeln!(w, "{}", json!({"usage":GUIDE}))?;
    } else {
        writeln!(w, "{GUIDE}")?;
    }
    Ok(0)
}

#[derive(Default)]
struct Options {
    files: Vec<PathBuf>,
    out: Option<PathBuf>,
    inspect: Vec<String>,
    picks: BTreeMap<String, Vec<String>>,
}

impl Options {
    fn parse(words: &[String]) -> Result<Self> {
        let mut opts = Self::default();
        let mut it = words.iter();
        while let Some(word) = it.next() {
            let (flag, value) = match word.split_once('=') {
                Some(pair) => pair,
                None => (
                    word.as_str(),
                    it.next().ok_or_else(|| Error::invalid(GUIDE))?.as_str(),
                ),
            };
            if value.is_empty() {
                return Err(Error::invalid(GUIDE));
            }
            match flag {
                "--from" => opts.files.push(value.into()),
                "--out" if opts.out.is_none() => opts.out = Some(value.into()),
                "--inspect" => opts.inspect.push(value.into()),
                "--pick" => {
                    let (alias, names) =
                        value.split_once('=').ok_or_else(|| Error::invalid(GUIDE))?;
                    let picked = opts.picks.entry(alias.to_owned()).or_default();
                    for name in names.split(',') {
                        if !valid_name(name) || picked.iter().any(|s| s == name) {
                            return Err(Error::invalid("Give a list of unique MCP tool names"));
                        }
                        picked.push(name.to_owned());
                    }
                }
                _ => return Err(Error::invalid(GUIDE)),
            }
        }
        if !opts.inspect.is_empty() && !opts.picks.is_empty() {
            return Err(Error::invalid("Use --inspect and --pick in separate runs"));
        }
        Ok(opts)
    }
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct Tool {
    name: String,
    description: String,
    read_only_hint: Option<bool>,
    destructive_hint: Option<bool>,
}

#[derive(Deserialize)]
struct Snapshot {
    name: String,
    tools: BTreeMap<String, Tool>,
}

struct Inspection {
    server: Server,
    tools: Vec<Tool>,
}

fn inspect(candidate: &Candidate, root: &Path, row: &mut Value) -> Option<Inspection> {
    let Outcome::Ready(launch) = &candidate.outcome else {
        return None;
    };
    let mut server = launch.server();
    let start = Instant::now();
    let client = Client::start(Arc::new(server.clone()), root, None);
    let result = match client {
        Ok(ref client) => client.request(Request::Probe).into_result(),
        Err(e) => Err(e),
    };
    row["start_ms"] = json!(start.elapsed().as_millis());
    let result: Result<Snapshot> = result.and_then(|response| {
        serde_json::from_value(response)
            .map_err(|_| Error::new("backend", "Invalid probe response"))
    });
    match result {
        Ok(snapshot) => {
            server.server_name = snapshot.name;
            let tools: Vec<_> = snapshot
                .tools
                .into_values()
                .filter(|tool| {
                    valid_name(&tool.name) && tool.name.len() + candidate.alias.len() + 2 <= 128
                })
                .collect();
            row["server_name"] = json!(server.server_name);
            row["tools"] = json!(tools);
            Some(Inspection { server, tools })
        }
        Err(e) => {
            let mut reason = e.message;
            let missing: Vec<_> = launch
                .env
                .iter()
                .filter(|s| env::var_os(s).is_none())
                .cloned()
                .collect();
            if !missing.is_empty() {
                reason.push_str(&format!(
                    " Missing environment variables may be the cause. Set {} where Brisk runs.",
                    missing.join(", ")
                ));
            }
            row["status"] = json!("failed");
            row["reason"] = json!(reason);
            None
        }
    }
}

fn clean(text: &str) -> String {
    text.chars()
        .map(|c| {
            if c.is_control() || c.is_whitespace() {
                ' '
            } else {
                c
            }
        })
        .collect()
}

fn listing(candidate: &Candidate) -> Value {
    let mut row = json!({"alias":candidate.alias,"origins":candidate.origins});
    match &candidate.outcome {
        Outcome::Ready(launch) => {
            row["status"] = json!("ready");
            row["pass_env"] = json!(launch.env);
        }
        Outcome::Skipped(reason) => {
            row["status"] = json!("skipped");
            row["reason"] = json!(reason);
        }
    }
    row
}

fn show_list(w: &mut impl Write, inventory: &Inventory, ready: &[&Candidate]) -> Result<()> {
    if !ready.is_empty() {
        let count = match ready.len() {
            1 => "this tool server".to_owned(),
            n => format!("these {n} tool servers"),
        };
        writeln!(
            w,
            "Your agent keeps {count} running. Brisk can open each one when needed and close it when idle."
        )?;
        for (i, candidate) in ready.iter().enumerate() {
            let sources = candidate
                .origins
                .iter()
                .map(|o| o.label())
                .collect::<Vec<_>>()
                .join(", ");
            write!(w, "{}. {sources}", i + 1)?;
            if candidate.origins.iter().any(|o| o.name != candidate.alias) {
                write!(w, "  alias: {}", candidate.alias)?;
            }
            if let Outcome::Ready(launch) = &candidate.outcome
                && !launch.env.is_empty()
            {
                write!(w, "  needs {}", launch.env.join(", "))?;
            }
            writeln!(w)?;
        }
        writeln!(
            w,
            "Keep servers that need a login or an open page between calls connected directly."
        )?;
    } else {
        writeln!(w, "Brisk works without other servers.")?;
    }
    for candidate in &inventory.servers {
        if let Outcome::Skipped(reason) = candidate.outcome
            && reason != launch::SELF_LAUNCH
        {
            let origin = &candidate.origins[0];
            writeln!(w, "Skipped {}: {reason}", origin.label())?;
        }
    }
    for notice in &inventory.notices {
        writeln!(w, "{}", clean(notice))?;
    }
    Ok(())
}

fn show_tools(w: &mut impl Write, tools: &[Tool]) -> Result<()> {
    writeln!(
        w,
        "Hints are claims by the server. Select only tools you trust."
    )?;
    for (i, tool) in tools.iter().enumerate() {
        write!(w, "{}. {}", i + 1, tool.name)?;
        for (label, hint) in [
            ("read-only", tool.read_only_hint),
            ("destructive", tool.destructive_hint),
        ] {
            if let Some(value) = hint {
                write!(w, " [{label}: {value}]")?;
            }
        }
        let description = &tool.description;
        if let Some((end, _)) = description.char_indices().nth(100) {
            writeln!(w, "  {}…", clean(&description[..end]))?;
        } else {
            writeln!(w, "  {}", clean(description))?;
        }
    }
    Ok(())
}

pub(crate) struct Connection<'a> {
    pub root: Option<&'a Path>,
    pub blood: Option<&'a Path>,
    pub browser: &'a Browser,
}

pub(crate) fn run(
    words: &[String],
    root: &Path,
    mut connection: Connection<'_>,
    json: bool,
    w: &mut impl Write,
) -> Result<u8> {
    let opts = Options::parse(words)?;
    let inventory = Inventory::load(root, &opts.files, json);
    let list = opts.inspect.is_empty() && opts.picks.is_empty();
    let interactive = list && !json && io::stdin().is_terminal() && io::stdout().is_terminal();
    let workspace = sources::client_path(root).to_string_lossy();
    let ready: Vec<_> = inventory
        .servers
        .iter()
        .filter(|s| matches!(s.outcome, Outcome::Ready(_)))
        .collect();
    if !json {
        show_list(w, &inventory, &ready)?;
        if connection.root.is_some() {
            writeln!(
                w,
                "Workspace: {} (change with --root PROJECT)",
                clean(&workspace)
            )?;
            writeln!(
                w,
                "Run project and local commands here. Brisk will use this folder in every project."
            )?;
        } else {
            writeln!(w, "Brisk uses the project where your client starts it.")?;
        }
    }
    let mut selected = opts.inspect;
    selected.extend(opts.picks.keys().cloned());
    if list && !json && !ready.is_empty() {
        writeln!(
            w,
            "Choose only servers you trust. Brisk starts them to list their tools."
        )?;
        if interactive {
            for n in choose::numbers(w, "Which servers should Brisk handle?", ready.len())? {
                selected.push(ready[n].alias.clone());
            }
        } else {
            writeln!(
                w,
                "Run setup in a terminal to choose by number, or use --inspect NAME and then --pick NAME=TOOL."
            )?;
        }
    }
    if selected
        .iter()
        .any(|name| !inventory.servers.iter().any(|s| s.alias == *name))
    {
        return Err(Error::invalid(
            "Unknown server. Use an alias from brisk setup --json",
        ));
    }
    let mut rows = Vec::new();
    let mut examples = Vec::new();
    let mut failed = false;
    let mut servers = BTreeMap::new();
    let destination = if !opts.picks.is_empty() || (interactive && !selected.is_empty()) {
        Some(output::destination(opts.out.clone(), root)?)
    } else {
        None
    };
    for candidate in &inventory.servers {
        let mut row = listing(candidate);
        if selected.contains(&candidate.alias) {
            let result = inspect(candidate, root, &mut row);
            if let Some(mut inspection) = result {
                if !json && opts.picks.is_empty() {
                    writeln!(w, "\nTools from {}", candidate.alias)?;
                    show_tools(w, &inspection.tools)?;
                    if !interactive && let Some(tool) = inspection.tools.first() {
                        examples.push(format!("--pick {}={}", candidate.alias, tool.name));
                    }
                }
                if interactive && !inspection.tools.is_empty() {
                    for i in choose::numbers(
                        w,
                        "Which tools may your agent use through Brisk?",
                        inspection.tools.len(),
                    )? {
                        inspection
                            .server
                            .allow
                            .push(inspection.tools[i].name.clone());
                    }
                } else if let Some(picks) = opts.picks.get(&candidate.alias) {
                    if picks
                        .iter()
                        .any(|name| !inspection.tools.iter().any(|t| t.name == *name))
                    {
                        failed = true;
                        row["status"] = json!("failed");
                        row["reason"] = json!("A selected tool is missing or unsupported");
                        if !json {
                            writeln!(w, "A selected tool is missing or unsupported")?;
                        }
                    } else {
                        inspection.server.allow.clone_from(picks);
                    }
                }
                if !inspection.server.allow.is_empty() {
                    servers.insert(candidate.alias.clone(), inspection.server);
                }
            } else {
                failed = true;
                if !json {
                    writeln!(
                        w,
                        "{}: {}",
                        candidate.alias,
                        row["reason"].as_str().unwrap()
                    )?;
                }
            }
        }
        rows.push(row);
    }
    if interactive
        && matches!(connection.browser, Browser::Off)
        && Browser::Bundled.resolve(root, false).is_ok()
        && choose::confirm(
            w,
            "Allow your agent to use Blood Browser? It has had no security audit. Use trusted pages only.",
        )?
    {
        connection.browser = &Browser::Bundled;
    }
    let mut written = None;
    if let Some(dir) = destination
        && !servers.is_empty()
    {
        if interactive {
            writeln!(w, "\nWrite to {}", sources::client_path(&dir).display())?;
            for (alias, server) in &servers {
                writeln!(w, "{alias} = {}", server.allow.join(", "))?;
            }
            if !choose::confirm(
                w,
                "Start these servers again to index the selected tools and write both files?",
            )? {
                writeln!(w, "Cancelled. No files written.")?;
                output::entries(&connection, None, &Default::default(), &inventory)?.print(w)?;
                return Ok(0);
            }
        }
        let manifest = Manifest {
            version: 1,
            max_live: servers.len().min(4),
            servers,
        };
        let pair = output::write(&dir, root, &manifest, &inventory, &connection)?;
        if !json {
            pair.print(w)?;
        }
        written = Some(pair);
    }
    let standalone = if written.is_none() {
        let entries = output::entries(&connection, None, &Default::default(), &inventory)?;
        if !json && list {
            entries.print(w)?;
        } else if !examples.is_empty() {
            write!(w, "\nExample selection\n{} setup", output::shell_command()?)?;
            for (flag, path) in connection
                .root
                .map(|p| ("--root", p))
                .into_iter()
                .chain(opts.files.iter().map(|p| ("--from", p.as_path())))
                .chain(opts.out.as_deref().map(|p| ("--out", p)))
            {
                write!(w, " {flag} {}", output::quote(&path.to_string_lossy()))?;
            }
            writeln!(w, " {}", examples.join(" "))?;
        }
        Some(entries)
    } else {
        None
    };
    if json {
        writeln!(
            w,
            "{}",
            json!({"ok":!failed,"root":workspace,"servers":rows,"notices":inventory.notices,"written":written,
                "standalone":standalone, "hints":"Read-only and destructive hints are claims by the server."})
        )?;
    }
    Ok(if failed { 2 } else { 0 })
}
