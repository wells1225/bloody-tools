//! `bloody-tools switch` moves tool servers from client settings into Bloody Tools, and back.

mod build;
mod guard;
mod journal;
mod json_text;
mod places;
mod toml_text;
mod upgrade;

use super::{choose, clean, output};
use crate::{Error, Result, backends::hidden::Hidden};
use places::{Client, Kind, Place, State};
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    io::{self, IsTerminal, Write},
    path::{Path, PathBuf},
};

const GUIDE: &str = "bloody-tools switch [--keep NAME] [--only claude|codex] [--out DIR] [--yes] [--json]
bloody-tools switch --undo [--out DIR]
bloody-tools switch --upgrade

--upgrade copies 0.7.0 data and updates matching client entries with a private backup.

Show which tool servers can move into Bloody Tools and which stay, ask once, then move them.
With no terminal and no --yes, Bloody Tools shows the plan and changes nothing.
For Claude Code project servers, run bloody-tools --root DIR switch with the folder Claude Code saved.
--keep NAME leaves that server alone. Repeat it for more servers.
--only claude or --only codex handles one client only.
--yes answers yes without asking, for scripts.
--json prints the plan and result as JSON.
--out DIR keeps Bloody Tools' lists and the private copy there instead of in Bloody Tools' own folder.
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
                    let set = if flag == "--yes" {
                        &mut opts.yes
                    } else {
                        &mut opts.undo
                    };
                    if std::mem::replace(set, true) {
                        return Err(Error::invalid(format!("Repeated {flag}")));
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
        if opts.undo && (opts.yes || opts.only.is_some() || !opts.keep.is_empty()) {
            return Err(Error::invalid("Use --undo by itself or with --out"));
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

/// What a person sees about one place. The text and the JSON are both made from it.
struct Row {
    client: &'static str,
    location: &'static str,
    /// Why the whole place stays as it is.
    blocked: Option<String>,
    /// It was going to move, but something failed.
    failed: bool,
    /// Name, and whether the client will ask again before it uses the server.
    moves: Vec<(String, bool)>,
    /// Name and reason.
    stays: Vec<(String, String)>,
    catalog: Option<PathBuf>,
}

impl Row {
    fn new(place: &Place) -> Self {
        let (client, location) = label(&place.kind);
        Self {
            client,
            location,
            blocked: place.blocked.clone(),
            failed: false,
            moves: vec![],
            stays: vec![],
            catalog: None,
        }
    }

    fn plan(place: &Place) -> Self {
        let mut row = Self::new(place);
        for server in &place.servers {
            match &server.state {
                State::Move { .. } => row.moves.push((server.name.clone(), false)),
                State::Stay(reason) => row.stays.push((server.name.clone(), reason.clone())),
            }
        }
        row
    }

    fn json(&self) -> Value {
        let asks_again = self.moves.iter().filter(|(_, asks_again)| *asks_again);
        json!({
            "client": self.client,
            "where": self.location,
            "blocked": self.blocked.as_deref().map(clean),
            "failed": self.failed,
            "move": self.moves.iter().map(|(name, _)| clean(name)).collect::<Vec<_>>(),
            "stay": self.stays.iter()
                .map(|(name, reason)| json!({"name": clean(name), "reason": clean(reason)}))
                .collect::<Vec<_>>(),
            "asks_again": asks_again.map(|(name, _)| clean(name)).collect::<Vec<_>>(),
            "catalog": self.catalog.as_ref().map(|path| path.to_string_lossy()),
        })
    }

    fn print(&self, w: &mut impl Write, moves: &str) -> Result<()> {
        writeln!(w, "{}, {}", self.client, self.location)?;
        if let Some(reason) = &self.blocked {
            writeln!(w, "Stays as it is: {}", clean(reason))?;
        }
        if !self.moves.is_empty() {
            writeln!(w, "{moves}")?;
        }
        for (name, asks_again) in &self.moves {
            write!(w, "  {}", clean(name))?;
            if *asks_again {
                write!(w, " ({} will ask again before using it)", self.client)?;
            }
            writeln!(w)?;
        }
        if !self.stays.is_empty() {
            writeln!(w, "Stays where it is")?;
        }
        for (name, reason) in &self.stays {
            writeln!(w, "  {}: {}", clean(name), clean(reason))?;
        }
        Ok(writeln!(w)?)
    }
}

/// The change of one place, joined with the other place of the same file.
fn add_change(
    changes: &mut Vec<journal::FileChange>,
    place: Place,
    moved: &[build::Moved],
    entry: Hidden,
) {
    let slot = journal::Slot {
        kind: place.kind,
        removed: place
            .servers
            .into_iter()
            .filter(|server| moved.iter().any(|moved| moved.name == server.name))
            .map(|server| (server.name, server.raw))
            .collect(),
        bloody_tools_before: place.bloody_tools.map(|previous| previous.raw),
        bloody_tools_after: entry,
    };
    match changes.iter_mut().find(|change| change.file == place.file) {
        Some(change) => change.slots.push(slot),
        None => changes.push(journal::FileChange {
            file: place.file,
            slots: vec![slot],
        }),
    }
}

fn undo(out: &Path, json: bool, w: &mut impl Write) -> Result<u8> {
    let undone = journal::undo(out).map_err(|error| Error::new("switch", error.message))?;
    let found = undone.is_some();
    let undone = undone.unwrap_or_default();
    let restored: Vec<_> = undone.restored.iter().map(|name| clean(name)).collect();
    let clients: Vec<_> = undone.clients.into_iter().collect();
    let warning = undone.warning.as_deref().map(clean);
    if json {
        let left: Vec<_> = undone
            .left
            .iter()
            .map(|(name, reason)| json!({"name": clean(name), "reason": clean(reason)}))
            .collect();
        writeln!(
            w,
            "{}",
            json!({"ok":true,"changed":found,"restored":restored,"left":left,
                "exact":undone.exact || !found,"warning":warning})
        )?;
        return Ok(0);
    }
    if !found {
        writeln!(w, "There is no switch to undo.")?;
        return Ok(0);
    }
    if !restored.is_empty() {
        writeln!(w, "Put back: {}", restored.join(", "))?;
    }
    for (name, reason) in &undone.left {
        writeln!(w, "Left alone: {}: {}", clean(name), clean(reason))?;
    }
    if undone.exact {
        writeln!(w, "Your settings are exactly as they were before.")?;
    } else {
        writeln!(w, "Other changes to your settings were kept.")?;
    }
    if !clients.is_empty() {
        writeln!(w, "Restart {}.", clients.join(" and "))?;
    }
    if let Some(warning) = warning {
        writeln!(w, "{warning}")?;
    }
    Ok(0)
}

fn undo_command(out: Option<&Path>) -> Result<String> {
    let mut command = format!("{} switch --undo", output::shell_command()?);
    if let Some(out) = out {
        command.push_str(" --out ");
        command.push_str(&output::quote(output::path_arg(out)?));
    }
    Ok(command)
}

pub(crate) fn run(words: &[String], root: &Path, json: bool, w: &mut impl Write) -> Result<u8> {
    if words == ["--upgrade"] && !json {
        return upgrade::run(root, w);
    }
    let opts = Options::parse(words)?;
    let out = output::destination(opts.out.clone(), root)?;
    if opts.undo {
        return undo(&out, json, w);
    }
    let undo_command = undo_command(opts.out.as_ref().map(|_| out.as_path()))?;
    let can_ask = !json && io::stdin().is_terminal() && io::stdout().is_terminal();
    if journal::unfinished(&out)?.is_some() {
        if !json {
            writeln!(w, "An earlier switch stopped halfway.")?;
        }
        if !opts.yes && can_ask && choose::confirm(w, "Put everything back first?")? {
            return undo(&out, json, w);
        }
        if json {
            let undo = json!({"command": undo_command});
            writeln!(
                w,
                "{}",
                json!({"ok":!opts.yes,"changed":false,"unfinished":true,"undo":undo})
            )?;
        } else {
            writeln!(w, "To put everything back, run\n  {undo_command}")?;
        }
        return Ok(if opts.yes { 2 } else { 0 });
    }

    let selection = places::load(root, &out, opts.only, &opts.keep);
    let places = selection.places;
    let project_hint = selection.project_servers_elsewhere.then_some(
        "Claude Code saved project servers elsewhere. Run bloody-tools --root DIR switch with the project folder. In Git, try the main checkout.",
    );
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
    let print_json =
        |w: &mut dyn Write, ok: bool, rows: &[Row], applied: Option<&journal::Applied>| {
            let undo = applied.map(|applied| {
                json!({"command": undo_command, "private_copy": applied.folder.to_string_lossy()})
            });
            let warning = applied
                .and_then(|applied| applied.warning.as_deref())
                .or(project_hint);
            let places: Vec<_> = rows.iter().map(Row::json).collect();
            writeln!(
                w,
                "{}",
                json!({"ok":ok,"changed":applied.is_some(),"places":places,"undo":undo,
                "warning":warning.map(clean)})
            )
        };

    let mut rows: Vec<_> = places.iter().map(Row::plan).collect();
    if !json {
        for row in &rows {
            row.print(w, "Can move")?;
        }
        if let Some(hint) = project_hint {
            writeln!(w, "{hint}")?;
        } else if places.is_empty() {
            writeln!(w, "No tool servers found in Claude Code or Codex.")?;
        }
    }
    let count: usize = rows.iter().map(|row| row.moves.len()).sum();
    let question: String = match count {
        1 => "Move this server into Bloody Tools? Bloody Tools starts it in this folder, with its keys,".into(),
        _ => format!(
            "Move these {count} servers into Bloody Tools? Bloody Tools starts each one in this folder, with its keys,"
        ),
    };
    let question =
        format!("{question} to read its list of tools. Say yes only if you trust this folder.");
    if count == 0 || !(opts.yes || can_ask && choose::confirm(w, &question)?) {
        if json {
            print_json(w, true, &rows, None)?;
        } else {
            writeln!(w, "Nothing was changed.")?;
        }
        return Ok(0);
    }

    let mut changes = vec![];
    let mut pairs = vec![];
    for (place, row) in places.into_iter().zip(&mut rows) {
        if row.moves.is_empty() {
            continue;
        }
        let mut starting = |name: &str| {
            if !json {
                let _ = writeln!(w, "Starting {} ...", clean(name)).and_then(|()| w.flush());
            }
        };
        let built = guard::Rules::load(&place, root).and_then(|rules| {
            build::build(&place, &rules, root, &out, &mut starting).map_err(|error| error.message)
        });
        *row = Row::new(&place);
        match built {
            Ok(built) => {
                row.moves = built
                    .moved
                    .iter()
                    .map(|moved| (moved.name.clone(), moved.asks_again))
                    .collect();
                row.stays = built.stayed;
                if let Some(pair) = built.pair {
                    row.catalog = Some(pair.files.catalog.clone());
                    pairs.push(pair.files);
                    add_change(&mut changes, place, &built.moved, pair.entry);
                }
            }
            Err(reason) => {
                row.blocked = Some(reason);
                row.failed = true;
            }
        }
    }
    let applied = if changes.is_empty() {
        None
    } else {
        match journal::apply(&out, changes) {
            Ok(applied) => Some(applied),
            Err(error) => {
                let message = if error.code == "unfinished" {
                    // A settings file can still name the new lists, so they stay.
                    format!(
                        "{} To put everything back, run {undo_command}",
                        error.message
                    )
                } else {
                    pairs.iter().for_each(build::Files::delete);
                    format!("Nothing was moved. {}", error.message)
                };
                return Err(Error::new("switch", message));
            }
        }
    };

    let failed = rows.iter().any(|row| row.failed);
    let exit = if failed { 2 } else { 0 };
    if json {
        print_json(w, !failed, &rows, applied.as_ref())?;
        return Ok(exit);
    }
    writeln!(w)?;
    for row in &rows {
        row.print(w, "Moved into Bloody Tools")?;
    }
    let Some(applied) = applied else {
        writeln!(w, "Nothing was changed.")?;
        return Ok(exit);
    };
    let clients: BTreeSet<_> = rows
        .iter()
        .filter(|row| row.catalog.is_some())
        .map(|row| row.client)
        .collect();
    let clients: Vec<_> = clients.into_iter().collect();
    writeln!(w, "Restart {}.", clients.join(" and "))?;
    writeln!(w, "To undo, run\n  {undo_command}")?;
    writeln!(
        w,
        "The private copy is in {}. It contains keys. Delete it when you no longer need to undo.",
        clean(&applied.folder.to_string_lossy())
    )?;
    if let Some(warning) = &applied.warning {
        writeln!(w, "{}", clean(warning))?;
    }
    Ok(exit)
}
