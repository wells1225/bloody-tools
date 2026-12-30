//! `brisk switch` moves tool servers from client settings into Brisk, and back.

mod build;
mod guard;
mod journal;
mod json_text;
mod places;
mod toml_text;

use super::{Connection, choose, clean, output};
use crate::{Error, Result, backends::hidden::Hidden};
use places::{Client, Kind, Place, State};
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    io::{self, IsTerminal, Write},
    path::{Path, PathBuf},
};

const GUIDE: &str = "brisk switch [--keep NAME] [--only claude|codex] [--out DIR] [--yes] [--json]
brisk switch --undo

Show which tool servers can move into Brisk and which stay, ask once, then move them.
With no terminal and no --yes, Brisk shows the plan and changes nothing.
--keep NAME leaves that server alone. Repeat it for more servers.
--only claude or --only codex handles one client only.
--yes answers yes without asking, for scripts.
--json prints the plan and result as JSON.
--undo puts the last switch back. It needs no --yes.";

pub(crate) fn help(json: bool, w: &mut impl Write) -> Result<u8> {
    if json {
        writeln!(w, "{}", json!({"usage":GUIDE}))?;
    } else {
        writeln!(w, "{GUIDE}")?;
    }
    Ok(0)
}

/// Which `mcpServers` object of a Claude Code settings file.
enum At<'a> {
    Top,
    Project(&'a str),
}

/// Entries to take out and entries to put in. `put` replaces an entry of that name or adds one.
struct Edit<'a> {
    remove: Vec<&'a str>,
    put: Vec<(&'a str, &'a Hidden)>,
}

/// The raw text of every server entry of one place, in file order.
fn entries(kind: &Kind, text: &str) -> std::result::Result<Vec<(String, Hidden)>, &'static str> {
    match kind {
        Kind::ClaudeUser => json_text::entries(text, &At::Top),
        Kind::ClaudeProject(project) => json_text::entries(text, &At::Project(project)),
        Kind::Codex => toml_text::entries(text),
    }
}

/// Settings text with only the named entries changed.
fn edit(kind: &Kind, text: &str, edit: &Edit<'_>) -> std::result::Result<String, &'static str> {
    match kind {
        Kind::ClaudeUser => json_text::edit(text, &At::Top, edit),
        Kind::ClaudeProject(project) => json_text::edit(text, &At::Project(project), edit),
        Kind::Codex => toml_text::edit(text, edit),
    }
}

struct Options {
    keep: BTreeSet<String>,
    only: Option<Client>,
    yes: bool,
    undo: bool,
    out: Option<PathBuf>,
}

impl Options {
    fn parse(words: &[String]) -> Result<Self> {
        let mut opts = Self {
            keep: BTreeSet::new(),
            only: None,
            yes: false,
            undo: false,
            out: None,
        };
        let mut it = words.iter();
        while let Some(word) = it.next() {
            let (flag, inline) = match word.split_once('=') {
                Some((flag, value)) if flag.starts_with("--") => (flag, Some(value)),
                _ => (word.as_str(), None),
            };
            match flag {
                "--yes" | "--undo" => {
                    if inline.is_some() {
                        return Err(Error::invalid(GUIDE));
                    }
                    if flag == "--yes" {
                        if opts.yes {
                            return Err(Error::invalid("Repeated --yes"));
                        }
                        opts.yes = true;
                    } else {
                        if opts.undo {
                            return Err(Error::invalid("Repeated --undo"));
                        }
                        opts.undo = true;
                    }
                }
                "--keep" => {
                    let value = value(inline, &mut it)?;
                    opts.keep.insert(value.to_owned());
                }
                "--only" => {
                    if opts.only.is_some() {
                        return Err(Error::invalid("Repeated --only"));
                    }
                    let value = value(inline, &mut it)?;
                    opts.only = Some(match value {
                        "claude" => Client::Claude,
                        "codex" => Client::Codex,
                        _ => return Err(Error::invalid("Use --only claude or --only codex")),
                    });
                }
                "--out" => {
                    if opts.out.is_some() {
                        return Err(Error::invalid("Repeated --out"));
                    }
                    let value = value(inline, &mut it)?;
                    opts.out = Some(PathBuf::from(value));
                }
                _ => {
                    return Err(Error::invalid(format!(
                        "Unknown option {}. {GUIDE}",
                        clean(word)
                    )));
                }
            }
        }
        if opts.undo
            && (opts.yes || opts.only.is_some() || !opts.keep.is_empty() || opts.out.is_some())
        {
            return Err(Error::invalid("Use --undo by itself"));
        }
        Ok(opts)
    }
}

fn value<'a>(
    inline: Option<&'a str>,
    it: &mut impl Iterator<Item = &'a String>,
) -> Result<&'a str> {
    let value = match inline {
        Some(value) => value,
        None => it
            .next()
            .map(String::as_str)
            .ok_or_else(|| Error::invalid(GUIDE))?,
    };
    if value.is_empty() {
        return Err(Error::invalid(GUIDE));
    }
    Ok(value)
}

fn label(kind: &Kind) -> (&'static str, &'static str) {
    match kind {
        Kind::ClaudeUser => ("Claude Code", "all projects"),
        Kind::ClaudeProject(_) => ("Claude Code", "this project"),
        Kind::Codex => ("Codex", "all projects"),
    }
}

fn copy(hidden: &Hidden) -> Hidden {
    Hidden::new(hidden.expose().to_owned())
}

/// One plain view of a place that both the text and the JSON are made from.
struct Row {
    client: &'static str,
    where_: &'static str,
    blocked: Option<String>,
    moved: Vec<(String, bool)>,
    stays: Vec<(String, String)>,
    catalog: Option<PathBuf>,
    failed: Option<String>,
}

fn row_for(place: &Place, outcome: Option<&std::result::Result<build::Built, String>>) -> Row {
    let (client, where_) = label(&place.kind);
    let mut row = Row {
        client,
        where_,
        blocked: place.blocked.as_deref().map(clean),
        moved: Vec::new(),
        stays: Vec::new(),
        catalog: None,
        failed: None,
    };
    match outcome {
        Some(Ok(built)) => {
            for moved in &built.moved {
                row.moved.push((clean(&moved.name), moved.asks_again));
            }
            for (name, reason) in &built.stayed {
                row.stays.push((clean(name), clean(reason)));
            }
            if let Some(pair) = &built.pair {
                row.catalog = Some(pair.catalog.clone());
            }
        }
        Some(Err(reason)) => {
            row.failed = Some(clean(reason));
            for server in &place.servers {
                let why = match &server.state {
                    State::Stay(why) => clean(why),
                    State::Move { .. } => "the new Brisk entry did not pass its test".to_owned(),
                };
                row.stays.push((clean(&server.name), why));
            }
        }
        None => {
            for server in &place.servers {
                match &server.state {
                    State::Move { .. } => row.moved.push((clean(&server.name), false)),
                    State::Stay(reason) => row.stays.push((clean(&server.name), clean(reason))),
                }
            }
        }
    }
    row
}

fn row_json(row: &Row) -> Value {
    let names: Vec<&str> = row.moved.iter().map(|(name, _)| name.as_str()).collect();
    let asks: Vec<&str> = row
        .moved
        .iter()
        .filter(|(_, asks)| *asks)
        .map(|(name, _)| name.as_str())
        .collect();
    let stay: Vec<Value> = row
        .stays
        .iter()
        .map(|(name, reason)| json!({"name": name, "reason": reason}))
        .collect();
    let catalog = row
        .catalog
        .as_ref()
        .map(|path| path.to_string_lossy().into_owned());
    let mut value = json!({
        "client": row.client,
        "where": row.where_,
        "blocked": row.blocked,
        "move": names,
        "stay": stay,
        "catalog": catalog,
        "asks_again": asks,
    });
    if let Some(reason) = &row.failed {
        value["failed"] = json!(reason);
    }
    value
}

fn print_rows(w: &mut impl Write, rows: &[Row]) -> Result<()> {
    for (index, row) in rows.iter().enumerate() {
        if index > 0 {
            writeln!(w)?;
        }
        writeln!(w, "{}, {}", row.client, row.where_)?;
        if let Some(reason) = &row.blocked {
            writeln!(w, "Stays as it is: {reason}")?;
        }
        if !row.moved.is_empty() {
            writeln!(w, "Can move")?;
            for (name, _) in &row.moved {
                writeln!(w, "  {name}")?;
            }
        }
        if !row.stays.is_empty() {
            writeln!(w, "Stays where it is")?;
            for (name, reason) in &row.stays {
                writeln!(w, "  {name}: {reason}")?;
            }
        }
    }
    Ok(())
}

fn print_undone(w: &mut impl Write, undone: &journal::Undone, json: bool) -> Result<()> {
    let restored: Vec<String> = undone.restored.iter().map(|name| clean(name)).collect();
    let left: Vec<(String, String)> = undone
        .left
        .iter()
        .map(|(name, reason)| (clean(name), clean(reason)))
        .collect();
    let warning = undone.warning.as_deref().map(clean);
    if json {
        let left: Vec<Value> = left
            .iter()
            .map(|(name, reason)| json!({"name": name, "reason": reason}))
            .collect();
        writeln!(
            w,
            "{}",
            json!({
                "ok": true,
                "changed": true,
                "restored": restored,
                "left": left,
                "exact": undone.exact,
                "warning": warning,
            })
        )?;
        return Ok(());
    }
    if restored.is_empty() {
        writeln!(w, "No servers came back.")?;
    } else {
        writeln!(w, "Put back: {}", restored.join(", "))?;
    }
    for (name, reason) in &left {
        writeln!(w, "Left alone: {name}: {reason}")?;
    }
    if undone.exact {
        writeln!(
            w,
            "The settings files are exactly as they were before the switch."
        )?;
    } else {
        writeln!(w, "Other changes to the settings files were kept.")?;
    }
    if !restored.is_empty() {
        writeln!(w, "Restart Claude Code and Codex.")?;
    }
    if let Some(warning) = &warning {
        writeln!(w, "{warning}")?;
    }
    Ok(())
}

fn restart_clients(rows: &[Row]) -> Vec<&'static str> {
    let mut clients = Vec::new();
    for row in rows {
        if row.catalog.is_some() && !row.moved.is_empty() && !clients.contains(&row.client) {
            clients.push(row.client);
        }
    }
    clients
}

fn print_report(
    w: &mut impl Write,
    rows: &[Row],
    folder: &Path,
    warning: Option<&str>,
    clients: &[&str],
) -> Result<()> {
    for row in rows {
        if row.moved.is_empty() {
            continue;
        }
        let names: Vec<&str> = row.moved.iter().map(|(name, _)| name.as_str()).collect();
        writeln!(
            w,
            "Moved into Brisk, {}, {}: {}",
            row.client,
            row.where_,
            names.join(", ")
        )?;
    }
    let stays: Vec<(&str, &str, &str, &str)> = rows
        .iter()
        .filter(|row| row.catalog.is_some() || row.failed.is_some())
        .flat_map(|row| {
            row.stays
                .iter()
                .map(move |(name, reason)| (row.client, row.where_, name.as_str(), reason.as_str()))
        })
        .collect();
    if !stays.is_empty() {
        writeln!(w, "\nStays where it is:")?;
        for (client, where_, name, reason) in stays {
            writeln!(w, "  {client}, {where_}: {name}: {reason}")?;
        }
    }
    for row in rows {
        for (name, asks) in &row.moved {
            if *asks {
                writeln!(w, "{} will ask again before it uses {name}.", row.client)?;
            }
        }
    }
    if !clients.is_empty() {
        writeln!(w, "\nRestart {}.", clients.join(" and "))?;
    }
    let cmd = output::shell_command()?;
    writeln!(w, "To undo, run {cmd} switch --undo.")?;
    writeln!(
        w,
        "The private copy is in {}. It contains keys. Delete it when you no longer need to undo.",
        clean(&folder.to_string_lossy())
    )?;
    if let Some(warning) = warning {
        writeln!(w, "{}", clean(warning))?;
    }
    Ok(())
}

fn file_changes(
    places: &[Place],
    outcomes: &[Option<std::result::Result<build::Built, String>>],
) -> Vec<journal::FileChange> {
    let mut changes: Vec<journal::FileChange> = Vec::new();
    for (place, outcome) in places.iter().zip(outcomes) {
        let Some(Ok(built)) = outcome else { continue };
        let Some(pair) = &built.pair else { continue };
        let moved: BTreeSet<&str> = built.moved.iter().map(|m| m.name.as_str()).collect();
        let removed: Vec<(String, Hidden)> = place
            .servers
            .iter()
            .filter(|server| moved.contains(server.name.as_str()))
            .map(|server| (server.name.clone(), copy(&server.raw)))
            .collect();
        let slot = journal::Slot {
            kind: place.kind.clone(),
            removed,
            brisk_before: place.brisk.as_ref().map(|previous| copy(&previous.raw)),
            brisk_after: copy(&pair.entry),
        };
        match changes.iter_mut().find(|change| change.file == place.file) {
            Some(change) => change.slots.push(slot),
            None => changes.push(journal::FileChange {
                file: place.file.clone(),
                slots: vec![slot],
            }),
        }
    }
    changes
}

fn delete_pairs(outcomes: &[Option<std::result::Result<build::Built, String>>]) {
    for outcome in outcomes.iter().flatten() {
        if let Ok(built) = outcome
            && let Some(pair) = &built.pair
        {
            pair.delete();
        }
    }
}

fn report_error(w: &mut impl Write, error: &Error, json: bool) -> Result<()> {
    if json {
        writeln!(
            w,
            "{}",
            json!({"ok":false,"changed":false,"error":{"code":error.code,"message":clean(&error.message)}})
        )?;
    } else {
        writeln!(w, "{}", clean(&error.message))?;
    }
    Ok(())
}

fn undo_run(out: &Path, json: bool, w: &mut impl Write) -> Result<u8> {
    match journal::undo(out) {
        Ok(Some(undone)) => {
            print_undone(w, &undone, json)?;
            Ok(0)
        }
        Ok(None) => {
            if json {
                writeln!(
                    w,
                    "{}",
                    json!({"ok":true,"changed":false,"restored":[],"left":[],"exact":true,"warning":null})
                )?;
            } else {
                writeln!(w, "There is no switch to undo.")?;
            }
            Ok(0)
        }
        Err(error) => {
            report_error(w, &error, json)?;
            Ok(2)
        }
    }
}

fn interactive(json: bool) -> bool {
    !json && io::stdin().is_terminal() && io::stdout().is_terminal()
}

fn unfinished_run(opts: &Options, out: &Path, json: bool, w: &mut impl Write) -> Result<u8> {
    if !json {
        writeln!(w, "An earlier switch stopped halfway.")?;
    }
    let put_back = if opts.yes {
        true
    } else if interactive(json) {
        choose::confirm(w, "Put everything back first?")?
    } else {
        false
    };
    if put_back {
        return match journal::undo(out) {
            Ok(Some(undone)) => {
                print_undone(w, &undone, json)?;
                Ok(0)
            }
            Ok(None) => {
                if json {
                    writeln!(
                        w,
                        "{}",
                        json!({"ok":true,"changed":false,"restored":[],"left":[],"exact":true,"warning":null})
                    )?;
                } else {
                    writeln!(w, "There is no switch to undo.")?;
                }
                Ok(0)
            }
            Err(error) => {
                report_error(w, &error, json)?;
                Ok(2)
            }
        };
    }
    if json {
        writeln!(
            w,
            "{}",
            json!({"ok":true,"changed":false,"unfinished":true,"undo":{"command":"brisk switch --undo"}})
        )?;
    } else {
        let cmd = output::shell_command()?;
        writeln!(w, "Run {cmd} switch --undo to put everything back first.")?;
    }
    Ok(0)
}

fn list_rows(places: &[Place]) -> Vec<Row> {
    places.iter().map(|place| row_for(place, None)).collect()
}

fn print_list(w: &mut impl Write, places: &[Place], rows: &[Row]) -> Result<()> {
    if places.is_empty() {
        writeln!(w, "No tool servers found in Claude Code or Codex.")?;
    } else {
        print_rows(w, rows)?;
    }
    Ok(())
}

pub(crate) fn run(
    words: &[String],
    root: &Path,
    _connection: Connection<'_>,
    json: bool,
    w: &mut impl Write,
) -> Result<u8> {
    let opts = Options::parse(words)?;
    let out = output::destination(opts.out.clone(), root)?;
    if opts.undo {
        return undo_run(&out, json, w);
    }
    if journal::unfinished(&out)?.is_some() {
        return unfinished_run(&opts, &out, json, w);
    }
    let places = places::load(root, &out, opts.only, &opts.keep);
    if let Some(name) = opts.keep.iter().find(|name| {
        !places
            .iter()
            .any(|place| place.servers.iter().any(|server| server.name == **name))
    }) {
        return Err(Error::invalid(format!(
            "No server is named {}. {GUIDE}",
            clean(name)
        )));
    }
    let can_move: usize = places
        .iter()
        .map(|place| {
            place
                .servers
                .iter()
                .filter(|server| matches!(server.state, State::Move { .. }))
                .count()
        })
        .sum();
    if can_move == 0 {
        let rows = list_rows(&places);
        if json {
            let rows: Vec<Value> = rows.iter().map(row_json).collect();
            writeln!(
                w,
                "{}",
                json!({"ok":true,"changed":false,"places":rows,"undo":null})
            )?;
        } else {
            print_list(w, &places, &rows)?;
            if !places.is_empty() {
                writeln!(w, "Nothing can move.")?;
            }
            writeln!(w, "Nothing was changed.")?;
        }
        return Ok(0);
    }
    if !opts.yes {
        if !interactive(json) {
            let rows = list_rows(&places);
            if json {
                let rows: Vec<Value> = rows.iter().map(row_json).collect();
                writeln!(
                    w,
                    "{}",
                    json!({"ok":true,"changed":false,"places":rows,"undo":null})
                )?;
            } else {
                print_list(w, &places, &rows)?;
                writeln!(w, "Nothing was changed.")?;
            }
            return Ok(0);
        }
        let rows = list_rows(&places);
        print_list(w, &places, &rows)?;
        writeln!(w)?;
        let question = if can_move == 1 {
            "Move this server into Brisk? Brisk starts it to read its list of tools.".to_owned()
        } else {
            format!(
                "Move these {can_move} servers into Brisk? Brisk starts each one to read its list of tools."
            )
        };
        if !choose::confirm(w, &question)? {
            writeln!(w, "Nothing was changed.")?;
            return Ok(0);
        }
    } else if !json {
        let rows = list_rows(&places);
        print_list(w, &places, &rows)?;
    }
    let mut outcomes: Vec<Option<std::result::Result<build::Built, String>>> = Vec::new();
    let mut entry_failed = false;
    for place in &places {
        let has_move = place.blocked.is_none()
            && place
                .servers
                .iter()
                .any(|server| matches!(server.state, State::Move { .. }));
        if !has_move {
            outcomes.push(None);
            continue;
        }
        let result = guard::Rules::load(place, root).and_then(|rules| {
            let mut notice = |name: &str| {
                if !json {
                    let _ = writeln!(w, "Starting {} ...", clean(name));
                    let _ = w.flush();
                }
            };
            build::build(place, &rules, root, &out, &mut notice).map_err(|error| error.message)
        });
        if let Err(reason) = &result
            && reason.contains("did not pass its test")
        {
            entry_failed = true;
        }
        outcomes.push(Some(result));
    }
    let mut rows: Vec<Row> = places
        .iter()
        .enumerate()
        .map(|(i, place)| row_for(place, outcomes.get(i).and_then(Option::as_ref)))
        .collect();
    let has_pairs = outcomes
        .iter()
        .flatten()
        .any(|outcome| matches!(outcome, Ok(built) if built.pair.is_some()));
    if !has_pairs {
        let exit = if entry_failed { 2 } else { 0 };
        if json {
            let rows: Vec<Value> = rows.iter().map(row_json).collect();
            writeln!(
                w,
                "{}",
                json!({"ok":exit == 0,"changed":false,"places":rows,"undo":null,"warning":null})
            )?;
        } else {
            print_list(w, &places, &rows)?;
            for row in &rows {
                if let Some(reason) = &row.failed {
                    writeln!(w, "{reason}")?;
                }
            }
            writeln!(w, "Nothing was changed.")?;
        }
        return Ok(exit);
    }
    let changes = file_changes(&places, &outcomes);
    match journal::apply(&out, changes) {
        Ok(applied) => {
            let clients = restart_clients(&rows);
            let exit = if entry_failed { 2 } else { 0 };
            if json {
                let rows: Vec<Value> = rows.iter().map(row_json).collect();
                writeln!(
                    w,
                    "{}",
                    json!({
                        "ok": exit == 0,
                        "changed": true,
                        "places": rows,
                        "undo": {
                            "command": "brisk switch --undo",
                            "private_copy": applied.folder.to_string_lossy(),
                        },
                        "warning": applied.warning.as_deref().map(clean),
                    })
                )?;
            } else {
                print_report(
                    w,
                    &rows,
                    &applied.folder,
                    applied.warning.as_deref(),
                    &clients,
                )?;
            }
            Ok(exit)
        }
        Err(error) => {
            delete_pairs(&outcomes);
            for row in &mut rows {
                row.catalog = None;
            }
            let put_back = !error.message.contains("could not put back");
            if json {
                let rows: Vec<Value> = rows.iter().map(row_json).collect();
                writeln!(
                    w,
                    "{}",
                    json!({
                        "ok": false,
                        "changed": !put_back,
                        "places": rows,
                        "undo": null,
                        "warning": null,
                        "error": {"code": error.code, "message": clean(&error.message)},
                    })
                )?;
            } else {
                writeln!(w, "{}", clean(&error.message))?;
                if put_back {
                    writeln!(w, "Everything was put back. Nothing was changed.")?;
                }
            }
            Ok(2)
        }
    }
}
