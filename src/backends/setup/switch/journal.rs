//! Changes the settings files, keeps a private copy and undoes a switch.
use super::{super::sources, places::Kind};
use crate::{
    Error, Result,
    backends::hidden::Hidden,
    change,
    workspace::{is_link, limited, regular, text},
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeSet,
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
};

const MAX_SETTINGS: usize = 8 * 1024 * 1024;

/// The planned change of one place.
pub(super) struct Slot {
    pub kind: Kind,
    /// Name and raw text of every entry to take out.
    pub removed: Vec<(String, Hidden)>,
    pub bloody_tools_before: Option<Hidden>,
    pub bloody_tools_after: Hidden,
}

/// Both Claude Code places share one file.
pub(super) struct FileChange {
    pub file: PathBuf,
    pub slots: Vec<Slot>,
}

pub(super) struct Applied {
    pub folder: PathBuf,
    /// Something to tell the person, although every file was changed.
    pub warning: Option<String>,
}

#[derive(Default)]
pub(super) struct Undone {
    pub restored: Vec<String>,
    /// The clients whose settings changed.
    pub clients: BTreeSet<&'static str>,
    /// Name and reason.
    pub left: Vec<(String, String)>,
    /// Every file is byte for byte what it was before the switch.
    pub exact: bool,
    pub warning: Option<String>,
}

#[derive(Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum State {
    Prepared,
    Applied,
    Undone,
}

#[derive(Serialize, Deserialize)]
struct SlotRecord {
    kind: String,
    project: Option<String>,
    removed: Vec<String>,
    entry: String,
    entry_after: String,
}

#[derive(Serialize, Deserialize)]
struct FileRecord {
    path: String,
    copy: String,
    before: String,
    after: String,
    slots: Vec<SlotRecord>,
}

#[derive(Serialize, Deserialize)]
struct Journal {
    version: u32,
    state: State,
    files: Vec<FileRecord>,
}

fn sha(data: &str) -> String {
    format!("{:x}", Sha256::digest(data.as_bytes()))
}

/// What an entry says, without its layout. Clients save their settings in a layout of their own.
fn meaning(kind: &Kind, entry: &Hidden) -> Hidden {
    let text = entry.expose();
    let value = match kind {
        Kind::Codex => toml::from_str::<toml::Table>(text)
            .ok()
            .and_then(|table| serde_json::to_value(table).ok()),
        _ => serde_json::from_str::<serde_json::Value>(text).ok(),
    };
    Hidden::new(value.map_or_else(|| text.to_owned(), |value| value.to_string()))
}

fn same(kind: &Kind, left: &Hidden, right: &Hidden) -> bool {
    meaning(kind, left).same(&meaning(kind, right))
}

fn settings_changed() -> Error {
    Error::new(
        "conflict",
        "Your settings changed while Bloody Tools was working. Run the command again.",
    )
}

fn edit_error(why: &str) -> Error {
    Error::invalid(format!(
        "Bloody Tools could not edit the settings because {why}."
    ))
}

fn record_error(dir: &Path) -> Error {
    Error::new(
        "invalid_argument",
        format!("The switch record in {} cannot be read", dir.display()),
    )
}

fn resolve(path: &Path) -> Result<PathBuf> {
    if is_link(&fs::symlink_metadata(path)?) {
        Ok(fs::canonicalize(path)?)
    } else {
        Ok(path.to_path_buf())
    }
}

fn read_text(path: &Path) -> Result<String> {
    let data = limited(regular(path)?, MAX_SETTINGS)?;
    Ok(text(&data)?.to_owned())
}

fn read_optional(path: &Path) -> Result<Option<String>> {
    match read_text(path) {
        Ok(text) => Ok(Some(text)),
        Err(e) if e.code == "not_found" => Ok(None),
        Err(e) => Err(e),
    }
}

#[cfg(unix)]
fn create_private(path: &Path) -> Result<fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    let file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)?;
    Ok(file)
}

#[cfg(windows)]
fn create_private(path: &Path) -> Result<fs::File> {
    Ok(change::private_file(path)?)
}

fn write_private_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    let tmp = path.with_extension("tmp");
    let _ = fs::remove_file(&tmp);
    let written = (|| -> Result<()> {
        let mut file = create_private(&tmp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&tmp, path)?;
        Ok(())
    })();
    if written.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    written
}

fn new_folder(out: &Path) -> Result<PathBuf> {
    crate::backends::setup::output::private_folder(out)?;
    let next = folders(out)?.last().map(|(n, _)| n + 1).unwrap_or(1);
    let dir = out.join(format!("switch-{next}"));
    #[cfg(windows)]
    change::private_dir(&dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        fs::DirBuilder::new().mode(0o700).create(&dir)?;
    }
    Ok(dir)
}

fn folders(out: &Path) -> Result<Vec<(u64, PathBuf)>> {
    let list = match fs::read_dir(out) {
        Ok(list) => list,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(vec![]),
        Err(e) => return Err(e.into()),
    };
    let mut found = Vec::new();
    for entry in list {
        let entry = entry?;
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        let Some(rest) = name.strip_prefix("switch-") else {
            continue;
        };
        if rest.is_empty() || !rest.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        let Ok(n) = rest.parse::<u64>() else { continue };
        if entry.file_type()?.is_dir() {
            found.push((n, entry.path()));
        }
    }
    found.sort_by_key(|(n, _)| *n);
    Ok(found)
}

fn slot_kind(rec: &SlotRecord) -> Result<Kind> {
    match (rec.kind.as_str(), &rec.project) {
        ("claude-user", _) => Ok(Kind::ClaudeUser),
        ("claude-project", Some(project)) => Ok(Kind::ClaudeProject(project.clone())),
        ("codex", _) => Ok(Kind::Codex),
        _ => Err(Error::invalid("unknown settings place")),
    }
}

fn slot_record(slot: &Slot) -> SlotRecord {
    let (kind, project) = match &slot.kind {
        Kind::ClaudeUser => ("claude-user", None),
        Kind::ClaudeProject(p) => ("claude-project", Some(p.clone())),
        Kind::Codex => ("codex", None),
    };
    SlotRecord {
        kind: kind.into(),
        project,
        removed: slot.removed.iter().map(|(n, _)| n.clone()).collect(),
        entry: slot.kind.entry_name().into(),
        entry_after: sha(meaning(&slot.kind, &slot.bloody_tools_after).expose()),
    }
}

fn copy_name(index: usize) -> String {
    format!("file-{}", index + 1)
}

/// A folder without a record belongs to a switch that stopped before it changed anything.
fn load_journal(dir: &Path) -> Result<Option<Journal>> {
    let data = match fs::read(dir.join("journal.json")) {
        Ok(data) => data,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(record_error(dir)),
    };
    let journal: Journal = serde_json::from_slice(&data).map_err(|_| record_error(dir))?;
    if journal.version != 1
        || journal.files.iter().enumerate().any(|(index, f)| {
            f.copy != copy_name(index)
                || f.slots.is_empty()
                || f.slots.iter().any(|s| slot_kind(s).is_err())
        })
    {
        return Err(record_error(dir));
    }
    Ok(Some(journal))
}

fn write_journal(dir: &Path, journal: &Journal) -> Result<()> {
    let bytes = serde_json::to_vec_pretty(journal)
        .map_err(|_| Error::invalid("Cannot write the switch record"))?;
    write_private_atomic(&dir.join("journal.json"), &bytes)
}

fn check_slot(slot: &Slot, text: &str) -> Result<()> {
    let listed = super::entries(&slot.kind, text).map_err(|_| settings_changed())?;
    for (name, raw) in &slot.removed {
        match listed.iter().find(|(n, _)| n == name) {
            Some((_, found)) if same(&slot.kind, found, raw) => {}
            _ => return Err(settings_changed()),
        }
    }
    let existing = listed.iter().find(|(n, _)| n == slot.kind.entry_name());
    match (&slot.bloody_tools_before, existing) {
        (Some(before), Some((_, found))) if same(&slot.kind, found, before) => Ok(()),
        (None, None) => Ok(()),
        _ => Err(settings_changed()),
    }
}

fn edit_slot(slot: &Slot, text: &str) -> Result<String> {
    let remove: Vec<&str> = slot.removed.iter().map(|(n, _)| n.as_str()).collect();
    let entry = slot.kind.entry_name();
    let edit = super::Edit {
        remove,
        put: vec![(entry, &slot.bloody_tools_after)],
    };
    super::edit(&slot.kind, text, &edit).map_err(edit_error)
}

fn verify_after(slot: &Slot, text: &str) -> Result<()> {
    let listed = super::entries(&slot.kind, text).map_err(|_| settings_changed())?;
    for (name, _) in &slot.removed {
        if listed.iter().any(|(n, _)| n == name) {
            return Err(settings_changed());
        }
    }
    match listed.iter().find(|(n, _)| n == slot.kind.entry_name()) {
        Some((_, found)) if same(&slot.kind, found, &slot.bloody_tools_after) => Ok(()),
        _ => Err(settings_changed()),
    }
}

/// Some errors of `change::replace` come after the file was changed, so the file decides.
fn replace(path: &Path, original: &str, new: &str, warning: &mut Option<String>) -> Result<()> {
    let Err(e) = change::replace(path, original, new, MAX_SETTINGS) else {
        return Ok(());
    };
    if read_text(path).is_ok_and(|now| now == new) {
        *warning = Some(e.message);
        return Ok(());
    }
    Err(e)
}

fn try_file(
    dir: &Path,
    index: usize,
    change: &FileChange,
    journal: &mut Journal,
    touched: &mut bool,
    warning: &mut Option<String>,
    pause: &mut impl FnMut(&Path),
) -> Result<()> {
    let path = resolve(&change.file)?;
    let original = read_text(&path)?;
    for slot in &change.slots {
        check_slot(slot, &original)?;
    }
    let mut updated = original.clone();
    for slot in &change.slots {
        updated = edit_slot(slot, &updated)?;
    }
    let copy = copy_name(index);
    write_private_atomic(&dir.join(&copy), original.as_bytes())?;
    let record = FileRecord {
        path: path
            .to_str()
            .ok_or_else(|| Error::invalid("Settings file path is not UTF-8"))?
            .to_owned(),
        copy,
        before: sha(&original),
        after: sha(&updated),
        slots: change.slots.iter().map(slot_record).collect(),
    };
    if journal.files.len() == index {
        journal.files.push(record);
    } else {
        journal.files[index] = record;
    }
    write_journal(dir, journal)?;
    pause(&path);
    *touched = true;
    if let Err(e) = replace(&path, &original, &updated, warning) {
        if e.code == "conflict" {
            *touched = false;
        }
        return Err(e);
    }
    let written = read_text(&path)?;
    for slot in &change.slots {
        verify_after(slot, &written)?;
    }
    Ok(())
}

fn find<'a>(entries: &'a [(String, Hidden)], name: &str) -> Option<&'a Hidden> {
    entries
        .iter()
        .find(|(entry, _)| entry == name)
        .map(|(_, raw)| raw)
}

type PutBack = (Vec<String>, Vec<(String, String)>, BTreeSet<&'static str>);

fn undo_file(dir: &Path, rec: &FileRecord, warning: &mut Option<String>) -> Result<PutBack> {
    let path = PathBuf::from(&rec.path);
    let mut attempts = 0;
    loop {
        attempts += 1;
        match undo_file_once(dir, &path, rec, warning) {
            Ok(result) => return Ok(result),
            Err(e) if e.code == "conflict" && attempts < 3 => continue,
            Err(e) if e.code == "conflict" => return Err(settings_changed()),
            Err(e) => return Err(e),
        }
    }
}

fn undo_file_once(
    dir: &Path,
    path: &Path,
    rec: &FileRecord,
    warning: &mut Option<String>,
) -> Result<PutBack> {
    let mut restored = Vec::new();
    let mut left = Vec::new();
    let mut clients = BTreeSet::new();
    let Some(current) = read_optional(path)? else {
        for rec_slot in &rec.slots {
            for name in &rec_slot.removed {
                left.push((name.clone(), "the settings file is gone".into()));
            }
        }
        return Ok((restored, left, clients));
    };
    let digest = sha(&current);
    if digest == rec.before {
        return Ok((restored, left, clients));
    }
    let copy = read_text(&dir.join(&rec.copy))?;
    if sha(&copy) != rec.before {
        return Err(Error::new(
            "corrupt",
            "The private copy does not match the switch record. The settings were left as they are.",
        ));
    }
    if digest == rec.after {
        replace(path, &current, &copy, warning)?;
        for rec_slot in &rec.slots {
            clients.insert(super::label(&slot_kind(rec_slot)?).0);
            for name in &rec_slot.removed {
                if !restored.contains(name) {
                    restored.push(name.clone());
                }
            }
        }
        return Ok((restored, left, clients));
    }
    let mut updated = current.clone();
    for rec_slot in &rec.slots {
        let kind = slot_kind(rec_slot)?;
        if let Kind::ClaudeProject(project) = &kind
            && !super::json_text::has_project(&updated, project).map_err(edit_error)?
        {
            for name in &rec_slot.removed {
                left.push((name.clone(), "its project entry is gone".into()));
            }
            continue;
        }
        let old = super::entries(&kind, &copy)
            .map_err(|_| Error::invalid("The private copy cannot be read"))?;
        let now = super::entries(&kind, &updated).map_err(edit_error)?;
        let entry = rec_slot.entry.as_str();
        let old_entry = find(&old, entry);
        let mut remove: Vec<&str> = Vec::new();
        let mut put: Vec<(&str, &Hidden)> = Vec::new();
        match (find(&now, entry), old_entry) {
            (Some(raw), _) if sha(meaning(&kind, raw).expose()) != rec_slot.entry_after => {
                // The file may still be as it was before the switch.
                if !old_entry.is_some_and(|old| same(&kind, raw, old)) {
                    left.push((entry.to_owned(), "you changed it".into()));
                }
            }
            (_, Some(old)) => put.push((entry, old)),
            (Some(_), None) => remove.push(entry),
            (None, None) => {}
        }
        for name in &rec_slot.removed {
            let old =
                find(&old, name).ok_or_else(|| Error::invalid("The private copy is incomplete"))?;
            match find(&now, name) {
                None => {
                    put.push((name, old));
                    if !restored.contains(name) {
                        restored.push(name.clone());
                    }
                }
                Some(raw) if same(&kind, raw, old) => {}
                Some(_) => left.push((name.clone(), "it is there with other settings".into())),
            }
        }
        if !remove.is_empty() || !put.is_empty() {
            clients.insert(super::label(&kind).0);
            updated =
                super::edit(&kind, &updated, &super::Edit { remove, put }).map_err(edit_error)?;
        }
    }
    if updated != current {
        replace(path, &current, &updated, warning)?;
    }
    Ok((restored, left, clients))
}

/// Changes every file or none. The error code `unfinished` means that some file is still changed.
pub(super) fn apply(out: &Path, changes: Vec<FileChange>) -> Result<Applied> {
    apply_with(out, changes, &mut |_| ())
}

fn apply_with(
    out: &Path,
    changes: Vec<FileChange>,
    pause: &mut impl FnMut(&Path),
) -> Result<Applied> {
    if changes.is_empty() {
        return Err(Error::invalid("There is nothing to change"));
    }
    let dir = new_folder(out)?;
    let mut journal = Journal {
        version: 1,
        state: State::Prepared,
        files: Vec::new(),
    };
    write_journal(&dir, &journal)?;
    let mut warning = None;
    let mut touched = vec![false; changes.len()];
    for (index, change) in changes.iter().enumerate() {
        let mut attempts = 0;
        let outcome = loop {
            attempts += 1;
            match try_file(
                &dir,
                index,
                change,
                &mut journal,
                &mut touched[index],
                &mut warning,
                pause,
            ) {
                Ok(()) => break Ok(()),
                Err(e) if e.code == "conflict" && attempts < 3 => continue,
                Err(e) if e.code == "conflict" => break Err(settings_changed()),
                Err(e) => break Err(e),
            }
        };
        if let Err(mut first) = outcome {
            if let Some(message) = &warning {
                first.message = format!("{} {}", first.message, message);
            }
            return Err(rollback(&dir, &mut journal, &touched, first));
        }
    }
    journal.state = State::Applied;
    if let Err(error) = write_journal(&dir, &journal) {
        return Err(rollback(&dir, &mut journal, &touched, error));
    }
    Ok(Applied {
        folder: dir,
        warning,
    })
}

/// Puts the changed files back. Returns the error to report.
fn rollback(dir: &Path, journal: &mut Journal, touched: &[bool], first: Error) -> Error {
    let mut stuck = None;
    for (index, rec) in journal.files.iter().enumerate().rev() {
        if !touched[index] {
            continue;
        }
        let is_entry = |name: &str| rec.slots.iter().any(|slot| slot.entry == name);
        match undo_file(dir, rec, &mut None) {
            // An edited Bloody Tools entry can still name the new lists.
            Ok((_, left, _)) if left.iter().any(|(name, _)| is_entry(name)) => {
                stuck = Some((&rec.path, settings_changed()));
            }
            Ok(_) => {}
            Err(error) => stuck = Some((&rec.path, error)),
        }
    }
    if let Some((path, error)) = stuck {
        return Error::new(
            "unfinished",
            format!(
                "The switch stopped and could not put back {path}. The private folder {} still holds what is needed to undo it. {}",
                dir.display(),
                error.message
            ),
        );
    }
    journal.state = State::Undone;
    let _ = write_journal(dir, journal);
    first
}

/// A record can only lead to the settings that Claude Code and Codex use now.
fn in_use(rec: &FileRecord) -> bool {
    !rec.slots.is_empty()
        && rec.slots.iter().all(|slot| {
            let now = match slot.kind.as_str() {
                "codex" => sources::codex_path(),
                _ => sources::claude_path(),
            };
            now.is_some_and(|now| {
                now == Path::new(&rec.path)
                    || same_file::is_same_file(now, &rec.path).unwrap_or(false)
            })
        })
}

/// Undoes the newest switch that is not undone. Returns `None` when there is none.
pub(super) fn undo(out: &Path) -> Result<Option<Undone>> {
    undo_where(out, in_use)
}

fn undo_where(out: &Path, allowed: fn(&FileRecord) -> bool) -> Result<Option<Undone>> {
    let mut chosen = None;
    for (_, dir) in folders(out)?.into_iter().rev() {
        if let Some(journal) = load_journal(&dir)?
            && journal.state != State::Undone
        {
            chosen = Some((dir, journal));
            break;
        }
    }
    let Some((dir, mut journal)) = chosen else {
        return Ok(None);
    };
    if let Some(rec) = journal.files.iter().find(|rec| !allowed(rec)) {
        return Err(Error::invalid(format!(
            "That switch changed {}, which is not the settings file in use now. If you had set CLAUDE_CONFIG_DIR or CODEX_HOME, set it again and undo once more.",
            super::clean(&rec.path)
        )));
    }
    let mut undone = Undone::default();
    for rec in &journal.files {
        let path = Path::new(&rec.path);
        if let Some(current) = read_optional(path)?
            && sha(&current) != rec.before
        {
            let copy = read_text(&dir.join(&rec.copy))?;
            if sha(&copy) != rec.before {
                return Err(Error::new(
                    "corrupt",
                    "The private copy does not match the switch record. The settings were left as they are.",
                ));
            }
        }
    }
    for rec in &journal.files {
        let (restored, left, clients) = undo_file(&dir, rec, &mut undone.warning)?;
        undone.clients.extend(clients);
        for name in restored {
            if !undone.restored.contains(&name) {
                undone.restored.push(name);
            }
        }
        undone.left.extend(left);
    }
    undone.exact = journal
        .files
        .iter()
        .all(|rec| read_text(Path::new(&rec.path)).is_ok_and(|text| sha(&text) == rec.before));
    journal.state = State::Undone;
    write_journal(&dir, &journal)?;
    Ok(Some(undone))
}

/// The private folder of a switch that stopped halfway.
pub(super) fn unfinished(out: &Path) -> Result<Option<PathBuf>> {
    let mut newest_prepared = None;
    let mut newest_applied = None;
    for (n, dir) in folders(out)? {
        match load_journal(&dir)?.map(|journal| journal.state) {
            Some(State::Prepared) => newest_prepared = Some((n, dir)),
            Some(State::Applied) => newest_applied = Some(n),
            Some(State::Undone) | None => {}
        }
    }
    Ok(match newest_prepared {
        Some((n, dir)) if newest_applied.is_none_or(|a| n > a) => Some(dir),
        _ => None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn undo(out: &Path) -> Result<Option<Undone>> {
        undo_where(out, |_| true)
    }

    const CLAUDE: &str = "{\n  \"mcpServers\": {\n    \"github\": {\"command\":\"npx\",\"env\":{\"API_KEY\":\"SENTINEL-github\"}},\n    \"linear\": {\"command\":\"npx\",\"env\":{\"API_KEY\":\"SENTINEL-linear\"}}\n  },\n  \"projects\": {\n    \"P\": {\n      \"mcpServers\": {\n        \"pj\": {\"command\":\"npx\",\"env\":{\"API_KEY\":\"SENTINEL-pj\"}}\n      }\n    }\n  },\n  \"numStartups\": 1\n}\n";
    const CODEX: &str = "model = \"m\"\n\n[mcp_servers.docs]\ncommand = \"npx\"\nenv = { API_KEY = \"SENTINEL-docs\" }\n";

    fn take(listed: &mut Vec<(String, Hidden)>, name: &str) -> Hidden {
        let i = listed.iter().position(|(n, _)| n == name).expect("entry");
        listed.remove(i).1
    }

    fn slot(kind: &Kind, text: &str, remove: &[&str], after: &Hidden) -> Slot {
        let mut listed = super::super::entries(kind, text).unwrap();
        let removed = remove
            .iter()
            .map(|n| ((*n).to_string(), take(&mut listed, n)))
            .collect();
        let bloody_tools_before = listed
            .iter()
            .position(|(n, _)| n == kind.entry_name())
            .map(|i| listed.remove(i).1);
        Slot {
            kind: kind.clone(),
            removed,
            bloody_tools_before,
            bloody_tools_after: Hidden::new(after.expose().to_owned()),
        }
    }

    fn after(kind: &Kind) -> Hidden {
        match kind {
            Kind::Codex => Hidden::new("command = \"bloody-tools\"\n".into()),
            _ => Hidden::new("{\"command\":\"bloody-tools\"}".into()),
        }
    }

    fn setup(dir: &Path) -> (PathBuf, PathBuf) {
        let claude = dir.join("claude.json");
        let codex = dir.join("config.toml");
        fs::write(&claude, CLAUDE).unwrap();
        fs::write(&codex, CODEX).unwrap();
        (claude, codex)
    }

    fn changes(claude: &Path, codex: &Path) -> Vec<FileChange> {
        let user = Kind::ClaudeUser;
        let project = Kind::ClaudeProject("P".into());
        let codex_kind = Kind::Codex;
        vec![
            FileChange {
                file: claude.to_path_buf(),
                slots: vec![
                    slot(&user, CLAUDE, &["github", "linear"], &after(&user)),
                    slot(&project, CLAUDE, &["pj"], &after(&project)),
                ],
            },
            FileChange {
                file: codex.to_path_buf(),
                slots: vec![slot(&codex_kind, CODEX, &["docs"], &after(&codex_kind))],
            },
        ]
    }

    fn names(kind: &Kind, text: &str) -> Vec<String> {
        super::super::entries(kind, text)
            .unwrap()
            .into_iter()
            .map(|(n, _)| n)
            .collect()
    }

    #[test]
    fn one_switch_and_undo_restores_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let (claude, codex) = setup(dir.path());
        let out = dir.path().join("private");
        let folder = apply(&out, changes(&claude, &codex)).unwrap().folder;
        assert!(folder.starts_with(&out));
        let text = fs::read_to_string(&claude).unwrap();
        assert_eq!(names(&Kind::ClaudeUser, &text), vec!["bloody-tools"]);
        assert_eq!(
            names(&Kind::ClaudeProject("P".into()), &text),
            vec!["bloody-tools-project"]
        );
        let ct = fs::read_to_string(&codex).unwrap();
        assert_eq!(names(&Kind::Codex, &ct), vec!["bloody-tools"]);
        let undone = undo(&out).unwrap().unwrap();
        for name in ["github", "linear", "pj", "docs"] {
            assert!(undone.restored.contains(&name.to_string()));
        }
        assert!(undone.left.is_empty(), "nothing left");
        assert!(undone.exact);
        assert!(
            fs::read(&claude).unwrap() == CLAUDE.as_bytes(),
            "claude differs"
        );
        assert!(
            fs::read(&codex).unwrap() == CODEX.as_bytes(),
            "codex differs"
        );
        assert!(undo(&out).unwrap().is_none());
    }

    #[test]
    fn an_unsupported_edit_is_not_a_concurrent_save() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let original = "mcp_servers.bloody-tools.command = 'bloody-tools'\n[mcp_servers.docs]\ncommand = 'docs'\n";
        fs::write(&path, original).unwrap();
        let kind = Kind::Codex;
        let change = FileChange {
            file: path.clone(),
            slots: vec![slot(&kind, original, &["docs"], &after(&kind))],
        };
        let error = apply(&dir.path().join("private"), vec![change])
            .err()
            .unwrap();
        assert_ne!(error.code, "conflict");
        assert!(error.message.contains("cannot be edited exactly"));
        assert_eq!(fs::read_to_string(path).unwrap(), original);
    }

    #[test]
    fn client_saves_in_between() {
        let dir = tempfile::tempdir().unwrap();
        let (claude, codex) = setup(dir.path());
        let out = dir.path().join("private");
        let mut calls = 0;
        apply_with(&out, changes(&claude, &codex), &mut |path| {
            calls += 1;
            if calls == 1 {
                let text = fs::read_to_string(path).unwrap();
                let saved = text.replace("\"numStartups\": 1", "\"numStartups\": 2");
                fs::write(path, saved).unwrap();
            }
        })
        .unwrap();
        let text = fs::read_to_string(&claude).unwrap();
        assert!(text.contains("\"numStartups\": 2"));
        assert_eq!(names(&Kind::ClaudeUser, &text), vec!["bloody-tools"]);
        let undone = undo(&out).unwrap().unwrap();
        assert!(undone.exact);
        let restored = fs::read_to_string(&claude).unwrap();
        assert!(restored.contains("\"numStartups\": 2"));
        assert!(restored.contains("SENTINEL-github"));
    }

    #[test]
    fn changed_server_stops_the_switch() {
        let dir = tempfile::tempdir().unwrap();
        let (claude, codex) = setup(dir.path());
        let out = dir.path().join("private");
        let result = apply_with(&out, changes(&claude, &codex), &mut |path| {
            let text = fs::read_to_string(path).unwrap();
            let saved = text.replace("SENTINEL-github", "SENTINEL-github-2");
            fs::write(path, saved).unwrap();
        });
        let error = result.err().unwrap();
        assert_eq!(error.code, "conflict");
        assert!(error.message.starts_with("Your settings changed"));
        let left = fs::read_to_string(&claude).unwrap();
        assert!(left.contains("SENTINEL-github-2"));
        assert!(
            fs::read(&codex).unwrap() == CODEX.as_bytes(),
            "codex differs"
        );
    }

    #[test]
    fn three_saves_stop_the_switch() {
        let dir = tempfile::tempdir().unwrap();
        let (claude, codex) = setup(dir.path());
        let out = dir.path().join("private");
        let mut calls = 0;
        let result = apply_with(&out, changes(&claude, &codex), &mut |path| {
            calls += 1;
            let mut text = fs::read_to_string(path).unwrap();
            text.push('\n');
            fs::write(path, text).unwrap();
        });
        let error = result.err().unwrap();
        assert_eq!(error.code, "conflict");
        assert!(error.message.starts_with("Your settings changed"));
        assert_eq!(calls, 3);
        assert!(
            fs::read(&codex).unwrap() == CODEX.as_bytes(),
            "codex differs"
        );
        let claude_now = fs::read_to_string(&claude).unwrap();
        assert_eq!(claude_now, format!("{CLAUDE}\n\n\n"));
    }

    #[test]
    fn undo_after_the_client_saved() {
        let dir = tempfile::tempdir().unwrap();
        let (claude, codex) = setup(dir.path());
        let out = dir.path().join("private");
        apply(&out, changes(&claude, &codex)).unwrap();
        let text = fs::read_to_string(&claude).unwrap();
        let mut saved = text.replace("\"numStartups\": 1", "\"numStartups\": 1,\n  \"newKey\": 1");
        let extra = "\"mcpServers\": {\n    \"extra\": {\"command\":\"x\"},";
        saved = saved.replacen("\"mcpServers\": {", extra, 1);
        fs::write(&claude, saved).unwrap();
        let undone = undo(&out).unwrap().unwrap();
        assert!(!undone.exact);
        assert!(undone.left.is_empty(), "nothing left");
        let now = fs::read_to_string(&claude).unwrap();
        assert!(now.contains("\"newKey\": 1"));
        assert!(now.contains("SENTINEL-github"));
        let mut user = names(&Kind::ClaudeUser, &now);
        user.sort();
        assert_eq!(user, vec!["extra", "github", "linear"]);
        let mut project = names(&Kind::ClaudeProject("P".into()), &now);
        project.sort();
        assert_eq!(project, vec!["pj"]);
        assert!(
            fs::read(&codex).unwrap() == CODEX.as_bytes(),
            "codex differs"
        );
    }

    #[test]
    fn a_client_may_save_in_its_own_layout() {
        let dir = tempfile::tempdir().unwrap();
        let (claude, codex) = setup(dir.path());
        let out = dir.path().join("private");
        let relayout = |path: &Path| {
            let text = fs::read_to_string(path).unwrap();
            let saved = if path == claude {
                let value: serde_json::Value = serde_json::from_str(&text).unwrap();
                serde_json::to_string_pretty(&value).unwrap()
            } else {
                text.replace(" = ", "=")
            };
            fs::write(path, saved).unwrap();
        };
        let mut seen = Vec::new();
        apply_with(&out, changes(&claude, &codex), &mut |path| {
            if !seen.contains(&path.to_path_buf()) {
                seen.push(path.to_path_buf());
                relayout(path);
            }
        })
        .unwrap();
        relayout(&claude);
        relayout(&codex);
        let undone = undo(&out).unwrap().unwrap();
        assert!(undone.left.is_empty(), "nothing left");
        let now = fs::read_to_string(&claude).unwrap();
        let mut user = names(&Kind::ClaudeUser, &now);
        user.sort();
        assert_eq!(user, vec!["github", "linear"]);
        assert_eq!(names(&Kind::ClaudeProject("P".into()), &now), vec!["pj"]);
        let now = fs::read_to_string(&codex).unwrap();
        assert_eq!(names(&Kind::Codex, &now), vec!["docs"]);
    }

    #[test]
    fn a_folder_without_a_record_is_not_a_switch() {
        let dir = tempfile::tempdir().unwrap();
        let (claude, codex) = setup(dir.path());
        let out = dir.path().join("private");
        fs::create_dir_all(out.join("switch-1")).unwrap();
        assert!(unfinished(&out).unwrap().is_none());
        assert!(undo(&out).unwrap().is_none());
        let folder = apply(&out, changes(&claude, &codex)).unwrap().folder;
        assert!(folder.ends_with("switch-2"));
        assert!(undo(&out).unwrap().unwrap().exact);
    }

    #[test]
    fn undo_leaves_user_changes() {
        let dir = tempfile::tempdir().unwrap();
        let (claude, codex) = setup(dir.path());
        let out = dir.path().join("private");
        apply(&out, changes(&claude, &codex)).unwrap();
        let text = fs::read_to_string(&claude).unwrap();
        let mut edited = text.replace(
            "\"bloody-tools\": {\"command\":\"bloody-tools\"}",
            "\"bloody-tools\": {\"command\":\"bloody-tools-edited\"}",
        );
        edited = edited.replacen(
            "\"mcpServers\": {",
            "\"mcpServers\": {\n    \"github\": {\"command\":\"npx\",\"env\":{\"API_KEY\":\"SENTINEL-new\"}},",
            1,
        );
        fs::write(&claude, edited).unwrap();
        let undone = undo(&out).unwrap().unwrap();
        assert!(!undone.exact);
        assert!(
            undone
                .left
                .contains(&("github".into(), "it is there with other settings".into()))
        );
        assert!(
            undone
                .left
                .contains(&("bloody-tools".into(), "you changed it".into()))
        );
        assert!(undone.restored.contains(&"linear".to_string()));
        assert!(undone.restored.contains(&"pj".to_string()));
        let now = fs::read_to_string(&claude).unwrap();
        assert!(now.contains("bloody-tools-edited"));
        assert!(now.contains("SENTINEL-linear"));
        let mut user = names(&Kind::ClaudeUser, &now);
        user.sort();
        assert_eq!(user, vec!["bloody-tools", "github", "linear"]);
        assert_eq!(names(&Kind::ClaudeProject("P".into()), &now), vec!["pj"]);
    }

    #[test]
    fn second_file_fails_first_goes_back() {
        let dir = tempfile::tempdir().unwrap();
        let (claude, codex) = setup(dir.path());
        let out = dir.path().join("private");
        let codex_path = codex.clone();
        let result = apply_with(&out, changes(&claude, &codex), &mut |path| {
            if path == codex_path {
                let text = fs::read_to_string(path).unwrap();
                let saved = text.replace("SENTINEL-docs", "SENTINEL-docs-2");
                fs::write(path, saved).unwrap();
            }
        });
        let error = result.err().unwrap();
        assert_eq!(error.code, "conflict");
        assert!(error.message.starts_with("Your settings changed"));
        assert!(
            fs::read(&claude).unwrap() == CLAUDE.as_bytes(),
            "claude differs"
        );
        let ct = fs::read_to_string(&codex).unwrap();
        assert!(ct.contains("SENTINEL-docs-2"));
    }

    #[test]
    fn put_back_keeps_a_new_save() {
        let dir = tempfile::tempdir().unwrap();
        let (claude, codex) = setup(dir.path());
        let out = dir.path().join("private");
        let codex_path = codex.clone();
        let claude_path = claude.clone();
        let mut broke = false;
        let result = apply_with(&out, changes(&claude, &codex), &mut |path| {
            if path == codex_path && !broke {
                broke = true;
                let text = fs::read_to_string(path).unwrap();
                let saved = text.replace("SENTINEL-docs", "SENTINEL-docs-2");
                fs::write(path, saved).unwrap();
                let text = fs::read_to_string(&claude_path).unwrap();
                let saved = text.replace("\"numStartups\": 1", "\"numStartups\": 2");
                fs::write(&claude_path, saved).unwrap();
            }
        });
        assert!(result.is_err());
        let now = fs::read_to_string(&claude).unwrap();
        assert!(now.contains("\"numStartups\": 2"));
        assert!(now.contains("SENTINEL-github"));
        let mut user = names(&Kind::ClaudeUser, &now);
        user.sort();
        assert_eq!(user, vec!["github", "linear"]);
        assert_eq!(names(&Kind::ClaudeProject("P".into()), &now), vec!["pj"]);
    }

    #[test]
    fn interrupted_between_files() {
        let dir = tempfile::tempdir().unwrap();
        let (claude, codex) = setup(dir.path());
        let out = dir.path().join("private");
        let codex_path = codex.clone();
        let stopped = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            apply_with(&out, changes(&claude, &codex), &mut |path| {
                if path == codex_path {
                    panic!("interrupted");
                }
            })
        }));
        assert!(stopped.is_err());
        let folder = unfinished(&out).unwrap().unwrap();
        assert!(folder.starts_with(&out));
        assert!(folder.join("journal.json").exists());
        let undone = undo(&out).unwrap().unwrap();
        assert!(undone.exact);
        assert!(
            fs::read(&claude).unwrap() == CLAUDE.as_bytes(),
            "claude differs"
        );
        assert!(
            fs::read(&codex).unwrap() == CODEX.as_bytes(),
            "codex differs"
        );
        assert!(unfinished(&out).unwrap().is_none());
        assert!(unfinished(&dir.path().join("absent")).unwrap().is_none());
    }

    #[test]
    fn a_record_that_cannot_be_finished_puts_everything_back() {
        let dir = tempfile::tempdir().unwrap();
        let (claude, codex) = setup(dir.path());
        let out = dir.path().join("private");
        let codex_path = codex.clone();
        let result = apply_with(&out, changes(&claude, &codex), &mut |path| {
            if path == codex_path {
                // The record is replaced through this name.
                fs::create_dir_all(out.join("switch-1/journal.tmp/full")).unwrap();
            }
        });
        assert_ne!(result.err().unwrap().code, "unfinished");
        assert!(fs::read(&claude).unwrap() == CLAUDE.as_bytes());
        assert!(fs::read(&codex).unwrap() == CODEX.as_bytes());
    }

    #[test]
    fn a_file_that_cannot_go_back_is_reported_as_unfinished() {
        let dir = tempfile::tempdir().unwrap();
        let (claude, codex) = setup(dir.path());
        let out = dir.path().join("private");
        let codex_path = codex.clone();
        let result = apply_with(&out, changes(&claude, &codex), &mut |path| {
            if path == codex_path {
                fs::write(path, "[broken").unwrap();
                fs::rename(out.join("switch-1/file-1"), out.join("switch-1/kept")).unwrap();
            }
        });
        let error = result.err().unwrap();
        assert_eq!(error.code, "unfinished");
        assert!(!error.message.contains("SENTINEL"));
        let folder = unfinished(&out).unwrap().unwrap();
        fs::rename(folder.join("kept"), folder.join("file-1")).unwrap();
        fs::write(&codex, CODEX).unwrap();
        assert!(undo(&out).unwrap().unwrap().exact);
        assert!(fs::read(&claude).unwrap() == CLAUDE.as_bytes());
    }

    #[test]
    fn a_stuck_file_does_not_stop_the_others_from_going_back() {
        let dir = tempfile::tempdir().unwrap();
        let (claude, codex) = setup(dir.path());
        let third = dir.path().join("third.toml");
        fs::write(&third, CODEX).unwrap();
        let out = dir.path().join("private");
        let mut planned = changes(&claude, &codex);
        planned.push(FileChange {
            file: third.clone(),
            slots: vec![slot(&Kind::Codex, CODEX, &["docs"], &after(&Kind::Codex))],
        });
        let codex_path = codex.clone();
        let third_path = third.clone();
        let result = apply_with(&out, planned, &mut |path| {
            if path == third_path {
                // Corrupt a file Bloody Tools already changed, and fail the next write.
                fs::write(&codex_path, "[broken").unwrap();
                fs::write(path, "model = \"m\"\n").unwrap();
            }
        });
        assert_eq!(result.err().unwrap().code, "unfinished");
        assert!(fs::read(&claude).unwrap() == CLAUDE.as_bytes());
        assert!(fs::read(&codex).unwrap() == b"[broken");
        assert_eq!(fs::read_to_string(&third).unwrap(), "model = \"m\"\n");
    }

    #[test]
    fn a_file_that_never_changed_has_nothing_to_report() {
        let dir = tempfile::tempdir().unwrap();
        let (claude, codex) = setup(dir.path());
        let out = dir.path().join("private");
        let with_bloody_tools =
            format!("{CODEX}\n[mcp_servers.bloody-tools]\ncommand = \"older\"\n");
        fs::write(&codex, &with_bloody_tools).unwrap();
        let mut planned = changes(&claude, &codex);
        planned[1].slots = vec![slot(
            &Kind::Codex,
            &with_bloody_tools,
            &["docs"],
            &after(&Kind::Codex),
        )];
        let codex_path = codex.clone();
        let stopped = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            apply_with(&out, planned, &mut |path| {
                if path == codex_path {
                    panic!("interrupted");
                }
            })
        }));
        assert!(stopped.is_err());
        let saved = with_bloody_tools.replace("\"m\"", "\"other\"");
        fs::write(&codex, &saved).unwrap();
        let undone = undo(&out).unwrap().unwrap();
        assert!(undone.left.is_empty(), "{:?}", undone.left);
        assert_eq!(undone.clients, BTreeSet::from(["Claude Code"]));
        assert_eq!(fs::read_to_string(&codex).unwrap(), saved);
    }

    #[cfg(unix)]
    #[test]
    fn linked_settings_file_stays_a_link() {
        let dir = tempfile::tempdir().unwrap();
        let real_dir = dir.path().join("real");
        fs::create_dir(&real_dir).unwrap();
        let real = real_dir.join("claude.json");
        fs::write(&real, CLAUDE).unwrap();
        let link = dir.path().join("claude.json");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let codex = dir.path().join("config.toml");
        fs::write(&codex, CODEX).unwrap();
        let out = dir.path().join("private");
        let change = vec![FileChange {
            file: link.clone(),
            slots: vec![slot(
                &Kind::ClaudeUser,
                CLAUDE,
                &["github", "linear"],
                &after(&Kind::ClaudeUser),
            )],
        }];
        apply(&out, change).unwrap();
        assert!(fs::symlink_metadata(&link).unwrap().is_symlink());
        let text = fs::read_to_string(&real).unwrap();
        assert_eq!(names(&Kind::ClaudeUser, &text), vec!["bloody-tools"]);
        let undone = undo(&out).unwrap().unwrap();
        assert!(undone.exact);
        assert!(fs::symlink_metadata(&link).unwrap().is_symlink());
        assert!(
            fs::read(&real).unwrap() == CLAUDE.as_bytes(),
            "target differs"
        );
    }

    #[test]
    fn undo_twice_goes_two_back() {
        let dir = tempfile::tempdir().unwrap();
        let (claude, codex) = setup(dir.path());
        let out = dir.path().join("private");
        let user = Kind::ClaudeUser;
        let project = Kind::ClaudeProject("P".into());
        let codex_kind = Kind::Codex;
        let first = vec![
            FileChange {
                file: claude.clone(),
                slots: vec![
                    slot(&user, CLAUDE, &["github"], &after(&user)),
                    slot(&project, CLAUDE, &["pj"], &after(&project)),
                ],
            },
            FileChange {
                file: codex.clone(),
                slots: vec![slot(&codex_kind, CODEX, &["docs"], &after(&codex_kind))],
            },
        ];
        apply(&out, first).unwrap();
        let after_first_claude = fs::read_to_string(&claude).unwrap();
        let second = vec![FileChange {
            file: claude.clone(),
            slots: vec![slot(
                &user,
                &after_first_claude,
                &["linear"],
                &Hidden::new("{\"command\":\"bloody-tools2\"}".into()),
            )],
        }];
        apply(&out, second).unwrap();
        let one = undo(&out).unwrap().unwrap();
        assert!(one.exact);
        assert!(
            fs::read(&claude).unwrap() == after_first_claude.as_bytes(),
            "one back differs"
        );
        let two = undo(&out).unwrap().unwrap();
        assert!(two.exact);
        assert!(
            fs::read(&claude).unwrap() == CLAUDE.as_bytes(),
            "claude differs"
        );
        assert!(
            fs::read(&codex).unwrap() == CODEX.as_bytes(),
            "codex differs"
        );
        assert!(undo(&out).unwrap().is_none());
    }

    #[test]
    fn private_copy_is_private() {
        let dir = tempfile::tempdir().unwrap();
        let (claude, codex) = setup(dir.path());
        let out = dir.path().join("parent").join("private");
        let folder = apply(&out, changes(&claude, &codex)).unwrap().folder;
        assert_eq!(folder, out.join("switch-1"));
        assert!(folder.join("journal.json").exists());
        assert!(folder.join("file-1").exists());
        assert!(folder.join("file-2").exists());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let out_mode = fs::metadata(&out).unwrap().permissions().mode() & 0o777;
            assert_eq!(out_mode, 0o700, "wrong output folder mode");
            let dir_mode = fs::metadata(&folder).unwrap().permissions().mode() & 0o777;
            assert_eq!(dir_mode, 0o700, "wrong folder mode");
            for name in ["journal.json", "file-1", "file-2"] {
                let mode = fs::metadata(folder.join(name))
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777;
                assert_eq!(mode, 0o600, "wrong file mode for {name}");
            }
        }
        #[cfg(windows)]
        let sid = current_user_sid();
        #[cfg(windows)]
        for path in [folder.as_path(), &out, out.parent().unwrap()] {
            assert_eq!(
                access_list(path),
                format!("D:P(A;OICI;FA;;;OW)(A;OICI;FA;;;{sid})"),
                "{}",
                path.display()
            );
            let sub = path.join("sub");
            fs::create_dir(&sub).unwrap();
            fs::write(sub.join("file"), "test").unwrap();
            fs::rename(sub.join("file"), sub.join("renamed")).unwrap();
            fs::remove_file(sub.join("renamed")).unwrap();
            fs::rename(&sub, path.join("renamed")).unwrap();
            fs::remove_dir(path.join("renamed")).unwrap();
        }
        #[cfg(windows)]
        for name in ["journal.json", "file-1", "file-2"] {
            let access = access_list(&folder.join(name));
            assert_eq!(
                access,
                format!("D:P(A;;FA;;;OW)(A;;FA;;;{sid})"),
                "wrong access to {name}"
            );
        }
    }

    #[cfg(windows)]
    #[test]
    fn long_private_paths_keep_owner_and_user_access() {
        use std::os::windows::ffi::OsStrExt;

        let sid = current_user_sid();
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path();
        let padding = 247usize.saturating_sub(base.as_os_str().encode_wide().count());
        let parent = base.join("a".repeat(padding.max(1)));
        let child = parent.join("b".repeat(25));
        crate::backends::setup::output::private_folder(&child).unwrap();
        for path in [&parent, &child] {
            assert!(path.is_dir());
            assert_eq!(
                access_list(&path.canonicalize().unwrap()),
                format!("D:P(A;OICI;FA;;;OW)(A;OICI;FA;;;{sid})")
            );
        }
        let file = child.join("copy");
        drop(change::private_file(&file).unwrap());
        assert_eq!(
            access_list(&file.canonicalize().unwrap()),
            format!("D:P(A;;FA;;;OW)(A;;FA;;;{sid})")
        );
        dir.close().unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn private_file_grants_the_user_access_independently_of_the_owner() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("catalog.json");
        drop(change::private_file(&file).unwrap());
        // Elevated processes can create files owned by Administrators.
        let sid = current_user_sid();
        assert_eq!(
            access_list(&file),
            format!("D:P(A;;FA;;;OW)(A;;FA;;;{sid})")
        );
    }

    #[cfg(windows)]
    fn current_user_sid() -> String {
        // Ask Windows independently of the code that builds the descriptor.
        let output = std::process::Command::new("whoami.exe")
            .args(["/user", "/fo", "csv", "/nh"])
            .output()
            .unwrap();
        assert!(output.status.success());
        let row = String::from_utf8_lossy(&output.stdout);
        let sid = row.trim().rsplit_once(',').unwrap().1.trim_matches('"');
        assert!(sid.starts_with("S-1-"));
        sid.to_owned()
    }

    #[cfg(windows)]
    fn access_list(path: &Path) -> String {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::{
            Foundation::LocalFree,
            Security::{
                Authorization::{
                    ConvertSecurityDescriptorToStringSecurityDescriptorW, SDDL_REVISION_1,
                },
                DACL_SECURITY_INFORMATION, GetFileSecurityW,
            },
        };
        let path: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
        let mut descriptor = [0u64; 512];
        let mut needed = 0;
        let mut text = std::ptr::null_mut();
        let mut length = 0;
        unsafe {
            assert_ne!(
                GetFileSecurityW(
                    path.as_ptr(),
                    DACL_SECURITY_INFORMATION,
                    descriptor.as_mut_ptr().cast(),
                    size_of_val(&descriptor) as u32,
                    &mut needed,
                ),
                0
            );
            assert_ne!(
                ConvertSecurityDescriptorToStringSecurityDescriptorW(
                    descriptor.as_mut_ptr().cast(),
                    SDDL_REVISION_1,
                    DACL_SECURITY_INFORMATION,
                    &mut text,
                    &mut length,
                ),
                0
            );
            let sddl = String::from_utf16_lossy(std::slice::from_raw_parts(text, length as usize));
            LocalFree(text.cast());
            sddl.trim_end_matches('\0').to_owned()
        }
    }

    #[test]
    fn a_record_cannot_name_a_file_outside_its_folder() {
        let dir = tempfile::tempdir().unwrap();
        let (claude, codex) = setup(dir.path());
        let out = dir.path().join("private");
        let folder = apply(&out, changes(&claude, &codex)).unwrap().folder;
        let switched = fs::read(&claude).unwrap();
        fs::write(dir.path().join("elsewhere"), "SENTINEL-elsewhere").unwrap();
        let record = folder.join("journal.json");
        let mut journal: serde_json::Value =
            serde_json::from_slice(&fs::read(&record).unwrap()).unwrap();
        journal["files"][0]["copy"] = "../../elsewhere".into();
        fs::write(&record, journal.to_string()).unwrap();
        assert!(undo(&out).is_err());
        assert!(fs::read(&claude).unwrap() == switched);
    }

    #[test]
    fn journal_has_no_keys() {
        let dir = tempfile::tempdir().unwrap();
        let (claude, codex) = setup(dir.path());
        let out = dir.path().join("private");
        let folder = apply(&out, changes(&claude, &codex)).unwrap().folder;
        for entry in fs::read_dir(&folder).unwrap() {
            let entry = entry.unwrap();
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if name.starts_with("file-") {
                continue;
            }
            let data = fs::read_to_string(entry.path()).unwrap();
            assert!(!data.contains("SENTINEL"), "the record holds a key");
        }
        let copy = fs::read_to_string(folder.join("file-1")).unwrap();
        assert!(copy.contains("SENTINEL"));
    }

    #[test]
    fn errors_have_no_keys() {
        let dir = tempfile::tempdir().unwrap();
        let (claude, codex) = setup(dir.path());
        let out = dir.path().join("private");
        let mut messages = Vec::new();
        let empty = apply(&out, vec![]).err().unwrap();
        messages.push(empty.message);
        let changed = apply_with(&out, changes(&claude, &codex), &mut |path| {
            let text = fs::read_to_string(path).unwrap();
            let saved = text.replace("SENTINEL-github", "SENTINEL-github-2");
            fs::write(path, saved).unwrap();
        })
        .err()
        .unwrap();
        messages.push(changed.message);
        fs::create_dir_all(dir.path().join("again")).unwrap();
        let (claude, codex) = setup(&dir.path().join("again"));
        let codex_path = codex.clone();
        let failed = apply_with(&out, changes(&claude, &codex), &mut |path| {
            if path == codex_path {
                let text = fs::read_to_string(path).unwrap();
                let saved = text.replace("SENTINEL-docs", "SENTINEL-docs-2");
                fs::write(path, saved).unwrap();
            }
        })
        .err()
        .unwrap();
        messages.push(failed.message);
        let folder = folders(&out).unwrap().pop().unwrap().1;
        let before = fs::read(folder.join("journal.json")).unwrap();
        fs::write(folder.join("journal.json"), b"not a journal").unwrap();
        let broken = undo(&out).err().unwrap();
        messages.push(broken.message);
        fs::write(folder.join("journal.json"), before).unwrap();
        for message in messages {
            assert!(!message.contains("SENTINEL"), "an error holds a key");
        }
    }

    #[test]
    fn rollback_does_not_put_back_a_deleted_server_on_an_unapplied_file() {
        let dir = tempfile::tempdir().unwrap();
        let (claude, codex) = setup(dir.path());
        let out = dir.path().join("private");
        let codex_path = codex.clone();
        let result = apply_with(&out, changes(&claude, &codex), &mut |path| {
            if path == codex_path {
                fs::write(path, "model = \"m\"\n").unwrap();
            }
        });
        assert_eq!(result.err().unwrap().code, "conflict");
        assert_eq!(fs::read(&claude).unwrap(), CLAUDE.as_bytes());
        assert_eq!(fs::read_to_string(&codex).unwrap(), "model = \"m\"\n");
        assert!(unfinished(&out).unwrap().is_none());
    }

    #[test]
    fn failed_private_write_removes_temp_file() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("file-1");
        fs::create_dir(&target).unwrap();
        assert!(write_private_atomic(&target, b"SENTINEL-temp").is_err());
        assert!(!dir.path().join("file-1.tmp").exists());
    }

    #[test]
    fn undo_skips_a_deleted_claude_project() {
        let dir = tempfile::tempdir().unwrap();
        let (claude, codex) = setup(dir.path());
        let out = dir.path().join("private");
        apply(&out, changes(&claude, &codex)).unwrap();
        let mut value: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&claude).unwrap()).unwrap();
        value["projects"].as_object_mut().unwrap().remove("P");
        fs::write(&claude, serde_json::to_string_pretty(&value).unwrap()).unwrap();
        let undone = undo(&out).unwrap().unwrap();
        assert!(!undone.exact);
        assert!(undone.restored.contains(&"github".to_string()));
        assert!(undone.restored.contains(&"linear".to_string()));
        assert!(undone.restored.contains(&"docs".to_string()));
        assert!(
            undone
                .left
                .contains(&("pj".into(), "its project entry is gone".into())),
            "{:?}",
            undone.left
        );
        assert_eq!(fs::read(&codex).unwrap(), CODEX.as_bytes());
        let now = fs::read_to_string(&claude).unwrap();
        let mut user = names(&Kind::ClaudeUser, &now);
        user.sort();
        assert_eq!(user, vec!["github", "linear"]);
    }

    #[test]
    fn undo_names_client_when_only_bloody_tools_changed() {
        let dir = tempfile::tempdir().unwrap();
        let (claude, _) = setup(dir.path());
        let out = dir.path().join("private");
        let user = Kind::ClaudeUser;
        apply(
            &out,
            vec![FileChange {
                file: claude.clone(),
                slots: vec![slot(&user, CLAUDE, &["github"], &after(&user))],
            }],
        )
        .unwrap();
        let text = fs::read_to_string(&claude).unwrap();
        let edited = text.replacen(
            "\"mcpServers\": {",
            "\"mcpServers\": {\n    \"github\": {\"command\":\"npx\",\"env\":{\"API_KEY\":\"SENTINEL-new\"}},",
            1,
        );
        fs::write(&claude, edited).unwrap();
        let undone = undo(&out).unwrap().unwrap();
        assert!(undone.restored.is_empty(), "{:?}", undone.restored);
        assert_eq!(undone.clients, BTreeSet::from(["Claude Code"]));
        let now = fs::read_to_string(&claude).unwrap();
        assert_eq!(names(&user, &now), vec!["github", "linear"]);
    }
}
