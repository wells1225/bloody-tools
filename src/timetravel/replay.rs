use super::*;
use crate::{Args, catalog, execute, protocol};

#[derive(Default)]
struct Options {
    branch: Option<String>,
    name: Option<String>,
    force: bool,
    downstream: bool,
    rebind: bool,
    skip: bool,
    args: Option<Value>,
    patches: Vec<(String, Option<Value>)>,
}

fn parse_json(s: &str) -> Result<Value> {
    serde_json::from_str(s).map_err(|_| Error::invalid("Expected JSON"))
}

impl Options {
    fn parse(command: &str, flags: &[String]) -> Result<Self> {
        let mut o = Self::default();
        let retry = command == "retry";
        let mut it = flags.iter();
        let mut externals = false;
        while let Some(flag) = it.next() {
            let mut value = || {
                it.next()
                    .ok_or_else(|| Error::invalid(format!("Missing value for {flag}")))
            };
            match flag.as_str() {
                "--force" if matches!(command, "rewind" | "retry" | "checkout") => o.force = true,
                "--branch"
                    if matches!(command, "list" | "show" | "retry" | "rewind")
                        && o.branch.is_none() =>
                {
                    o.branch = Some(value()?.clone())
                }
                "--name" if retry && o.name.is_none() => o.name = Some(value()?.clone()),
                "--replay-downstream" if retry => o.downstream = true,
                "--rebind-expect" if retry => o.rebind = true,
                "--externals" if retry && !externals => {
                    externals = true;
                    o.skip = match value()?.as_str() {
                        "stub" => false,
                        "skip" => true,
                        _ => return Err(Error::invalid("Use --externals stub or skip")),
                    }
                }
                "--args" if retry && o.args.is_none() && o.patches.is_empty() => {
                    let args = parse_json(value()?)?;
                    if !args.is_object() {
                        return Err(Error::invalid("Expected an arguments object"));
                    }
                    o.args = Some(args);
                }
                "--unset" if retry && o.args.is_none() => {
                    let key = value()?;
                    if key.is_empty() {
                        return Err(Error::invalid("Expected a non-empty key for --unset"));
                    }
                    o.patches.push((key.clone(), None));
                }
                "--set" | "--set-json" if retry && o.args.is_none() => {
                    let (key, v) = value()?
                        .split_once('=')
                        .filter(|(key, _)| !key.is_empty())
                        .ok_or_else(|| {
                            Error::invalid(format!("Expected K=V with a non-empty key for {flag}"))
                        })?;
                    let v = if flag == "--set" {
                        Value::from(v)
                    } else {
                        parse_json(v)?
                    };
                    o.patches.push((key.into(), Some(v)));
                }
                _ => return Err(Error::invalid(format!("Invalid replay option {flag:.80}"))),
            }
        }
        Ok(o)
    }

    fn patch(&self, args: &mut Value) -> Result<()> {
        if let Some(replacement) = &self.args {
            *args = replacement.clone();
        }
        if !self.patches.is_empty() {
            let object = args
                .as_object_mut()
                .ok_or_else(|| Error::invalid("Use --args to supply an object"))?;
            for (key, v) in &self.patches {
                if let Some(v) = v {
                    object.insert(key.clone(), v.clone());
                } else {
                    object.remove(key);
                }
            }
        }
        Ok(())
    }
}

pub(crate) fn run(ws: &mut Workspace, words: &[String]) -> Result<Value> {
    let [command, dir, rest @ ..] = words else {
        return Err(Error::invalid("Use replay SUBCOMMAND STORE ..."));
    };
    let command = command.as_str();
    let dir = Path::new(dir);
    let mode = match command {
        "ui" => return ui::export(ws, dir, rest),
        "gc" => return Recorder::open(ws, dir, Mode::Maintain, None)?.gc(rest),
        "delete" => {
            let [branch] = rest else {
                return Err(Error::invalid("Use replay delete STORE BRANCH"));
            };
            valid_name(branch)?;
            return Recorder::open(ws, dir, Mode::Maintain, None)?.delete(branch);
        }
        "diff" => {
            let [left, right] = rest else {
                return Err(Error::invalid("Use replay diff STORE BRANCH_A BRANCH_B"));
            };
            return Recorder::open(ws, dir, Mode::Read, None)?.diff(left, right);
        }
        "branches" if rest.is_empty() => {
            let store = Recorder::open(ws, dir, Mode::Read, None)?;
            return Ok(
                json!({"branches":store.meta.branches,"materialized":store.meta.materialized,
                    "store_bytes":store.tracked_store_bytes,"max_store_bytes":store.meta.max_store_bytes}),
            );
        }
        "branches" => return Err(Error::invalid("Use replay branches STORE")),
        "list" | "show" => Mode::Read,
        "rewind" | "checkout" | "retry" => Mode::Restore,
        _ => return Err(Error::invalid("Unknown replay command")),
    };
    if mode == Mode::Restore && !ws.permissions.write {
        return Err(Error::denied("Replay requires --allow-write"));
    }
    let (target, flags) = if command == "list" {
        ("", rest)
    } else {
        let (v, flags) = rest
            .split_first()
            .ok_or_else(|| Error::invalid("Missing replay target"))?;
        (v.as_str(), flags)
    };
    let opts = Options::parse(command, flags)?;
    let mut store = Recorder::open(ws, dir, mode, None)?;
    let branch = if command == "checkout" {
        target
    } else {
        opts.branch
            .as_deref()
            .unwrap_or(&store.meta.materialized.branch)
    };
    let end = store.tip(branch)?;
    let tip = end.applied_through_seq;
    if command == "checkout" {
        store.restore(ws, end, opts.force, Restore::Checkout)?;
        return Ok(json!({"materialized":store.meta.materialized}));
    }
    let calls = store.lineage(&end, mode == Mode::Restore)?;
    if command == "list" {
        let items = calls
            .iter()
            .map(|c| {
                let files: Vec<_> = c.file_effects.iter().map(|f| &f.path).collect();
                json!({
                    "seq": c.seq, "branch": c.branch, "tool": c.tool, "effect": c.effect,
                    "ok": c.ok, "error_code": c.error_code, "duration_us": c.duration_us,
                    "recording_gap": c.recording_gap, "files": files
                })
            })
            .collect();
        return Ok(Value::Array(items));
    }
    let seq = target
        .parse::<u64>()
        .ok()
        .filter(|&seq| seq > 0 && seq <= tip)
        .ok_or_else(|| {
            if tip == 0 {
                Error::invalid(format!("Branch {branch} is empty"))
            } else {
                Error::invalid(format!(
                    "Expected a sequence number in 1..={tip} on branch {branch}"
                ))
            }
        })?;
    let before = MaterializedPos {
        branch: end.branch,
        applied_through_seq: seq - 1,
    };
    let selected = &calls[(seq - 1) as usize..];
    match command {
        "show" => store.show(&selected[0]),
        "rewind" => {
            store.restore(ws, before, opts.force, Restore::Rewind)?;
            Ok(json!({"materialized":store.meta.materialized}))
        }
        "retry" => store.retry(ws, before, selected, &opts),
        _ => unreachable!(),
    }
}

impl Recorder {
    fn tip(&self, branch: &str) -> Result<MaterializedPos> {
        valid_name(branch)?;
        let meta = self
            .meta
            .branches
            .get(branch)
            .ok_or_else(|| Error::invalid(format!("Unknown branch {branch}")))?;
        Ok(MaterializedPos {
            branch: branch.into(),
            applied_through_seq: meta.tip_seq,
        })
    }

    // Walk toward the root with a monotonically shrinking upper bound. A
    // grandchild can fork earlier than the point its parent diverged.
    fn ancestry<'a>(
        &'a self,
        pos: &'a MaterializedPos,
        require_complete: bool,
    ) -> Result<Vec<(&'a str, u64)>> {
        let mut name = &pos.branch;
        let mut through = pos.applied_through_seq;
        let mut chain = vec![];
        loop {
            let branch = self
                .meta
                .branches
                .get(name)
                .ok_or_else(|| incomplete(format!("Missing parent branch {name}")))?;
            if chain.len() >= self.meta.branches.len() {
                return Err(incomplete(format!("Circular ancestry on branch {name}")));
            }
            if through > branch.tip_seq {
                return Err(incomplete(format!("Truncated log on branch {name}")));
            }
            if require_complete && branch.has_gap {
                return Err(branch.gap_error(name));
            }
            chain.push((name.as_str(), through));
            match (&branch.parent, branch.fork_before_seq) {
                (Some(parent), Some(fork)) if fork > 0 => {
                    through = through.min(fork - 1);
                    name = parent;
                }
                (None, None) => break,
                _ => return Err(incomplete(format!("Invalid fork on branch {name}"))),
            }
        }
        chain.reverse();
        Ok(chain)
    }

    pub(super) fn lineage(
        &self,
        pos: &MaterializedPos,
        require_complete: bool,
    ) -> Result<Vec<CallRecord>> {
        let mut calls = vec![];
        for (name, limit) in self.ancestry(pos, require_complete)? {
            if calls.len() as u64 >= limit {
                continue;
            }
            let bytes = fs::read(self.branch_path(name))?;
            for row in bytes.split_inclusive(|&v| v == b'\n') {
                if calls.len() as u64 >= limit {
                    break;
                }
                let call: CallRecord = log_entry(row, name)?;
                if call.seq != calls.len() as u64 + 1
                    || call.branch != name
                    || (require_complete && call.recording_gap)
                {
                    return Err(incomplete(format!(
                        "Invalid JSONL entry in branch {name} at sequence {}",
                        call.seq
                    )));
                }
                calls.push(call);
            }
        }
        if calls.len() as u64 != pos.applied_through_seq {
            return Err(incomplete(format!(
                "Truncated log on branch {}",
                pos.branch
            )));
        }
        Ok(calls)
    }

    fn resolve(&self, inline: &Value, blob: &Option<String>) -> Result<Value> {
        match blob {
            Some(hash) => self.json_blob(hash),
            None => Ok(inline.clone()),
        }
    }

    fn json_blob(&self, hash: &str) -> Result<Value> {
        serde_json::from_str(&self.blob(hash)?)
            .map_err(|_| incomplete(format!("Invalid JSON in blob {hash}")))
    }

    fn contents(&self, state: &FileState) -> Result<Option<String>> {
        if !state.exists {
            return if state == &FileState::default() {
                Ok(None)
            } else {
                Err(incomplete("Unexpected blob for absent file"))
            };
        }
        let hash = state
            .blob
            .as_ref()
            .ok_or_else(|| incomplete("Missing file blob reference"))?;
        if state.sha256.as_ref() != Some(hash) || state.bytes > change::MAX_FILE {
            return Err(incomplete(format!("Invalid file metadata for blob {hash}")));
        }
        let text = self.blob(hash)?;
        if text.len() != state.bytes {
            return Err(incomplete(format!("Size mismatch for blob {hash}")));
        }
        workspace::text(text.as_bytes())?;
        Ok(Some(text))
    }

    fn file_diff(&self, path: &str, before: &FileState, after: &FileState) -> Result<Value> {
        let old = self.contents(before)?;
        let new = self.contents(after)?;
        let left = if old.is_some() { path } else { "/dev/null" };
        let right = if new.is_some() { path } else { "/dev/null" };
        let reply = change::compare(
            left,
            right,
            old.as_deref().unwrap_or_default(),
            new.as_deref().unwrap_or_default(),
            crate::MAX_TEXT,
        )?;
        let mut diff = reply.data["diff"].clone();
        if before.exists != after.exists && diff == "" {
            diff = format!("--- {left}\n+++ {right}\n").into();
        }
        Ok(
            json!({"path":path, "before":before, "after":after, "diff":diff, "truncated":reply.truncated}),
        )
    }

    pub(super) fn show(&self, call: &CallRecord) -> Result<Value> {
        let mut detail = json!(call);
        detail["args"] = self.resolve(&call.args_inline, &call.args_blob)?;
        detail["result"] = self.resolve(&call.result_inline, &call.result_blob)?;
        for (i, e) in call.file_effects.iter().enumerate() {
            detail["file_effects"][i] = self.file_diff(&e.path, &e.before, &e.after)?;
        }
        Ok(detail)
    }

    pub(super) fn diff(&self, a: &str, b: &str) -> Result<Value> {
        let (left, right) = (self.tip(a)?, self.tip(b)?);
        let x = self.lineage(&left, true)?;
        let y = self.lineage(&right, true)?;
        let shared = x
            .iter()
            .zip(&y)
            .take_while(|(l, r)| l.branch == r.branch)
            .count();
        let total = x.len().max(y.len());
        let mut calls = Vec::with_capacity(total);
        for i in 0..total {
            let (l, r) = (x.get(i), y.get(i));
            let (args_changed, result_changed) = match (l, r) {
                (Some(l), Some(r)) => (
                    l.args_blob != r.args_blob || l.args_inline != r.args_inline,
                    l.result_blob != r.result_blob || l.result_inline != r.result_inline,
                ),
                _ => (true, true),
            };
            calls.push(
                json!({"seq":i+1,"a":l.map(CallRecord::summary),"b":r.map(CallRecord::summary),
                "args_changed":args_changed,"result_changed":result_changed}),
            );
        }
        let old = self.states(&left, true, &x)?;
        let new = self.states(&right, true, &y)?;
        let mut files = vec![];
        for (path, before) in &old {
            let after = new
                .get(path)
                .ok_or_else(|| incomplete(format!("Missing baseline for {path}")))?;
            if before != after {
                files.push(self.file_diff(path, before, after)?);
            }
        }
        Ok(json!({"branch_a":a, "branch_b":b,"shared_prefix":shared,
            "first_divergence_seq":(shared < total).then_some(shared + 1),"calls":calls,"files":files}))
    }

    pub(super) fn expected(&self, pos: &MaterializedPos, head: bool) -> Result<ResolvedState> {
        let tip = self.tip(&pos.branch)?;
        let ancestry = self.ancestry(&tip, true)?;
        let calls = self.lineage(&tip, true)?;
        let mut files = self.states(pos, head, &calls)?;
        // The first later observation wins. Ancestry clips each parent at the
        // fork, so its calls precede the child's overrides and then its calls.
        let mut first_before = BTreeMap::new();
        let mut cursor = pos.applied_through_seq;
        for (name, limit) in ancestry {
            let branch = &self.meta.branches[name];
            if let Some(fork) = branch.fork_before_seq
                && fork - 1 > pos.applied_through_seq
                && fork - 1 <= limit
            {
                for (path, state) in &branch.fork_overrides {
                    first_before.entry(path).or_insert(state);
                }
            }
            if limit > cursor {
                for call in &calls[cursor as usize..limit as usize] {
                    for effect in &call.file_effects {
                        first_before.entry(&effect.path).or_insert(&effect.before);
                    }
                }
                cursor = limit;
            }
        }
        let mut fork_overrides = Files::new();
        for (path, before) in first_before {
            let applied = files
                .get_mut(path)
                .ok_or_else(|| incomplete(format!("Missing baseline for {path}")))?;
            if applied != before {
                applied.clone_from(before);
                fork_overrides.insert(path.clone(), before.clone());
            }
        }
        Ok(ResolvedState {
            files,
            fork_overrides,
        })
    }

    fn states(&self, pos: &MaterializedPos, head: bool, calls: &[CallRecord]) -> Result<Files> {
        let mut files = self.meta.baselines.clone();
        let mut checkpoint_through = None;
        if head && let Some(name) = &self.meta.branches[&pos.branch].head_checkpoint {
            if *name != format!("{}-head.json", pos.branch) {
                return Err(incomplete(format!(
                    "Invalid checkpoint {name} for branch {}",
                    pos.branch
                )));
            }
            let checkpoint = Checkpoint::load(&self.dir.join("checkpoints").join(name))?;
            if checkpoint.through <= pos.applied_through_seq {
                files.extend(checkpoint.files);
                checkpoint_through = Some(checkpoint.through);
            }
        }
        let mut start = checkpoint_through.unwrap_or(0);
        for (name, limit) in self.ancestry(pos, true)? {
            let branch = &self.meta.branches[name];
            if let Some(fork) = branch.fork_before_seq
                && fork - 1 <= limit
                && checkpoint_through.is_none_or(|seq| seq < fork - 1)
            {
                files.extend(branch.fork_overrides.clone());
            }
            if limit <= start {
                continue;
            }
            for call in &calls[start as usize..limit as usize] {
                for effect in &call.file_effects {
                    *files.get_mut(&effect.path).ok_or_else(|| {
                        incomplete(format!("Missing baseline for {}", effect.path))
                    })? = effect.after.clone();
                }
            }
            start = limit;
        }
        Ok(files)
    }
}

#[derive(Serialize, Deserialize)]
struct Checkpoint {
    through: u64,
    files: Files,
}

impl Checkpoint {
    fn load(path: &Path) -> Result<Self> {
        read_json(path).map_err(|e| {
            incomplete(format!(
                "Invalid checkpoint {}: {}",
                path.display(),
                e.message
            ))
        })
    }
}

impl Recorder {
    fn delete(&mut self, name: &str) -> Result<Value> {
        if name == "main" {
            return Err(Error::denied("Cannot delete main"));
        }
        if self.meta.materialized.branch == name {
            return Err(conflict(format!(
                "Check out another branch before deleting {name}"
            )));
        }
        if let Some((child, _)) = self
            .meta
            .branches
            .iter()
            .find(|(_, b)| b.parent.as_deref() == Some(name))
        {
            return Err(conflict(format!(
                "Branch {child} depends on {name}. Delete {child} first."
            )));
        }
        self.meta
            .branches
            .remove(name)
            .ok_or_else(|| Error::invalid(format!("Unknown branch {name}")))?;
        let before = self.tracked_store_bytes;
        // Publish the new branch list before unlinking files it used to reference.
        self.save()?;
        fs::remove_file(self.branch_path(name))?;
        let head = self
            .dir
            .join("checkpoints")
            .join(format!("{name}-head.json"));
        if head.try_exists()? {
            fs::remove_file(head)?;
        }
        self.tracked_store_bytes = disk_usage(&self.dir)?;
        Ok(
            json!({"deleted_branch":name,"removed_bytes":before.saturating_sub(self.tracked_store_bytes),
            "remaining_bytes":self.tracked_store_bytes,"max_store_bytes":self.meta.max_store_bytes}),
        )
    }

    fn referenced_blobs(&self) -> Result<(std::collections::BTreeSet<String>, Vec<PathBuf>)> {
        let mut live = std::collections::BTreeSet::new();
        let mut temps = Vec::new();
        let mut retain = |hash: &str| -> Result<()> {
            self.blob_path(hash)?;
            live.insert(hash.to_ascii_lowercase());
            Ok(())
        };
        let overrides = self
            .meta
            .branches
            .values()
            .flat_map(|b| b.fork_overrides.values());
        for state in self.meta.baselines.values().chain(overrides) {
            if let Some(hash) = &state.blob {
                retain(hash)?;
            }
        }
        // Scan physical logs, including any not yet linked from store.json.
        for entry in fs::read_dir(self.dir.join("branches"))? {
            let path = entry?.path();
            if path
                .extension()
                .is_some_and(|s| s.eq_ignore_ascii_case("jsonl"))
            {
                for line in fs::read(&path)?.split_inclusive(|&c| c == b'\n') {
                    let call: CallRecord =
                        log_entry(line, &path.file_stem().unwrap().to_string_lossy())?;
                    for hash in call.args_blob.iter().chain(&call.result_blob) {
                        retain(hash)?;
                    }
                    for effect in call.file_effects {
                        for hash in effect.before.blob.iter().chain(&effect.after.blob) {
                            retain(hash)?;
                        }
                    }
                }
            }
        }
        for entry in fs::read_dir(self.dir.join("checkpoints"))? {
            let entry = entry?;
            if entry.file_name().to_string_lossy().starts_with(TEMP_PREFIX)
                && entry.file_type()?.is_file()
            {
                temps.push(entry.path());
                continue;
            }
            let checkpoint = Checkpoint::load(&entry.path())?;
            for state in checkpoint.files.values() {
                if let Some(hash) = &state.blob {
                    retain(hash)?;
                }
            }
        }
        Ok((live, temps))
    }

    fn gc(&mut self, flags: &[String]) -> Result<Value> {
        if let Some((name, branch)) = self.meta.branches.iter().find(|(_, b)| b.has_gap) {
            return Err(branch.gap_error(name));
        }
        let cap = match flags {
            [] => self.meta.max_store_bytes,
            [flag, value] if flag == "--max-bytes" => value
                .parse::<u64>()
                .ok()
                .filter(|&n| n >= 512)
                .ok_or_else(|| Error::invalid("Expected --max-bytes N >= 512"))?,
            _ => return Err(Error::invalid("Use replay gc STORE [--max-bytes N]")),
        };
        let (live, temps) = self.referenced_blobs()?;
        let mut orphans = Vec::new();
        let mut dirs = Vec::new();
        let mut reclaimed = 0;
        for path in &temps {
            reclaimed += fs::metadata(path)?.len();
        }
        for entry in fs::read_dir(self.dir.join("blobs"))? {
            let entry = entry?;
            let name = entry.file_name();
            let prefix = name.to_string_lossy();
            if !entry.file_type()?.is_dir()
                || prefix.len() != 2
                || !prefix.bytes().all(|b| b.is_ascii_hexdigit())
            {
                continue;
            }
            for blob in fs::read_dir(entry.path())? {
                let blob = blob?;
                let name = blob.file_name();
                let hash = name.to_string_lossy();
                if blob.file_type()?.is_file()
                    && hash.starts_with(prefix.as_ref())
                    && self.blob_path(&hash).is_ok()
                    && !live.contains(&hash.to_ascii_lowercase())
                {
                    reclaimed += blob.metadata()?.len();
                    orphans.push(blob.path());
                }
            }
            dirs.push(entry.path());
        }
        // A new limit can change the serialized length of the limit itself.
        self.meta.max_store_bytes = cap;
        let updated = encode(&self.meta)?;
        let current = length(&self.dir.join("store.json"))?;
        let remaining = self
            .tracked_store_bytes
            .checked_sub(reclaimed)
            .and_then(|n| n.checked_sub(current))
            .and_then(|n| n.checked_add(updated.len() as u64))
            .ok_or_else(|| incomplete("Inconsistent store size during cleanup"))?;
        if remaining > cap {
            return Err(Error::invalid(format!(
                "Remaining store requires {remaining} bytes, above the {cap}-byte limit. Increase --max-bytes or delete unused leaf branches with replay delete."
            )));
        }
        for path in orphans.iter().chain(&temps) {
            fs::remove_file(path)?;
        }
        for dir in dirs {
            if fs::read_dir(&dir)?.next().is_none() {
                fs::remove_dir(dir)?;
            }
        }
        self.tracked_store_bytes = disk_usage(&self.dir)?;
        self.save()?;
        Ok(
            json!({"removed_blobs":orphans.len(),"reclaimed_bytes":reclaimed,
            "remaining_bytes":self.tracked_store_bytes,"max_store_bytes":cap}),
        )
    }
}

#[derive(Serialize, Deserialize)]
struct Pending {
    generation: u64,
    from_materialized: MaterializedPos,
    to_materialized: MaterializedPos,
    #[serde(default)]
    created_branch: Option<String>,
    changes: Vec<FileEffect>,
}

fn current(path: &Path) -> Result<Option<String>> {
    match change::load(path) {
        Ok(text) => Ok(Some(text)),
        Err(e) if e.code == "not_found" => Ok(None),
        Err(e) => Err(e),
    }
}

fn state(text: Option<&str>) -> FileState {
    text.map(|s| FileState::present(s, &change::sha(s)))
        .unwrap_or_default()
}

enum Restore {
    Rewind,
    Checkout,
    Retry(String),
}

impl Recorder {
    fn restore(
        &mut self,
        ws: &Workspace,
        to: MaterializedPos,
        force: bool,
        mode: Restore,
    ) -> Result<()> {
        let from = self.meta.materialized.clone();
        let parent = &self.meta.branches[&from.branch];
        let at_tip = from.applied_through_seq == parent.tip_seq;
        let expected = self.expected(&from, at_tip)?;
        let target = self.expected(&to, matches!(mode, Restore::Checkout))?;
        let mut snapshot = Files::new();
        let mut changes = vec![];
        for (name, old) in &expected.files {
            let path = ws.path(name, true)?;
            let after = target
                .files
                .get(name)
                .ok_or_else(|| incomplete(format!("Missing baseline for {name}")))?;
            self.contents(after)?;
            let data = current(&path)?;
            let before = state(data.as_deref());
            if before != *old && !force {
                return Err(conflict(format!("Unrecorded changes in {name}")));
            }
            if before != *after {
                if before.exists && after.exists {
                    change::replaceable(&path)?;
                } else if let Some(hash) = &before.sha256 {
                    change::guarded_delete(&path, hash, false)?;
                }
                changes.push(FileEffect {
                    path: name.clone(),
                    before: before.clone(),
                    after: after.clone(),
                });
            }
            if let (Some(data), Some(hash)) = (data, &before.sha256) {
                self.put(&data, hash)?;
            }
            snapshot.insert(name.clone(), before);
        }
        let mut next = self.meta.clone();
        let save_head = at_tip && from != to;
        let checkpoint = if save_head || force {
            let filename = if save_head {
                format!("{}-head.json", from.branch)
            } else {
                format!(
                    "{}-{}-{}.json",
                    from.branch, from.applied_through_seq, next.generation
                )
            };
            let checkpoint = Checkpoint {
                through: from.applied_through_seq,
                files: snapshot,
            };
            let path = self.dir.join("checkpoints").join(&filename);
            if save_head {
                next.branches.get_mut(&from.branch).unwrap().head_checkpoint = Some(filename);
            }
            Some((path, encode(&checkpoint)?))
        } else {
            None
        };
        next.materialized = to;
        let created_branch = if let Restore::Retry(name) = mode {
            next.fork(name.clone(), target.fork_overrides);
            Some(name)
        } else {
            None
        };
        next.generation = next
            .generation
            .checked_add(1)
            .ok_or_else(|| incomplete("Store generation overflow"))?;
        let pending = Pending {
            generation: next.generation,
            from_materialized: from,
            to_materialized: next.materialized.clone(),
            created_branch,
            changes,
        };
        let pending_bytes = encode(&pending)?;
        let meta_bytes = encode(&next)?;
        let meta_path = self.dir.join("store.json");
        let growth = (meta_bytes.len() as u64).saturating_sub(length(&meta_path)?);
        // The journal stays on disk until the new metadata is committed.
        let mut peak = self.tracked_store_bytes;
        if let Some((path, bytes)) = &checkpoint {
            peak = peak
                .checked_sub(length(path)?)
                .and_then(|n| n.checked_add(bytes.len() as u64))
                .ok_or_else(|| incomplete("Inconsistent recording store size"))?;
        }
        let peak = peak
            .saturating_add(pending_bytes.len() as u64)
            .saturating_add(growth);
        self.check_size(peak, 0)?;
        if let Some((path, bytes)) = checkpoint {
            self.atomic(&path, &bytes, 0)?;
        }
        self.atomic(&self.dir.join("pending.json"), &pending_bytes, growth)?;
        let mut applied = 0;
        let mut created = false;
        let fork = pending
            .created_branch
            .as_ref()
            .map(|name| self.branch_path(name));
        let result = (|| {
            if let Some(path) = &fork {
                create_private(path)?;
                created = true;
            }
            for change in &pending.changes {
                self.apply(ws, change, false)?;
                applied += 1;
            }
            self.atomic(&meta_path, &meta_bytes, 0)
        })();
        if let Err(err) = result {
            if created && let Some(path) = fork {
                let _ = fs::remove_file(path);
            }
            let count = if err.outcome_unknown || err.code == "backup_retained" {
                (applied + 1).min(pending.changes.len())
            } else {
                applied
            };
            self.rollback(ws, &pending.changes[..count])?;
            self.clear_pending()?;
            return Err(err);
        }
        self.meta = next;
        self.clear_pending()
    }

    fn apply(&self, ws: &Workspace, e: &FileEffect, rollback: bool) -> Result<()> {
        let path = ws.path(&e.path, true)?;
        let (from, to) = if rollback {
            (&e.after, &e.before)
        } else {
            (&e.before, &e.after)
        };
        if rollback && state(current(&path)?.as_deref()) == *to {
            return Ok(());
        }
        if let Some(data) = self.contents(to)? {
            change::persist(&path, self.contents(from)?.as_deref(), &data)
        } else {
            change::guarded_delete(
                &path,
                from.sha256
                    .as_deref()
                    .ok_or_else(|| incomplete(format!("Missing digest for {}", e.path)))?,
                true,
            )
        }
    }

    fn rollback(&self, ws: &Workspace, changes: &[FileEffect]) -> Result<()> {
        for e in changes.iter().rev() {
            self.apply(ws, e, true).map_err(|err| {
                conflict(format!("Recovery pending for {}: {}", e.path, err.message))
            })?;
        }
        Ok(())
    }

    fn clear_pending(&mut self) -> Result<()> {
        let path = self.dir.join("pending.json");
        let size = length(&path)?;
        fs::remove_file(path)?;
        self.tracked_store_bytes = self.tracked_store_bytes.saturating_sub(size);
        Ok(())
    }

    pub(super) fn recover(&mut self, ws: &Workspace) -> Result<()> {
        let pending: Pending = read_json(&self.dir.join("pending.json"))?;
        // A crash after the metadata rename only needs journal cleanup.
        if self.meta.generation == pending.generation
            && self.meta.materialized == pending.to_materialized
        {
            return self.clear_pending();
        }
        if self.meta.generation.checked_add(1) != Some(pending.generation)
            || self.meta.materialized != pending.from_materialized
        {
            return Err(incomplete(
                "pending.json does not match the current workspace position",
            ));
        }
        self.rollback(ws, &pending.changes)?;
        if let Some(name) = pending.created_branch {
            valid_name(&name)?;
            if name != pending.to_materialized.branch {
                return Err(incomplete("Invalid new branch in pending.json"));
            }
            let path = self.branch_path(&name);
            if !self.registered_branch(&name) && path.try_exists()? {
                let size = length(&path)?;
                fs::remove_file(path)?;
                self.tracked_store_bytes = self.tracked_store_bytes.saturating_sub(size);
            }
        }
        self.clear_pending()
    }
}

impl CallRecord {
    fn summary(&self) -> Value {
        json!({"branch":self.branch,"tool":self.tool,"ok":self.ok,
            "error_code":self.error_code,"effect":self.effect})
    }

    fn external(&self) -> bool {
        self.effect == Effect::External
            || self.outcome_unknown
            || matches!(self.tool.as_str(), "browse" | "scrape")
    }

    fn rebind(&self, ws: &Workspace, args: &mut Value, origin: &mut Value) {
        if self.tool != "edit" || args["all"] == true {
            return;
        }
        let (Some(expected), Some(path), Some(old)) = (
            args["expect"].as_str(),
            args["path"].as_str(),
            args["old"].as_str(),
        ) else {
            return;
        };
        if old.is_empty()
            || self
                .file_effects
                .first()
                .and_then(|e| e.before.sha256.as_deref())
                != Some(expected)
        {
            return;
        }
        let Ok(data) = ws.path(path, false).and_then(|path| change::load(&path)) else {
            return;
        };
        // The edit handler rechecks both the digest and uniqueness at apply time.
        if let Some(first) = data.find(old)
            && data.rfind(old) == Some(first)
        {
            let digest = change::sha(&data);
            if digest != expected {
                origin["original_expect"] = expected.into();
                origin["rebound_expect"] = digest.clone().into();
                args["expect"] = digest.into();
            }
        }
    }
}

impl Recorder {
    fn retry(
        mut self,
        ws: &mut Workspace,
        before: MaterializedPos,
        calls: &[CallRecord],
        opts: &Options,
    ) -> Result<Value> {
        if calls[0].external() && (opts.args.is_some() || !opts.patches.is_empty()) {
            return Err(Error::denied(
                "Bloody Tools never re-dispatches external or uncertain calls. Edited arguments cannot produce the recorded result. Retry without parameter edits to stub or skip the call.",
            ));
        }
        let name = opts.name.clone().unwrap_or_else(|| self.next_branch());
        valid_name(&name)?;
        if self.registered_branch(&name) || self.branch_path(&name).try_exists()? {
            return Err(conflict("Branch already exists"));
        }
        let calls = if opts.downstream { calls } else { &calls[..1] };
        // Check each distinct payload before rewinding. Keep only one expanded
        // call at a time, even when many calls share a large blob.
        let mut verified = std::collections::BTreeSet::new();
        for c in calls {
            if !c.external()
                && let Ok(t) = catalog::lookup(&c.tool)
            {
                ws.check(t)?;
            }
            for hash in c
                .args_blob
                .iter()
                .chain(c.result_blob.iter().filter(|_| c.external() && !opts.skip))
            {
                if verified.insert(hash) {
                    self.json_blob(hash)?;
                }
            }
        }
        let mut first = self.resolve(&calls[0].args_inline, &calls[0].args_blob)?;
        opts.patch(&mut first)?;
        self.restore(ws, before, opts.force, Restore::Retry(name.clone()))?;
        self.begin()?;
        ws.recorder = Some(Box::new(self.into()));
        let recorder = ws.recorder.as_ref().unwrap();
        let replay = calls.iter().enumerate().try_for_each(|(i, c)| {
            let mut args = if i == 0 {
                first.take()
            } else {
                recorder.borrow().resolve(&c.args_inline, &c.args_blob)?
            };
            let mut origin = json!({"branch":c.branch,"seq":c.seq,"mode":"live"});
            let stub = if c.external() {
                origin["mode"] = if opts.skip { "skipped" } else { "stubbed" }.into();
                Some(if opts.skip {
                    json!({"ok":true,"skipped":true})
                } else {
                    recorder
                        .borrow()
                        .resolve(&c.result_inline, &c.result_blob)?
                })
            } else {
                if i > 0 && opts.rebind {
                    c.rebind(ws, &mut args, &mut origin);
                }
                None
            };
            let external = stub.is_some();
            let response = record_invocation(
                ws,
                args,
                |args| {
                    let mut call = Invocation::new("replay", &c.tool, args.clone());
                    call.origin = origin;
                    call.external = external;
                    call
                },
                |args| {
                    if let Some(stub) = stub {
                        return Ok(stub);
                    }
                    let Value::Object(args) = args else {
                        return Err(Error::invalid("Expected an arguments object"));
                    };
                    let args = Args(args);
                    if c.tool == "help" {
                        return protocol::discover(ws, &args, c.mcp_name.is_some());
                    }
                    execute(ws, catalog::lookup(&c.tool)?, &args).map(|r| r.wire())
                },
                Clone::clone,
            );
            if recorder.borrow().meta.branches[&name].has_gap {
                return Err(incomplete(format!(
                    "Recording gap on branch {name} at sequence {}",
                    c.seq
                )));
            }
            match response {
                Err(mut e) => {
                    e.message = format!("Replay diverged at seq {}: {}", c.seq, e.message);
                    Err(e)
                }
                Ok(v) if v["isError"] == true || v["ok"] == false => {
                    Err(conflict(format!("Recorded failure at seq {}", c.seq)))
                }
                _ => Ok(()),
            }
        });
        let mut recorder = ws.recorder.take().unwrap().into_inner();
        // Persist partial progress too, preserving the original divergence error.
        let saved = recorder.save();
        replay?;
        saved?;
        Ok(json!({"branch":name,"materialized":recorder.meta.materialized,"replayed":calls.len()}))
    }
}
