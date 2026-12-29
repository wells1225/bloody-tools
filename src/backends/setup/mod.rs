mod launch;
mod sources;

use super::{Client, Request, Server, valid_name};
use crate::{Error, Result};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sources::{Candidate, Inventory, Outcome};
use std::{
    collections::BTreeMap,
    env,
    io::Write,
    path::{Path, PathBuf},
    sync::Arc,
    time::Instant,
};

const GUIDE: &str = "brisk setup [--root DIR] [--from FILE] [--json]
brisk setup --inspect NAME [--inspect NAME ...]

Use the aliases in the list. Only inspect servers you trust.
With no selections, setup lists servers.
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
    inspect: Vec<String>,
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
                "--inspect" => opts.inspect.push(value.into()),
                _ => return Err(Error::invalid(GUIDE)),
            }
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
        .map(|c| if c.is_control() { ' ' } else { c })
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

fn show_list(w: &mut impl Write, inventory: &Inventory) -> Result<()> {
    for notice in &inventory.notices {
        writeln!(w, "{}", clean(notice))?;
    }
    for (i, candidate) in inventory.servers.iter().enumerate() {
        let sources = candidate
            .origins
            .iter()
            .map(|o| format!("{} ({})", clean(&o.name), clean(&o.source)))
            .collect::<Vec<_>>()
            .join(", ");
        write!(w, "{}. {sources} -> {}  ", i + 1, candidate.alias)?;
        match &candidate.outcome {
            Outcome::Skipped(reason) => writeln!(w, "skipped: {reason}")?,
            Outcome::Ready(launch) => {
                write!(w, "ready")?;
                if !launch.env.is_empty() {
                    write!(w, "  needs {}", launch.env.join(", "))?;
                }
                writeln!(w)?;
            }
        }
    }
    if inventory.servers.is_empty() {
        writeln!(w, "No servers found.")?;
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
        writeln!(w, "  {}", clean(&tool.description))?;
    }
    Ok(())
}

pub(crate) fn run(words: &[String], root: &Path, json: bool, w: &mut impl Write) -> Result<u8> {
    let opts = Options::parse(words)?;
    let inventory = Inventory::load(root, &opts.files);
    if !json {
        show_list(w, &inventory)?;
    }
    let selected = opts.inspect;
    if selected
        .iter()
        .any(|name| !inventory.servers.iter().any(|s| s.alias == *name))
    {
        return Err(Error::invalid(
            "Unknown server. Use an alias from brisk setup --json",
        ));
    }
    let mut rows = Vec::new();
    let mut failed = false;
    for candidate in &inventory.servers {
        let mut row = listing(candidate);
        if selected.contains(&candidate.alias) {
            let result = inspect(candidate, root, &mut row);
            if !json {
                write!(w, "\n{}", candidate.alias)?;
                if let Some(ms) = row["start_ms"].as_u64() {
                    write!(w, " ({ms} ms)")?;
                }
                writeln!(w)?;
            }
            if let Some(inspection) = result {
                if !json {
                    writeln!(w, "MCP server: {}", clean(&inspection.server.server_name))?;
                    show_tools(w, &inspection.tools)?;
                }
            } else {
                failed = true;
                if !json {
                    writeln!(w, "{}", row["reason"].as_str().unwrap())?;
                }
            }
        }
        rows.push(row);
    }
    if json {
        writeln!(
            w,
            "{}",
            json!({"ok":!failed,"servers":rows,"notices":inventory.notices,
                "hints":"Read-only and destructive hints are claims by the server."})
        )?;
    }
    Ok(if failed { 2 } else { 0 })
}
