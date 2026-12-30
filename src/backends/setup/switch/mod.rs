//! `brisk switch` moves tool servers from client settings into Brisk, and back.
#![allow(dead_code)]

mod build;
mod guard;
mod journal;
mod json_text;
mod places;
mod toml_text;

use super::{Connection, clean, output};
use crate::{Error, Result, backends::hidden::Hidden};
use places::{Client, Kind, Place, State};
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    io::Write,
    path::{Path, PathBuf},
};

const GUIDE: &str = "brisk switch [--keep NAME] [--only claude|codex] [--out DIR]

Show which tool servers can move into Brisk and which stay.
Nothing is changed yet.";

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

fn place_json(place: &Place, outcome: Option<&std::result::Result<build::Built, String>>) -> Value {
    let (client, location) = label(&place.kind);
    let mut move_names = Vec::new();
    let mut stay = Vec::new();
    let mut catalog = Value::Null;
    let mut failed = None;
    match outcome {
        Some(Ok(built)) => {
            for moved in &built.moved {
                move_names.push(clean(&moved.name));
            }
            for (name, reason) in &built.stayed {
                stay.push(json!({"name": clean(name), "reason": clean(reason)}));
            }
            if !built.moved.is_empty() {
                catalog = json!(built.catalog.to_string_lossy());
            }
        }
        Some(Err(reason)) => {
            failed = Some(clean(reason));
            for server in &place.servers {
                match &server.state {
                    State::Stay(why) => {
                        stay.push(json!({"name": clean(&server.name), "reason": clean(why)}));
                    }
                    State::Move { .. } => {
                        stay.push(json!({
                            "name": clean(&server.name),
                            "reason": "the new Brisk entry did not pass its test"
                        }));
                    }
                }
            }
        }
        None => {
            for server in &place.servers {
                match &server.state {
                    State::Move { .. } => move_names.push(clean(&server.name)),
                    State::Stay(reason) => {
                        stay.push(json!({"name": clean(&server.name), "reason": clean(reason)}));
                    }
                }
            }
        }
    }
    let mut row = json!({
        "client": client,
        "where": location,
        "blocked": place.blocked.as_deref().map(clean),
        "move": move_names,
        "stay": stay,
        "catalog": catalog,
    });
    if let Some(reason) = failed {
        row["failed"] = json!(reason);
    }
    row
}
fn print_text(w: &mut impl Write, places: &[Place]) -> Result<()> {
    for place in places {
        let (client, location) = label(&place.kind);
        writeln!(w, "{client}, {location}")?;
        if let Some(reason) = &place.blocked {
            writeln!(w, "Stays as it is: {}", clean(reason))?;
        }
        let movers: Vec<_> = place
            .servers
            .iter()
            .filter(|server| matches!(server.state, State::Move { .. }))
            .collect();
        if !movers.is_empty() {
            writeln!(w, "Can move")?;
            for server in movers {
                writeln!(w, "  {}", clean(&server.name))?;
            }
        }
        let stayers: Vec<_> = place
            .servers
            .iter()
            .filter_map(|server| match &server.state {
                State::Stay(reason) => Some((&server.name, reason)),
                State::Move { .. } => None,
            })
            .collect();
        if !stayers.is_empty() {
            writeln!(w, "Stays where it is")?;
            for (name, reason) in stayers {
                writeln!(w, "  {}: {}", clean(name), clean(reason))?;
            }
        }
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
    if opts.undo {
        writeln!(w, "This part is not finished yet.")?;
        return Ok(2);
    }
    let out = output::destination(opts.out.clone(), root)?;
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
    let mut outcomes: Vec<Option<std::result::Result<build::Built, String>>> = Vec::new();
    let mut started = 0usize;
    let mut failed = false;
    if opts.yes {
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
            let outcome = match guard::Rules::load(place, root) {
                Ok(rules) => match build::build(place, &rules, root, &out) {
                    Ok(Some(built)) => Ok(built),
                    Ok(None) => Ok(build::Built {
                        catalog: PathBuf::new(),
                        entry: Hidden::new(String::new()),
                        moved: vec![],
                        stayed: vec![],
                    }),
                    Err(e) => Err(e.message),
                },
                Err(reason) => Err(reason),
            };
            match &outcome {
                Ok(built) => started += built.moved.len(),
                Err(_) => failed = true,
            }
            outcomes.push(Some(outcome));
        }
    }
    if json {
        let rows: Vec<Value> = places
            .iter()
            .enumerate()
            .map(|(i, place)| place_json(place, outcomes.get(i).and_then(Option::as_ref)))
            .collect();
        writeln!(
            w,
            "{}",
            json!({"ok":true,"changed":false,"places":rows,"undo":null})
        )?;
    } else {
        if places.is_empty() {
            writeln!(w, "No tool servers found in Claude Code or Codex.")?;
        } else {
            print_text(w, &places)?;
        }
        if opts.yes {
            let plural = if started == 1 { "server" } else { "servers" };
            writeln!(w, "Started and listed the tools of {started} {plural}")?;
            for outcome in outcomes.iter().flatten() {
                match outcome {
                    Ok(built) => {
                        for (name, reason) in &built.stayed {
                            writeln!(w, "  {}: {}", clean(name), clean(reason))?;
                        }
                    }
                    Err(reason) => writeln!(w, "  {}", clean(reason))?,
                }
            }
            writeln!(w, "Nothing was changed yet.")?;
        } else {
            writeln!(w, "Nothing was changed.")?;
        }
    }
    Ok(if failed { 2 } else { 0 })
}
