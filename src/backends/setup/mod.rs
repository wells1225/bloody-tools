mod bundled;
mod choose;
mod launch;
mod output;
mod sources;
pub(crate) mod switch;

pub(crate) use output::shell_command;

use super::{Client, Manifest, Request, Server, valid_name};
use crate::{Error, Result, blood::Browser};
use bundled::{
    NotesCommit, NotesDecision, NotesPlan, ToolId, plan_memory_notes, resolve_binary,
    switch_question,
};
use launch::Launch;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sources::{Candidate, Inventory, Outcome};
use std::{
    collections::{BTreeMap, BTreeSet},
    env,
    io::{self, IsTerminal, Write},
    path::{Path, PathBuf},
    sync::Arc,
    time::Instant,
};

const GUIDE: &str = "bloody-tools setup [--root DIR] [--from FILE] [--out DIR] [--allow-browser] [--own-tools] [--json]
bloody-tools setup --inspect NAME [--inspect NAME ...] [--own-tools]
bloody-tools setup --pick NAME=TOOL,TOOL [--pick NAME=TOOL ...] [--own-tools]

Use the server name or its listed alias. Inspecting or picking starts the server.
Without --root, Bloody Tools follows the client project. Use --root DIR to pin it.
Bundled data tools work by default. --allow-browser enables unaudited browsing for trusted pages only.
--own-tools switches matching official Memory, Sequential Thinking, or Time entries to Bloody Tools' included programs.
Use --json to list without prompts. Setup never changes client settings.
To move your servers into Bloody Tools in one step, run bloody-tools switch.";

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
    own_tools: bool,
}

impl Options {
    fn parse(words: &[String]) -> Result<Self> {
        let mut opts = Self::default();
        let mut it = words.iter();
        while let Some(word) = it.next() {
            if word == "--own-tools" {
                opts.own_tools = true;
                continue;
            }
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

fn has_env_var(env_names: &[String], target: &str) -> bool {
    env_names.iter().any(|name| {
        #[cfg(windows)]
        {
            name.eq_ignore_ascii_case(target)
        }
        #[cfg(not(windows))]
        {
            name == target
        }
    })
}

fn inspect_launch(
    alias: &str,
    launch: &Launch,
    expected_server_name: Option<&str>,
    root: &Path,
    row: &mut Value,
) -> Option<Inspection> {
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
            if let Some(expected) = expected_server_name
                && snapshot.name != expected
            {
                row["status"] = json!("failed");
                row["reason"] = json!(format!(
                    "Expected bundled server '{}' but got '{}'",
                    expected, snapshot.name
                ));
                return None;
            }
            server.server_name = snapshot.name;
            let tools: Vec<_> = snapshot
                .tools
                .into_values()
                .filter(|tool| valid_name(&tool.name) && tool.name.len() + alias.len() + 2 <= 128)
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
                    " Missing environment variables may be the cause. Set {} where Bloody Tools runs.",
                    missing.join(", ")
                ));
            }
            row["status"] = json!("failed");
            row["reason"] = json!(reason);
            None
        }
    }
}

struct Prepared {
    launch: Launch,
    expected_server_name: Option<&'static str>,
    notes_plan: Option<NotesPlan>,
    fallback_launch: Option<Launch>,
    local_timezone: Option<String>,
}

/// Resolve whether a selected candidate runs as Bloody Tools' bundled program (with any deferred
/// Memory notes plan) or as its original client launch. Nothing is created or copied here.
#[allow(clippy::too_many_arguments)]
fn prepare_candidate(
    candidate: &Candidate,
    root: &Path,
    skipped_official_memory: bool,
    bundled_dir: Option<&Path>,
    interactive: bool,
    own_tools: bool,
    json: bool,
    notices: &mut Vec<String>,
    w: &mut impl Write,
) -> Result<Option<Prepared>> {
    let Outcome::Ready(orig_launch) = &candidate.outcome else {
        return Ok(None);
    };

    // Standalone bundled row (B1): already points to Bloody Tools' included binary.
    if let Some(tool) = candidate.bundled {
        let Some(exe) = resolve_binary(bundled_dir, tool) else {
            return Ok(None);
        };
        if tool.id == ToolId::Memory {
            match plan_memory_notes(false, false, &[], &[root], skipped_official_memory) {
                NotesDecision::Ready {
                    plan,
                    notices: extra,
                } => {
                    let mut args = vec![];
                    if let Some(file) = &plan.file {
                        args.push("--file".into());
                        args.push(sources::client_path(file).display().to_string());
                    }
                    for n in extra {
                        if !json {
                            writeln!(w, "{n}")?;
                        }
                        notices.push(n);
                    }
                    let launch = Launch::bundled(tool, exe, args, None, vec![]);
                    return Ok(Some(Prepared {
                        launch,
                        expected_server_name: Some(tool.server_name),
                        notes_plan: Some(plan),
                        fallback_launch: None,
                        local_timezone: None,
                    }));
                }
                NotesDecision::RefuseSwitch(msg) => {
                    if !json {
                        writeln!(w, "{msg}")?;
                    }
                    notices.push(msg);
                    return Ok(None);
                }
            }
        }
        return Ok(Some(Prepared {
            launch: orig_launch.clone(),
            expected_server_name: Some(tool.server_name),
            notes_plan: None,
            fallback_launch: None,
            local_timezone: None,
        }));
    }

    // Client entry matching an official server (B2): ask in terminal, or switch on --own-tools.
    if let Some(matched) = &orig_launch.official
        && let Some(exe) = resolve_binary(bundled_dir, matched.tool())
    {
        let tool = matched.tool();
        let has_mem_env = has_env_var(&orig_launch.env, "MEMORY_FILE_PATH");
        let want_switch = if interactive {
            let q = switch_question(matched, has_mem_env);
            choose::confirm(w, &q)?
        } else {
            own_tools
        };

        if want_switch {
            match tool.id {
                ToolId::Memory => {
                    let mut project_dirs: Vec<&Path> = vec![root];
                    if let Some(cwd) = orig_launch.cwd()
                        && cwd != root
                    {
                        project_dirs.push(cwd);
                    }
                    match plan_memory_notes(
                        true,
                        has_mem_env,
                        &orig_launch.env,
                        &project_dirs,
                        skipped_official_memory,
                    ) {
                        NotesDecision::Ready {
                            plan,
                            notices: mut extra,
                        } => {
                            if !interactive && has_mem_env {
                                extra.push("Use a full path in MEMORY_FILE_PATH.".into());
                            }
                            let mut args = vec![];
                            if let Some(file) = &plan.file {
                                args.push("--file".into());
                                args.push(sources::client_path(file).display().to_string());
                            }
                            for n in extra {
                                if !json {
                                    writeln!(w, "{n}")?;
                                }
                                notices.push(n);
                            }
                            let launch = Launch::bundled(
                                tool,
                                exe,
                                args,
                                orig_launch.cwd().map(Path::to_path_buf),
                                orig_launch.env.clone(),
                            );
                            return Ok(Some(Prepared {
                                launch,
                                expected_server_name: Some(tool.server_name),
                                notes_plan: Some(plan),
                                fallback_launch: None,
                                local_timezone: None,
                            }));
                        }
                        NotesDecision::RefuseSwitch(msg) => {
                            if !json {
                                writeln!(w, "{msg}")?;
                            }
                            notices.push(msg);
                            // Keep the official server.
                        }
                    }
                }
                ToolId::Thinking => {
                    let launch = Launch::bundled(
                        tool,
                        exe,
                        vec![],
                        orig_launch.cwd().map(Path::to_path_buf),
                        orig_launch.env.clone(),
                    );
                    return Ok(Some(Prepared {
                        launch,
                        expected_server_name: Some(tool.server_name),
                        notes_plan: None,
                        fallback_launch: None,
                        local_timezone: None,
                    }));
                }
                ToolId::Time => {
                    let mut args = vec![];
                    if let Some(tz) = &matched.local_timezone {
                        args.push("--local-timezone".into());
                        args.push(tz.clone());
                    }
                    let launch = Launch::bundled(
                        tool,
                        exe,
                        args,
                        orig_launch.cwd().map(Path::to_path_buf),
                        orig_launch.env.clone(),
                    );
                    return Ok(Some(Prepared {
                        launch,
                        expected_server_name: Some(tool.server_name),
                        notes_plan: None,
                        // B5: If bloody-tools-time refuses --local-timezone, fall back to official.
                        fallback_launch: matched
                            .local_timezone
                            .as_ref()
                            .map(|_| orig_launch.clone()),
                        local_timezone: matched.local_timezone.clone(),
                    }));
                }
            }
        }
    }

    Ok(Some(Prepared {
        launch: orig_launch.clone(),
        expected_server_name: None,
        notes_plan: None,
        fallback_launch: None,
        local_timezone: None,
    }))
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
    let client_count = ready.iter().filter(|c| c.bundled.is_none()).count();
    if client_count > 0 {
        let count = match client_count {
            1 => "this tool server".to_owned(),
            n => format!("these {n} tool servers"),
        };
        writeln!(
            w,
            "Your agent keeps {count} running. Bloody Tools can open each one when needed and close it when idle."
        )?;
    } else if !ready.is_empty() {
        writeln!(
            w,
            "Bloody Tools works without other servers. You can also turn on these included tools:"
        )?;
    } else {
        writeln!(w, "Bloody Tools works without other servers.")?;
    }

    if !ready.is_empty() {
        for (i, candidate) in ready.iter().enumerate() {
            if let Some(tool) = candidate.bundled {
                write!(w, "{}. {}", i + 1, tool.row_label)?;
                if candidate.alias != tool.alias {
                    write!(w, "  alias: {}", candidate.alias)?;
                }
            } else {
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
            }
            writeln!(w)?;
        }
        if client_count > 0 {
            writeln!(
                w,
                "Keep servers that need a login or an open page between calls connected directly."
            )?;
        }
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
    let bundled_dir = crate::blood::bundled_dir(connection.blood, root);
    let mut inventory = Inventory::load(root, &opts.files, json, bundled_dir.as_deref());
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
                "Run project and local commands here. Bloody Tools will use this folder in every project."
            )?;
        } else {
            writeln!(
                w,
                "Bloody Tools uses the project where your client starts it."
            )?;
        }
    }
    let mut selected = opts.inspect;
    selected.extend(opts.picks.keys().cloned());
    if list && !json && !ready.is_empty() {
        writeln!(
            w,
            "Choose only servers you trust. Bloody Tools starts them to list their tools."
        )?;
        if interactive {
            for n in choose::numbers(w, "Which servers should Bloody Tools handle?", ready.len())? {
                selected.push(ready[n].alias.clone());
            }
        } else {
            let cmd = output::shell_command()?;
            writeln!(
                w,
                "Run {cmd} setup in a terminal to choose by number, or use --inspect NAME and then --pick NAME=TOOL."
            )?;
        }
    }
    if selected
        .iter()
        .any(|name| !inventory.servers.iter().any(|s| s.alias == *name))
    {
        let cmd = output::shell_command()?;
        return Err(Error::invalid(format!(
            "Unknown server. Use an alias from {cmd} setup --json"
        )));
    }
    let mut rows = Vec::new();
    let mut examples = Vec::new();
    let mut failed = false;
    let mut servers = BTreeMap::new();
    let mut notes_plans: BTreeMap<String, NotesPlan> = BTreeMap::new();
    let mut extra_notices: Vec<String> = Vec::new();
    let destination = if !opts.picks.is_empty() || (interactive && !selected.is_empty()) {
        Some(output::destination(opts.out.clone(), root)?)
    } else {
        None
    };
    for candidate in &inventory.servers {
        let mut row = listing(candidate);
        if selected.contains(&candidate.alias) {
            let prepared = prepare_candidate(
                candidate,
                root,
                inventory.skipped_official_memory,
                bundled_dir.as_deref(),
                interactive,
                opts.own_tools,
                json,
                &mut extra_notices,
                w,
            )?;
            let mut active_notes: Option<NotesPlan> = None;
            let result = if let Some(prep) = prepared {
                if let Err(error) = crate::backends::check_server_roots(
                    root,
                    &candidate.alias,
                    &prep.launch.server(),
                    false,
                ) {
                    row["status"] = json!("failed");
                    row["reason"] = json!(error.message);
                    None
                } else {
                    let first = inspect_launch(
                        &candidate.alias,
                        &prep.launch,
                        prep.expected_server_name,
                        root,
                        &mut row,
                    );
                    if first.is_some() {
                        active_notes = prep.notes_plan;
                        first
                    } else if let Some(fallback) = prep.fallback_launch {
                        if let Err(error) = crate::backends::check_server_roots(
                            root,
                            &candidate.alias,
                            &fallback.server(),
                            false,
                        ) {
                            row["status"] = json!("failed");
                            row["reason"] = json!(error.message);
                            None
                        } else {
                            // B5: bloody-tools-time could not start with --local-timezone; keep official server and probe it.
                            let tz_name = prep.local_timezone.as_deref().unwrap_or_default();
                            let err_reason =
                                row["reason"].as_str().unwrap_or("unknown error").to_owned();
                            let msg = format!(
                                "bloody-tools-time could not start with --local-timezone {tz_name} ({err_reason}); keeping the official server."
                            );
                            if !json {
                                writeln!(w, "{msg}")?;
                            }
                            extra_notices.push(msg);
                            row["status"] = json!("ready");
                            if let Some(obj) = row.as_object_mut() {
                                obj.remove("reason");
                            }
                            inspect_launch(&candidate.alias, &fallback, None, root, &mut row)
                        }
                    } else {
                        None
                    }
                }
            } else {
                None
            };
            if let Some(mut inspection) = result {
                if let Some(plan) = &active_notes {
                    let line = plan.display_line();
                    row["notes"] = json!(line);
                    if !json && opts.picks.is_empty() {
                        writeln!(w, "{line}")?;
                    }
                }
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
                        "Which tools may your agent use through Bloody Tools?",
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
                    if let Some(plan) = active_notes {
                        notes_plans.insert(candidate.alias.clone(), plan);
                    }
                    servers.insert(candidate.alias.clone(), inspection.server);
                }
            } else {
                failed = true;
                if !json {
                    writeln!(
                        w,
                        "{}: {}",
                        candidate.alias,
                        row["reason"].as_str().unwrap_or("unavailable")
                    )?;
                }
            }
        }
        rows.push(row);
    }
    inventory.notices.extend(extra_notices);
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
        let mut notes_lines = Vec::new();
        for plan in notes_plans.values() {
            let line = plan.display_line();
            if !notes_lines.contains(&line) {
                notes_lines.push(line);
            }
        }
        if interactive {
            writeln!(w, "\nWrite to {}", sources::client_path(&dir).display())?;
            for (alias, server) in &servers {
                writeln!(w, "{alias} = {}", server.allow.join(", "))?;
            }
            for line in &notes_lines {
                writeln!(w, "{line}")?;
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
        // B7: Only create the notes folder and copy notes AFTER the final confirmation (or --pick).
        // Apply each distinct (source, dest) pair once so multiple official Memory entries share one commit.
        let mut commits = Vec::new();
        let mut applied_plans: BTreeSet<(Option<PathBuf>, Option<PathBuf>)> = BTreeSet::new();
        for plan in notes_plans.values() {
            let key = (plan.copy_from.clone(), plan.file.clone());
            if !applied_plans.insert(key) {
                continue;
            }
            match NotesCommit::apply(plan) {
                Ok(c) => commits.push(c),
                Err(e) => {
                    for mut c in commits.into_iter().rev() {
                        c.rollback();
                    }
                    return Err(e);
                }
            }
        }
        let manifest = Manifest {
            version: 1,
            max_live: servers.len().min(4),
            prewarm: Default::default(),
            servers,
        };
        let pair = match output::write(&dir, root, &manifest, &inventory, &connection, notes_lines)
        {
            Ok(pair) => pair,
            Err(e) => {
                // B7: Roll back only what this run created; never touch pre-existing or modified notes.
                for mut c in commits.into_iter().rev() {
                    c.rollback();
                }
                return Err(e);
            }
        };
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
            if opts.own_tools {
                write!(w, " --own-tools")?;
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
    } else {
        writeln!(
            w,
            "\nTo move your servers into Bloody Tools in one step, run bloody-tools switch."
        )?;
    }
    Ok(if failed { 2 } else { 0 })
}
