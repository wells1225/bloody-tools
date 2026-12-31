use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    fs,
    io::Read,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
pub const MAX_ORIGINAL: usize = 1024 * 1024;
const MAX_LEGACY: u64 = 32 * 1024 * 1024;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Note {
    entity: String,
    claim: String,
    source: String,
    slot: Option<String>,
    original: Option<String>,
    #[serde(default)]
    authority: Authority,
}

#[derive(Deserialize, Default, Copy, Clone)]
#[serde(rename_all = "lowercase")]
enum Authority {
    #[default]
    Observation,
    Decision,
    Rule,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Query {
    query: String,
    limit: Option<usize>,
    budget_bytes: Option<usize>,
}

pub struct Store {
    db: Connection,
    legacy: Option<PathBuf>,
    snapshot: Vec<u8>,
    legacy_ids: HashMap<String, i64>,
}

fn field(s: &str, max: usize) -> Result<&str> {
    let s = s.trim();
    if s.is_empty() || s.len() > max || s.chars().any(char::is_control) {
        return Err(format!("Expected a single line of 1 to {max} UTF-8 bytes").into());
    }
    Ok(s)
}

fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn resolved(path: &Path) -> Result<PathBuf> {
    if !path.is_absolute() {
        return Err("Memory paths must be absolute".into());
    }
    match path.canonicalize() {
        Ok(path) => Ok(path),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            let parent = path
                .parent()
                .ok_or("Missing memory directory")?
                .canonicalize()?;
            Ok(parent.join(path.file_name().ok_or("Missing filename")?))
        }
        Err(err) => Err(err.into()),
    }
}

const APP_ID: i64 = 0x42524b31;
const SCHEMA_VERSION: i64 = 1;
const LOCK_WAIT: Duration = Duration::from_secs(5);

fn schema_version(db: &Connection) -> Result<i64> {
    let (app, version, populated): (i64, i64, bool) = db.query_row(
        "SELECT application_id, user_version, EXISTS(SELECT 1 FROM sqlite_schema)
         FROM pragma_application_id, pragma_user_version",
        [],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    match (app, version, populated) {
        (0, 0, false) => Ok(0),
        (APP_ID, 0..=SCHEMA_VERSION, _) => Ok(version),
        (APP_ID, _, _) => Err("Unsupported Bloody Tools Recall schema version".into()),
        _ => Err("Database belongs to another application".into()),
    }
}

fn initialize(db: &mut Connection) -> Result<()> {
    if schema_version(db)? == SCHEMA_VERSION {
        return Ok(());
    }
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    // A concurrent first opener may have finished while we waited for the lock.
    if schema_version(&tx)? == 0 {
        tx.pragma_update(None, "application_id", APP_ID)?;
        tx.execute_batch(
            "
             CREATE TABLE IF NOT EXISTS originals(
                digest TEXT PRIMARY KEY, compressed INTEGER NOT NULL, body BLOB NOT NULL
             );
             CREATE TABLE IF NOT EXISTS notes(
                id INTEGER PRIMARY KEY, entity TEXT NOT NULL, claim TEXT NOT NULL,
                norm TEXT NOT NULL, source TEXT NOT NULL, slot TEXT NOT NULL,
                authority INTEGER NOT NULL, original TEXT REFERENCES originals(digest),
                replaced_by INTEGER REFERENCES notes(id)
             );
             CREATE UNIQUE INDEX IF NOT EXISTS active_slot ON notes(entity,slot)
                WHERE replaced_by IS NULL AND slot != '';
             CREATE UNIQUE INDEX IF NOT EXISTS active_fact ON notes(entity,slot,norm,source,ifnull(original,''))
                WHERE replaced_by IS NULL;
             CREATE VIEW IF NOT EXISTS active_notes AS
                SELECT id,entity,claim FROM notes WHERE replaced_by IS NULL;
             DROP TABLE IF EXISTS terms;
             CREATE VIRTUAL TABLE terms USING fts5(entity, claim, content='active_notes', content_rowid='id');
             INSERT INTO terms(terms) VALUES('rebuild');
             CREATE TRIGGER IF NOT EXISTS retire_note AFTER UPDATE OF replaced_by ON notes
             WHEN old.replaced_by IS NULL AND new.replaced_by IS NOT NULL
             BEGIN
                INSERT INTO terms(terms,rowid,entity,claim) VALUES('delete',old.id,old.entity,old.claim);
             END;"
        )?;
        tx.pragma_update(None, "user_version", SCHEMA_VERSION)?;
    }
    tx.commit()?;
    Ok(())
}

fn enable_wal(db: &Connection) -> Result<()> {
    let mode: String = db.query_row("PRAGMA journal_mode", [], |r| r.get(0))?;
    if mode == "wal" {
        return Ok(());
    }
    // SQLite may skip the busy handler on a competing lock upgrade. Retry
    // only the local journal-mode switch, never a client mutation.
    let deadline = Instant::now() + LOCK_WAIT;
    loop {
        db.busy_timeout(deadline.saturating_duration_since(Instant::now()))?;
        match db.query_row("PRAGMA journal_mode=WAL", [], |r| r.get::<_, String>(0)) {
            Ok(mode) if mode == "wal" => return Ok(()),
            Ok(_) => return Err("Could not enable SQLite WAL".into()),
            Err(err)
                if err.sqlite_error_code() == Some(rusqlite::ErrorCode::DatabaseBusy)
                    && Instant::now() < deadline =>
            {
                std::thread::sleep(Duration::from_millis(10))
            }
            Err(err) => return Err(err.into()),
        }
    }
}

impl Store {
    pub fn open(path: &Path, legacy: Option<PathBuf>) -> Result<Self> {
        let database = resolved(path)?;
        if let Some(file) = &legacy {
            let notes = resolved(file)?;
            for suffix in ["", "-wal", "-shm", "-journal"] {
                let mut target = database.as_os_str().to_owned();
                target.push(suffix);
                if target == notes
                    || (cfg!(any(windows, target_os = "macos"))
                        && target
                            .to_string_lossy()
                            .eq_ignore_ascii_case(&notes.to_string_lossy()))
                {
                    return Err("Use separate database and JSONL paths".into());
                }
            }
        }
        let mut db = Connection::open(path)?;
        db.busy_timeout(LOCK_WAIT)?;
        initialize(&mut db)?;
        enable_wal(&db)?;
        db.busy_timeout(LOCK_WAIT)?;
        db.execute_batch(
            "PRAGMA temp_store=MEMORY;
             PRAGMA synchronous=FULL;
             PRAGMA foreign_keys=ON;
             CREATE VIRTUAL TABLE temp.legacy USING fts5(entity, claim, reference UNINDEXED);",
        )?;
        Ok(Self {
            db,
            legacy,
            snapshot: Vec::new(),
            legacy_ids: HashMap::new(),
        })
    }

    pub fn remember(&mut self, note: Note) -> Result<String> {
        let entity = field(&note.entity, 160)?;
        let claim = field(&note.claim, 4096)?;
        let source = field(&note.source, 512)?;
        let slot = note
            .slot
            .as_deref()
            .map(|s| field(s, 160))
            .transpose()?
            .unwrap_or("");
        let norm = claim
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .to_lowercase();
        let authority = note.authority as i64;
        let mut original = None;
        if let Some(text) = note.original {
            if text.is_empty() || text.len() > MAX_ORIGINAL {
                return Err("Original must contain 1 to 1048576 bytes".into());
            }
            let hash = digest(text.as_bytes());
            let bytes = text.into_bytes();
            let zipped = if bytes.len() >= 1024 {
                zstd::bulk::compress(&bytes, 3)?
            } else {
                Vec::new()
            };
            let compressed = !zipped.is_empty() && zipped.len() < bytes.len();
            original = Some((hash, compressed, if compressed { zipped } else { bytes }));
        }
        let hash = original.as_ref().map(|(id, _, _)| id.as_str());
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        if let Some(id) = tx.query_row(
            "SELECT id FROM notes WHERE entity=? AND slot=? AND norm=? AND source=? AND original IS ? AND replaced_by IS NULL",
            params![entity, slot, norm, source, hash], |r| r.get::<_, i64>(0)
        ).optional()? {
            tx.execute("UPDATE notes SET authority=? WHERE id=? AND authority<?", params![authority, id, authority])?;
            tx.commit()?;
            return Ok(format!("n{id}"));
        }
        if let Some((hash, compressed, bytes)) = &original {
            tx.execute(
                "INSERT INTO originals VALUES(?,?,?) ON CONFLICT(digest) DO NOTHING",
                params![hash, compressed, bytes],
            )?;
        }
        // Reserve the successor id inside this writer transaction. The old row
        // stays queryable by ID, but leaves the active index before insertion.
        let id: i64 = tx.query_row("SELECT coalesce(max(id),0)+1 FROM notes", [], |r| r.get(0))?;
        if !slot.is_empty() {
            tx.execute_batch("PRAGMA defer_foreign_keys=ON")?;
            let updated = tx.execute(
                "UPDATE notes SET replaced_by=? WHERE entity=? AND slot=? AND replaced_by IS NULL AND authority<=?",
                params![id, entity, slot, authority]
            )?;
            if updated == 0 && tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM notes WHERE entity=? AND slot=? AND replaced_by IS NULL)",
                [entity,slot], |r| r.get::<_,bool>(0)
            )? {
                return Err("A higher-authority note occupies this slot".into());
            }
        }
        tx.execute("INSERT INTO notes(id,entity,claim,norm,source,slot,authority,original) VALUES(?,?,?,?,?,?,?,?)",
            params![id, entity, claim, norm, source, slot, authority, hash])?;
        tx.execute(
            "INSERT INTO terms(rowid,entity,claim) VALUES(?,?,?)",
            params![id, entity, claim],
        )?;
        tx.commit()?;
        Ok(format!("n{id}"))
    }

    // Never write to, or persist copies of, the optional Blood JSONL file.
    fn refresh_legacy(&mut self) -> Result<()> {
        let Some(path) = &self.legacy else {
            return Ok(());
        };
        let mut bytes = Vec::new();
        match fs::File::open(path) {
            Ok(file) => {
                file.take(MAX_LEGACY + 1).read_to_end(&mut bytes)?;
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
        if bytes.len() as u64 > MAX_LEGACY {
            return Err("Legacy file exceeds 32 MiB".into());
        }
        if bytes == self.snapshot {
            return Ok(());
        }
        #[derive(Deserialize)]
        struct Entity {
            r#type: String,
            #[serde(rename = "entityType")]
            _entity_type: String,
            name: String,
            observations: Vec<String>,
        }
        let mut ids = HashMap::new();
        let tx = self.db.transaction()?;
        tx.execute("DELETE FROM temp.legacy", [])?;
        {
            let mut put = tx.prepare("INSERT INTO temp.legacy VALUES(?,?,?)")?;
            for line in bytes.split(|&b| b == b'\n') {
                let Ok(entity) = serde_json::from_slice::<Entity>(line) else {
                    continue;
                };
                if entity.r#type != "entity" {
                    continue;
                }
                for claim in entity.observations {
                    let reference = digest(&serde_json::to_vec(&(&entity.name, &claim))?);
                    if let std::collections::hash_map::Entry::Vacant(slot) = ids.entry(reference) {
                        put.execute(params![entity.name, claim, slot.key()])?;
                        slot.insert(tx.last_insert_rowid());
                    }
                }
            }
        }
        tx.commit()?;
        self.legacy_ids = ids;
        self.snapshot = bytes;
        Ok(())
    }

    pub fn recall(&mut self, request: Query) -> Result<String> {
        let budget = request.budget_bytes.unwrap_or(4096);
        let limit = request.limit.unwrap_or(12);
        if !(1..=32768).contains(&budget) || !(1..=100).contains(&limit) {
            return Err("Invalid budgetBytes or limit".into());
        }
        let query = field(&request.query, 512)?
            .split_whitespace()
            .map(|word| format!("\"{}\"", word.replace('"', "\"\"")))
            .collect::<Vec<_>>()
            .join(" AND ");
        self.refresh_legacy()?;
        let mut stmt = self.db.prepare(
            "SELECT ref,entity,claim,authority FROM (
                SELECT 'n'||n.id AS ref,n.entity,n.claim,n.authority,terms.rank AS score
                FROM terms JOIN notes n ON n.id=terms.rowid WHERE terms MATCH ?1 AND n.replaced_by IS NULL
                UNION ALL
                SELECT 'j'||reference,entity,claim,0,rank FROM temp.legacy WHERE legacy MATCH ?1
             ) ORDER BY authority DESC, score, ref LIMIT ?2")?;
        let mut rows = stmt.query(params![query, limit])?;
        let mut text = String::new();
        while let Some(row) = rows.next()? {
            let id: String = row.get(0)?;
            let entity: String = row.get(1)?;
            let claim: String = row.get(2)?;
            let label = match row.get::<_, i64>(3)? {
                2 => "rule",
                1 => "decision",
                _ => "note",
            };
            let prefix = format!("{}[{id} {label}] ", if text.is_empty() { "" } else { "\n" });
            let room = budget - text.len();
            if prefix.len() >= room {
                break;
            }
            let line = format!("{entity} | {claim}").replace(
                |c: char| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}'),
                " ",
            );
            if prefix.len() + line.len() <= room {
                text.push_str(&prefix);
                text.push_str(&line);
            } else {
                if room >= prefix.len() + 3 {
                    text.push_str(&prefix);
                    text.push_str(&line[..line.floor_char_boundary(room - prefix.len() - 3)]);
                    text.push('…');
                }
                break;
            }
        }
        Ok(text)
    }

    pub fn expand(&mut self, id: &str) -> Result<String> {
        if let Some(reference) = id.strip_prefix('j') {
            self.refresh_legacy()?;
            let rowid = self
                .legacy_ids
                .get(reference)
                .ok_or("Unknown legacy memory ID")?;
            return Ok(self.db.query_row(
                "SELECT entity,claim FROM temp.legacy WHERE rowid=?",
                [rowid],
                |r| {
                    Ok(format!(
                        "{} | {}\nSource: JSONL",
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?
                    ))
                },
            )?);
        }
        let key = id
            .strip_prefix('n')
            .ok_or("Invalid memory ID")?
            .parse::<i64>()?;
        if key < 1 || format!("n{key}") != id {
            return Err("Invalid memory ID".into());
        }
        let (mut text, hash, compressed, bytes) = self.db.query_row(
            "SELECT entity,claim,source,replaced_by,original,compressed,body FROM notes
             LEFT JOIN originals ON original=digest WHERE id=?",
            [key],
            |r| {
                let mut text = format!(
                    "{} | {}\nSource: {}",
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?
                );
                if let Some(next) = r.get::<_, Option<i64>>(3)? {
                    text.push_str(&format!("\nReplaced by n{next}"));
                }
                Ok((
                    text,
                    r.get::<_, Option<String>>(4)?,
                    r.get::<_, Option<bool>>(5)?,
                    r.get::<_, Option<Vec<u8>>>(6)?,
                ))
            },
        )?;
        if let Some(hash) = hash {
            let body = bytes.ok_or("Missing original")?;
            let raw = if compressed == Some(true) {
                zstd::bulk::decompress(&body, MAX_ORIGINAL)?
            } else {
                body
            };
            if raw.len() > MAX_ORIGINAL || digest(&raw) != hash {
                return Err("Original failed verification".into());
            }
            text.push_str("\nOriginal:\n");
            text.push_str(std::str::from_utf8(&raw)?);
        }
        Ok(text)
    }
}
