mod output;
mod replay;
mod ui;

use crate::{Error, Result, Workspace, backends, change, workspace};
pub(crate) use output::{help, render};
pub(crate) use replay::run;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs::{self, File},
    io::{self, Write},
    path::{Path, PathBuf},
    time::{Instant, SystemTime},
};

const DEFAULT_CAP: u64 = 33_554_432;
const TEMP_PREFIX: &str = ".bloody-tools-tt-";
// Keep room for a final gap marker and growth of the two sequence counters.
const RESERVE: u64 = 256;
type Files = BTreeMap<String, FileState>;

struct ResolvedState {
    files: Files,
    fork_overrides: Files,
}

#[derive(Serialize, Deserialize, Clone, PartialEq)]
struct MaterializedPos {
    branch: String,
    applied_through_seq: u64,
}

#[derive(Serialize, Deserialize, Clone)]
struct BranchMeta {
    parent: Option<String>,
    fork_before_seq: Option<u64>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    fork_overrides: Files,
    created_unix_ms: u64,
    tip_seq: u64,
    has_gap: bool,
    #[serde(skip)]
    shortened: bool,
    head_checkpoint: Option<String>,
}

impl BranchMeta {
    fn gap_error(&self, name: &str) -> Error {
        if self.shortened {
            incomplete(format!("Truncated log on branch {name}"))
        } else {
            incomplete(format!("Recording gap on branch {name}"))
        }
    }

    fn new(parent: Option<String>, tip_seq: u64) -> Self {
        Self {
            fork_before_seq: parent.as_ref().map(|_| tip_seq + 1),
            fork_overrides: Files::new(),
            parent,
            tip_seq,
            created_unix_ms: now(),
            has_gap: false,
            shortened: false,
            head_checkpoint: None,
        }
    }
}

#[derive(Serialize, Deserialize, Clone)]
struct StoreMeta {
    version: u32,
    workspace_root: PathBuf,
    max_store_bytes: u64,
    materialized: MaterializedPos,
    baselines: Files,
    branches: BTreeMap<String, BranchMeta>,
    #[serde(default)]
    generation: u64,
}

impl StoreMeta {
    fn initial(ws: &Workspace, cap: Option<u64>) -> Result<Self> {
        let meta = Self {
            version: 1,
            workspace_root: ws.root.clone(),
            max_store_bytes: cap.unwrap_or(DEFAULT_CAP),
            materialized: MaterializedPos {
                branch: "main".into(),
                applied_through_seq: 0,
            },
            baselines: Files::new(),
            branches: BTreeMap::from([("main".into(), BranchMeta::new(None, 0))]),
            generation: 0,
        };
        let required = encode(&meta)?.len() as u64;
        if required > meta.max_store_bytes {
            return Err(Error::limit(format!(
                "Initial store.json requires {required} bytes. Increase --record-max-bytes."
            )));
        }
        Ok(meta)
    }

    fn check_location(&self, dir: &Path) -> Result<()> {
        if backends::path_in_root(&self.workspace_root, dir)? {
            return Err(Error::denied(
                "The store must be outside its recorded workspace",
            ));
        }
        Ok(())
    }

    fn fork(&mut self, name: String, fork_overrides: Files) {
        let parent = std::mem::replace(&mut self.materialized.branch, name.clone());
        let mut branch = BranchMeta::new(Some(parent), self.materialized.applied_through_seq);
        branch.fork_overrides = fork_overrides;
        self.branches.insert(name, branch);
    }
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Default)]
pub(crate) struct FileState {
    exists: bool,
    sha256: Option<String>,
    bytes: usize,
    blob: Option<String>,
}

impl FileState {
    fn present(text: &str, digest: &str) -> Self {
        Self {
            exists: true,
            sha256: Some(digest.into()),
            blob: Some(digest.into()),
            bytes: text.len(),
        }
    }
}

#[derive(Serialize, Deserialize, Clone)]
struct FileEffect {
    path: String,
    before: FileState,
    after: FileState,
}

#[derive(Serialize, Deserialize, PartialEq, Clone, Copy, Default)]
#[serde(rename_all = "snake_case")]
enum Effect {
    #[default]
    PureRead,
    WorkspaceWrite,
    #[serde(rename = "external_effect")]
    External,
}

#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
struct CallRecord {
    seq: u64,
    branch: String,
    ts_unix_ms: u64,
    transport: String,
    tool: String,
    mcp_name: Option<String>,
    effect: Effect,
    args_inline: Value,
    args_blob: Option<String>,
    ok: bool,
    error_code: Option<String>,
    outcome_unknown: bool,
    duration_us: u64,
    result_inline: Value,
    result_blob: Option<String>,
    file_effects: Vec<FileEffect>,
    recording_gap: bool,
    replay_origin: Value,
}

pub(crate) struct Invocation {
    transport: String,
    tool: String,
    args: Value,
    mcp_name: Option<String>,
    origin: Value,
    external: bool,
}

impl Invocation {
    pub fn new(transport: &str, tool: &str, args: Value) -> Self {
        Self {
            transport: transport.into(),
            tool: tool.into(),
            args,
            mcp_name: None,
            origin: Value::Null,
            external: false,
        }
    }

    pub fn mcp(name: &str, args: Value, backend: bool) -> Self {
        let mut call = if name == "bloody_tools_run" && !backend {
            Self::new(
                "mcp",
                args["tool"].as_str().unwrap_or(""),
                args.get("args").cloned().unwrap_or_else(|| json!({})),
            )
        } else {
            Self::new(
                "mcp",
                name.strip_prefix("bloody_tools_").unwrap_or(name),
                args,
            )
        };
        call.mcp_name = Some(name.into());
        call.external = backend;
        call
    }
}

// The descriptor only runs when recording. Never hold the mutable borrow across
// execution: change::finish uses it to attach the validated pre/post images.
pub(crate) fn record_invocation<I, O>(
    ws: &Workspace,
    input: I,
    describe: impl FnOnce(&I) -> Invocation,
    run: impl FnOnce(I) -> Result<O>,
    wire: impl FnOnce(&O) -> Value,
) -> Result<O> {
    let Some(recorder) = &ws.recorder else {
        return run(input);
    };
    let mut call = describe(&input);
    call.external |=
        ws.backends.has(&call.tool) || matches!(call.tool.as_str(), "browse" | "scrape");
    let start = Instant::now();
    let result = run(input);
    let elapsed = start.elapsed().as_micros() as u64;
    let response = match &result {
        Ok(v) => wire(v),
        Err(e) => e.clone().wire(),
    };
    let mut recorder = recorder.borrow_mut();
    if recorder.append(call, response, elapsed).is_err() {
        recorder.gap();
    }
    result
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

fn conflict(message: impl Into<String>) -> Error {
    Error::new("conflict", message)
}
fn incomplete(message: impl Into<String>) -> Error {
    Error::new("incomplete_history", message)
}

fn encode(value: &impl Serialize) -> Result<Vec<u8>> {
    serde_json::to_vec(value).map_err(|e| incomplete(format!("Cannot encode recording: {e}")))
}

fn read_json<T: DeserializeOwned>(path: &Path) -> Result<T> {
    serde_json::from_slice(&fs::read(path)?)
        .map_err(|e| incomplete(format!("Invalid JSON in {}: {e}", path.display())))
}

fn log_entry<T: DeserializeOwned>(row: &[u8], branch: &str) -> Result<T> {
    serde_json::from_slice(row)
        .map_err(|e| incomplete(format!("Invalid JSONL entry in branch {branch}: {e}")))
}

fn valid_name(name: &str) -> Result<()> {
    if name.len() > 64
        || !name
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_alphanumeric)
        || !name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
    {
        return Err(Error::invalid("Invalid branch name"));
    }
    Ok(())
}

fn private_dir(path: &Path) -> Result<()> {
    if !path.try_exists()? {
        #[cfg(windows)]
        change::private_dir(path)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            fs::DirBuilder::new().mode(0o700).create(path)?;
        }
    }
    let meta = fs::symlink_metadata(path)?;
    if !meta.is_dir() || workspace::is_link(&meta) {
        return Err(Error::denied("Expected a private store directory"));
    }
    Ok(())
}

fn disk_usage(dir: &Path) -> Result<u64> {
    let mut total = 0;
    for entry in fs::read_dir(dir)? {
        let path = entry?.path();
        let meta = fs::symlink_metadata(&path)?;
        if workspace::is_link(&meta) || !(meta.is_dir() || meta.is_file()) {
            return Err(Error::denied("Unsupported entry in recording store"));
        }
        total += if meta.is_dir() {
            disk_usage(&path)?
        } else {
            meta.len()
        };
    }
    Ok(total)
}

fn length(path: &Path) -> Result<u64> {
    match fs::metadata(path) {
        Ok(m) => Ok(m.len()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(0),
        Err(e) => Err(e.into()),
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Read,
    Record,
    Restore,
    Maintain,
}

fn create_private(path: &Path) -> io::Result<File> {
    #[cfg(windows)]
    return change::private_file(path);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        File::options()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(path)
    }
}

fn store_dir(dir: &Path) -> Result<PathBuf> {
    match fs::symlink_metadata(dir) {
        Ok(meta) if meta.is_dir() && !workspace::is_link(&meta) => Ok(dir.canonicalize()?),
        Ok(_) => Err(Error::denied(format!(
            "Expected a non-link store directory at {}",
            dir.display()
        ))),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Err(Error::new(
            "not_found",
            format!(
                "Recording store directory does not exist: {}",
                dir.display()
            ),
        )),
        Err(e) => Err(e.into()),
    }
}

fn lock_store(dir: &Path, mode: Mode) -> Result<File> {
    let path = dir.join("store.lock");
    match fs::symlink_metadata(&path) {
        Ok(meta) if workspace::is_link(&meta) || !meta.is_file() => {
            return Err(Error::denied("Invalid store lock"));
        }
        Ok(_) => (),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            // A copied store can lack its lock. Check the destination before writing there.
            if mode == Mode::Maintain {
                read_json::<StoreMeta>(&dir.join("store.json"))?.check_location(dir)?;
            }
            #[cfg(windows)]
            if let Err(e) = create_private(&path)
                && e.kind() != io::ErrorKind::AlreadyExists
            {
                return Err(e.into());
            }
        }
        Err(e) => return Err(e.into()),
    }
    let mut options = File::options();
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.create(true).mode(0o600);
    }
    let lock = options.read(true).write(true).truncate(false).open(path)?;
    lock.try_lock()
        .map_err(|_| conflict("Another writer holds store.lock"))?;
    Ok(lock)
}

fn write_private(path: &Path, bytes: &[u8]) -> Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| Error::invalid("Missing output directory"))?;
    let mut temp = tempfile::Builder::new()
        .prefix(TEMP_PREFIX)
        .make_in(parent, create_private)?;
    temp.write_all(bytes)?;
    temp.as_file().sync_all()?;
    temp.persist(path).map_err(|e| Error::from(e.error))?;
    Ok(())
}

pub(crate) struct Recorder {
    dir: PathBuf,
    _lock: Option<File>,
    meta: StoreMeta,
    tracked_store_bytes: u64,
    next_seq: u64,
    log: Option<File>,
    dirty: bool,
    effects: Vec<FileEffect>,
    capture_failed: bool,
}

impl Drop for Recorder {
    fn drop(&mut self) {
        if self.dirty {
            let _ = self.save();
        }
    }
}

impl Recorder {
    pub fn start(ws: &Workspace, dir: &Path, cap: Option<u64>) -> Result<Self> {
        let mut store = Self::open(ws, dir, Mode::Record, cap)?;
        let pos = &store.meta.materialized;
        let branch = &store.meta.branches[&pos.branch];
        if branch.has_gap {
            let _ = writeln!(
                io::stderr(),
                "Warning: recording paused on branch {} due to an existing recording gap.",
                pos.branch
            );
        } else if pos.applied_through_seq < branch.tip_seq {
            let overrides = store.expected(pos, false)?.fork_overrides;
            let name = store.next_branch();
            let path = store.branch_path(&name);
            create_private(&path)?;
            store.meta.fork(name, overrides);
            if let Err(e) = store.save() {
                let _ = fs::remove_file(path);
                return Err(e);
            }
        }
        store.begin()?;
        Ok(store)
    }

    fn open(ws: &Workspace, dir: &Path, mode: Mode, cap: Option<u64>) -> Result<Self> {
        let writing = mode != Mode::Read;
        let create = mode == Mode::Record;
        let touches_workspace = matches!(mode, Mode::Record | Mode::Restore);
        if touches_workspace && backends::path_in_root(&ws.root, dir)? {
            return Err(Error::denied(
                "The recording store must be outside the workspace",
            ));
        }
        let initial = if create && !dir.join("store.json").try_exists()? {
            let meta = StoreMeta::initial(ws, cap)?;
            if !dir.try_exists()? {
                if let Some(parent) = dir.parent()
                    && !parent.as_os_str().is_empty()
                {
                    fs::create_dir_all(parent)?;
                }
                private_dir(dir)?;
            }
            Some(meta)
        } else {
            None
        };
        let dir = store_dir(dir)?;
        if touches_workspace
            && (backends::path_in_root(&ws.root, &dir)? || ws.root.starts_with(&dir))
        {
            return Err(Error::denied("Store and workspace must be disjoint"));
        }
        let path = dir.join("store.json");
        match fs::symlink_metadata(&path) {
            Ok(m) if !m.is_file() || workspace::is_link(&m) => {
                return Err(Error::denied("Expected a regular non-link store.json"));
            }
            Ok(_) => (),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                if !create {
                    return Err(Error::new(
                        "not_found",
                        format!("Not a recording store: {} has no store.json", dir.display()),
                    ));
                }
            }
            Err(e) => return Err(e.into()),
        }
        let lock = if writing {
            Some(lock_store(&dir, mode)?)
        } else {
            None
        };
        let used = disk_usage(&dir)?;
        let init = create && !path.try_exists()?;
        let meta: StoreMeta = if init {
            if used != 0 {
                return Err(conflict("Expected an empty recording store"));
            }
            initial.ok_or_else(|| conflict("store.json disappeared while opening the store"))?
        } else {
            read_json(&path)?
        };
        if meta.version != 1 {
            return Err(incomplete(format!(
                "Unsupported store version {} (expected 1)",
                meta.version
            )));
        }
        if !meta.branches.contains_key(&meta.materialized.branch) {
            return Err(incomplete(format!(
                "Missing materialized branch {}",
                meta.materialized.branch
            )));
        }
        if touches_workspace && meta.workspace_root != ws.root {
            return Err(Error::denied(format!(
                "Store expects workspace {} but active --root is {}",
                meta.workspace_root.display(),
                ws.root.display()
            )));
        }
        if mode == Mode::Maintain {
            meta.check_location(&dir)?;
        }
        if cap.is_some_and(|n| n != meta.max_store_bytes) {
            return Err(Error::invalid(
                "Store byte limit differs from its original limit",
            ));
        }
        let mut store = Self {
            dir,
            meta,
            _lock: lock,
            tracked_store_bytes: used,
            next_seq: 1,
            log: None,
            dirty: false,
            effects: vec![],
            capture_failed: false,
        };
        if init {
            for sub in ["branches", "blobs", "checkpoints"] {
                private_dir(&store.dir.join(sub))?;
            }
            store.save()?;
            create_private(&store.branch_path("main"))?;
        }
        if writing && store.dir.join("pending.json").try_exists()? {
            if mode == Mode::Maintain {
                return Err(conflict("Workspace recovery pending"));
            }
            if !ws.permissions.write {
                return Err(Error::denied("Recovery requires --allow-write"));
            }
            store.recover(ws)?;
        }
        store.reconcile(touches_workspace)?;
        Ok(store)
    }

    fn branch_path(&self, name: &str) -> PathBuf {
        self.dir.join("branches").join(format!("{name}.jsonl"))
    }

    fn reconcile(&mut self, writing: bool) -> Result<()> {
        for name in self.meta.branches.keys().cloned().collect::<Vec<_>>() {
            valid_name(&name)?;
            let path = self.branch_path(&name);
            let bytes = fs::read(&path)
                .map_err(|e| incomplete(format!("Cannot read log for branch {name}: {e}")))?;
            let end = bytes.iter().rposition(|&v| v == b'\n').map_or(0, |n| n + 1);
            if end < bytes.len() && writing {
                change::replaceable(&path)?;
                File::options()
                    .write(true)
                    .open(&path)?
                    .set_len(end as u64)?;
                self.tracked_store_bytes = self
                    .tracked_store_bytes
                    .saturating_sub((bytes.len() - end) as u64);
            }
            let branch = self.meta.branches.get_mut(&name).unwrap();
            let mut tip = branch
                .fork_before_seq
                .unwrap_or(1)
                .checked_sub(1)
                .ok_or_else(|| incomplete(format!("Invalid fork sequence on branch {name}")))?;
            for row in bytes[..end].split_inclusive(|&v| v == b'\n') {
                #[derive(Deserialize)]
                struct Header {
                    seq: u64,
                    branch: String,
                    recording_gap: bool,
                }
                let header: Header = log_entry(row, &name)?;
                tip = tip
                    .checked_add(1)
                    .ok_or_else(|| incomplete(format!("Sequence overflow on branch {name}")))?;
                if header.seq != tip || header.branch != name {
                    return Err(incomplete(format!(
                        "Invalid JSONL entry in branch {name} at sequence {tip}"
                    )));
                }
                branch.has_gap |= header.recording_gap;
            }
            if tip < branch.tip_seq {
                branch.shortened = true;
                branch.has_gap = true;
            }
            if self.meta.materialized.branch == name
                && self.meta.materialized.applied_through_seq == branch.tip_seq
            {
                self.meta.materialized.applied_through_seq = tip;
            }
            branch.tip_seq = tip;
        }
        Ok(())
    }

    fn begin(&mut self) -> Result<()> {
        let name = &self.meta.materialized.branch;
        self.next_seq = self.meta.branches[name]
            .tip_seq
            .checked_add(1)
            .ok_or_else(|| incomplete(format!("Sequence overflow on branch {name}")))?;
        let path = self.branch_path(name);
        change::replaceable(&path)?;
        self.log = Some(File::options().append(true).open(path)?);
        Ok(())
    }

    fn registered_branch(&self, name: &str) -> bool {
        self.meta
            .branches
            .keys()
            .any(|b| b.eq_ignore_ascii_case(name))
    }

    fn next_branch(&self) -> String {
        (1u64..)
            .map(|n| format!("b{n}"))
            .find(|name| !self.registered_branch(name) && !self.branch_path(name).exists())
            .unwrap()
    }

    fn check_size(&self, size: u64, reserve: u64) -> Result<()> {
        if size.saturating_add(reserve) > self.meta.max_store_bytes {
            return Err(Error::limit("Recording store byte limit reached"));
        }
        Ok(())
    }

    fn atomic(&mut self, path: &Path, bytes: &[u8], reserve: u64) -> Result<()> {
        let size = self
            .tracked_store_bytes
            .checked_sub(length(path)?)
            .and_then(|n| n.checked_add(bytes.len() as u64))
            .ok_or_else(|| incomplete("Inconsistent recording store size"))?;
        self.check_size(size, reserve)?;
        write_private(path, bytes)?;
        self.tracked_store_bytes = size;
        Ok(())
    }

    fn save(&mut self) -> Result<()> {
        self.save_reserving(0)
    }

    fn save_reserving(&mut self, reserve: u64) -> Result<()> {
        let bytes = encode(&self.meta)?;
        self.atomic(&self.dir.join("store.json"), &bytes, reserve)?;
        self.dirty = false;
        Ok(())
    }

    fn blob_path(&self, hash: &str) -> Result<PathBuf> {
        if hash.len() != 64 || !hash.bytes().all(|c| c.is_ascii_hexdigit()) {
            return Err(incomplete(format!("Invalid blob hash {hash:.64}")));
        }
        Ok(self.dir.join("blobs").join(&hash[..2]).join(hash))
    }

    fn blob(&self, hash: &str) -> Result<String> {
        let invalid = || incomplete(format!("Corrupt or missing blob {hash}"));
        let data = fs::read_to_string(self.blob_path(hash)?).map_err(|_| invalid())?;
        if change::sha(&data) != hash {
            return Err(invalid());
        }
        Ok(data)
    }

    fn put(&mut self, data: &str, hash: &str) -> Result<()> {
        let path = self.blob_path(hash)?;
        if path.try_exists()? {
            self.blob(hash)?;
        } else {
            private_dir(path.parent().unwrap())?;
            self.atomic(&path, data.as_bytes(), RESERVE)?;
        }
        Ok(())
    }

    fn spill(&mut self, value: &mut Value) -> Result<Option<String>> {
        let data = value.to_string();
        if data.len() <= 8192 {
            return Ok(None);
        }
        let digest = change::sha(&data);
        self.put(&data, &digest)?;
        *value = Value::Null;
        Ok(Some(digest))
    }

    pub fn stage(&mut self, path: String, original: Option<(&str, &str)>) -> (String, FileState) {
        let before = if let Some((data, hash)) = original {
            self.capture_failed |= self.put(data, hash).is_err();
            FileState::present(data, hash)
        } else {
            FileState::default()
        };
        (path, before)
    }

    pub fn commit_effect(&mut self, (path, before): (String, FileState), new: &str, hash: &str) {
        self.capture_failed |= self.put(new, hash).is_err();
        self.effects.push(FileEffect {
            path,
            before,
            after: FileState::present(new, hash),
        });
    }

    fn append(&mut self, mut call: Invocation, mut result: Value, duration_us: u64) -> Result<()> {
        let effects = std::mem::take(&mut self.effects);
        let branch = self.meta.materialized.branch.clone();
        if std::mem::take(&mut self.capture_failed) || self.meta.branches[&branch].has_gap {
            return Err(incomplete(format!(
                "Cannot record file changes on branch {branch}"
            )));
        }
        for effect in &effects {
            if !self.meta.baselines.contains_key(&effect.path) {
                self.meta
                    .baselines
                    .insert(effect.path.clone(), effect.before.clone());
                if let Err(e) = self.save_reserving(RESERVE) {
                    self.meta.baselines.remove(&effect.path);
                    return Err(e);
                }
            }
        }
        let unknown = result["error"]["outcome_unknown"] == true;
        let failed = result["isError"] == true;
        let effect = if call.external || unknown {
            Effect::External
        } else if matches!(call.tool.as_str(), "write" | "edit") {
            Effect::WorkspaceWrite
        } else {
            Effect::PureRead
        };
        let row = CallRecord {
            seq: self.next_seq,
            branch,
            ts_unix_ms: now(),
            transport: call.transport,
            tool: call.tool,
            mcp_name: call.mcp_name,
            effect,
            args_blob: self.spill(&mut call.args)?,
            args_inline: call.args,
            ok: !failed && result["ok"] != false,
            error_code: if failed {
                Some("backend_error".into())
            } else {
                result["error"]["code"].as_str().map(str::to_owned)
            },
            outcome_unknown: unknown,
            duration_us,
            result_blob: self.spill(&mut result)?,
            result_inline: result,
            file_effects: effects,
            recording_gap: false,
            replay_origin: call.origin,
        };
        self.line(encode(&row)?, RESERVE)
    }

    fn line(&mut self, mut bytes: Vec<u8>, reserve: u64) -> Result<()> {
        bytes.push(b'\n');
        let size = self.tracked_store_bytes + bytes.len() as u64;
        self.check_size(size, reserve)?;
        self.log
            .as_mut()
            .ok_or_else(|| incomplete("Recording log is not open"))?
            .write_all(&bytes)?;
        self.tracked_store_bytes = size;
        let pos = &mut self.meta.materialized;
        pos.applied_through_seq = self.next_seq;
        self.meta.branches.get_mut(&pos.branch).unwrap().tip_seq = self.next_seq;
        self.next_seq += 1;
        self.dirty = true;
        Ok(())
    }

    fn gap(&mut self) {
        let name = &self.meta.materialized.branch;
        let branch = self.meta.branches.get_mut(name).unwrap();
        if branch.has_gap {
            return;
        }
        branch.has_gap = true;
        let marker = json!({"branch":name,"seq":self.next_seq,"recording_gap":true});
        let _ = self.line(marker.to_string().into_bytes(), 40);
        self.dirty = true;
        let _ = self.save();
        let _ = writeln!(
            io::stderr(),
            "Warning: recording gap on branch {}. Recording is paused.",
            self.meta.materialized.branch
        );
    }
}
