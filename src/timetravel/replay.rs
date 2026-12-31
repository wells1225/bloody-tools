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
        while let Some(flag) = it.next() {
            let mut value = || {
                it.next()
                    .ok_or_else(|| Error::invalid(format!("Missing value for {flag}")))
            };
            match flag.as_str() {
                "--force" if matches!(command, "rewind" | "retry" | "checkout") => o.force = true,
                "--branch" if !matches!(command, "checkout" | "branches") && o.branch.is_none() => {
                    o.branch = Some(value()?.clone())
                }
                "--name" if retry && o.name.is_none() => o.name = Some(value()?.clone()),
                "--replay-downstream" if retry => o.downstream = true,
                "--rebind-expect" if retry => o.rebind = true,
                "--externals" if retry => {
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
                "--unset" if retry && o.args.is_none() => o.patches.push((value()?.clone(), None)),
                "--set" | "--set-json" if retry && o.args.is_none() => {
                    let (key, v) = value()?
                        .split_once('=')
                        .ok_or_else(|| Error::invalid("Expected K=V"))?;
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
    let writing = match command {
        "list" | "show" | "branches" => false,
        "rewind" | "checkout" | "retry" => true,
        _ => return Err(Error::invalid("Unknown replay command")),
    };
    if writing && !ws.permissions.write {
        return Err(Error::denied("Replay requires --allow-write"));
    }
    let (target, flags) = if matches!(command, "branches" | "list") {
        ("", rest)
    } else {
        let (v, flags) = rest
            .split_first()
            .ok_or_else(|| Error::invalid("Missing replay target"))?;
        (v.as_str(), flags)
    };
    let opts = Options::parse(command, flags)?;
    let mut store = Recorder::open(ws, dir.as_ref(), writing, false, None)?;
    if command == "branches" {
        return Ok(json!({"branches":store.meta.branches,"materialized":store.meta.materialized}));
    }
    let branch = if command == "checkout" {
        target.to_owned()
    } else {
        opts.branch
            .clone()
            .unwrap_or_else(|| store.meta.materialized.branch.clone())
    };
    valid_name(&branch)?;
    let tip = store
        .meta
        .branches
        .get(&branch)
        .ok_or_else(|| Error::invalid("Unknown branch"))?
        .tip_seq;
    let end = MaterializedPos {
        branch: branch.clone(),
        applied_through_seq: tip,
    };
    if command == "checkout" {
        store.restore(ws, end, opts.force, Restore::Checkout)?;
        return Ok(json!({"materialized":store.meta.materialized}));
    }
    let calls = store.lineage(&end, writing)?;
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
        .ok_or_else(|| Error::invalid("Expected a sequence number on this branch"))?;
    let before = MaterializedPos {
        branch,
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
    // Walk toward the root with a monotonically shrinking upper bound. A
    // grandchild can fork earlier than the point its parent diverged.
    fn lineage(&self, pos: &MaterializedPos, require_complete: bool) -> Result<Vec<CallRecord>> {
        let mut name = &pos.branch;
        let mut through = pos.applied_through_seq;
        let mut chain = vec![];
        loop {
            let branch = self.meta.branches.get(name).ok_or_else(incomplete)?;
            if chain.len() >= self.meta.branches.len()
                || through > branch.tip_seq
                || (require_complete && branch.has_gap)
            {
                return Err(incomplete());
            }
            chain.push((name, through));
            match (&branch.parent, branch.fork_before_seq) {
                (Some(parent), Some(fork)) if fork > 0 => {
                    through = through.min(fork - 1);
                    name = parent;
                }
                (None, None) => break,
                _ => return Err(incomplete()),
            }
        }
        let mut calls = vec![];
        for (name, limit) in chain.into_iter().rev() {
            if calls.len() as u64 >= limit {
                continue;
            }
            let bytes = fs::read(self.branch_path(name))?;
            for row in bytes.split_inclusive(|&v| v == b'\n') {
                if calls.len() as u64 >= limit {
                    break;
                }
                let call: CallRecord = decode(row)?;
                if call.seq != calls.len() as u64 + 1
                    || call.branch != *name
                    || (require_complete && call.recording_gap)
                {
                    return Err(incomplete());
                }
                calls.push(call);
            }
        }
        if calls.len() as u64 != pos.applied_through_seq {
            return Err(incomplete());
        }
        Ok(calls)
    }

    fn resolve(&self, inline: &Value, blob: &Option<String>) -> Result<Value> {
        match blob {
            Some(hash) => decode(self.blob(hash)?.as_bytes()),
            None => Ok(inline.clone()),
        }
    }

    fn contents(&self, state: &FileState) -> Result<Option<String>> {
        if !state.exists {
            return if state == &FileState::default() {
                Ok(None)
            } else {
                Err(incomplete())
            };
        }
        let hash = state.blob.as_ref().ok_or_else(incomplete)?;
        if state.sha256.as_ref() != Some(hash) || state.bytes > change::MAX_FILE {
            return Err(incomplete());
        }
        let text = self.blob(hash)?;
        if text.len() != state.bytes {
            return Err(incomplete());
        }
        workspace::text(text.as_bytes())?;
        Ok(Some(text))
    }

    fn show(&self, call: &CallRecord) -> Result<Value> {
        let mut detail = json!(call);
        detail["args"] = self.resolve(&call.args_inline, &call.args_blob)?;
        detail["result"] = self.resolve(&call.result_inline, &call.result_blob)?;
        for (i, e) in call.file_effects.iter().enumerate() {
            let before = self.contents(&e.before)?;
            let after = self.contents(&e.after)?;
            let diff = change::compare(
                if before.is_some() {
                    &e.path
                } else {
                    "/dev/null"
                },
                &e.path,
                before.as_deref().unwrap_or_default(),
                after.as_deref().unwrap_or_default(),
                crate::MAX_TEXT,
            )?;
            detail["file_effects"][i]["diff"] = diff.data["diff"].clone();
            detail["file_effects"][i]["truncated"] = diff.truncated.into();
        }
        Ok(detail)
    }

    fn expected(&self, pos: &MaterializedPos, head: bool) -> Result<Files> {
        let mut files = self.meta.baselines.clone();
        let calls = self.lineage(pos, true)?;
        let mut start = 0;
        if head && let Some(name) = &self.meta.branches[&pos.branch].head_checkpoint {
            if *name != format!("{}-head.json", pos.branch) {
                return Err(incomplete());
            }
            let checkpoint: Checkpoint = read_json(&self.dir.join("checkpoints").join(name))?;
            if checkpoint.through <= pos.applied_through_seq {
                files.extend(checkpoint.files);
                start = checkpoint.through as usize;
            }
        }
        for call in &calls[start..] {
            for effect in &call.file_effects {
                *files.get_mut(&effect.path).ok_or_else(incomplete)? = effect.after.clone();
            }
        }
        Ok(files)
    }
}

#[derive(Serialize, Deserialize)]
struct Checkpoint {
    through: u64,
    files: Files,
}

#[derive(Serialize, Deserialize)]
struct Pending {
    generation: u64,
    from_materialized: MaterializedPos,
    to_materialized: MaterializedPos,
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
        for (name, old) in &expected {
            let path = ws.path(name, true)?;
            let after = target.get(name).ok_or_else(incomplete)?;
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
        if at_tip || force {
            let filename = if at_tip {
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
            self.atomic(
                &self.dir.join("checkpoints").join(&filename),
                &serde_json::to_vec(&checkpoint).map_err(|_| incomplete())?,
                0,
            )?;
            if at_tip {
                next.branches.get_mut(&from.branch).unwrap().head_checkpoint = Some(filename);
            }
        }
        next.materialized = to;
        let fork = if let Restore::Retry(name) = mode {
            let path = self.branch_path(&name);
            next.fork(name);
            Some(path)
        } else {
            None
        };
        next.generation = next.generation.checked_add(1).ok_or_else(incomplete)?;
        let pending = Pending {
            generation: next.generation,
            from_materialized: from,
            to_materialized: next.materialized.clone(),
            changes,
        };
        let meta_bytes = serde_json::to_vec(&next).map_err(|_| incomplete())?;
        let meta_path = self.dir.join("store.json");
        let growth = (meta_bytes.len() as u64).saturating_sub(length(&meta_path)?);
        self.atomic(
            &self.dir.join("pending.json"),
            &serde_json::to_vec(&pending).map_err(|_| incomplete())?,
            growth,
        )?;
        let mut applied = 0;
        let mut created = false;
        let result = (|| {
            if let Some(path) = &fork {
                File::create_new(path)?;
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
            change::guarded_delete(&path, from.sha256.as_deref().ok_or_else(incomplete)?, true)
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
        self.tracked_store_bytes -= size;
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
            return Err(incomplete());
        }
        self.rollback(ws, &pending.changes)?;
        self.clear_pending()
    }
}

impl CallRecord {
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
        let name = opts.name.clone().unwrap_or_else(|| self.next_branch());
        valid_name(&name)?;
        if self
            .meta
            .branches
            .keys()
            .any(|b| b.eq_ignore_ascii_case(&name))
            || self.branch_path(&name).try_exists()?
        {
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
                    decode::<Value>(self.blob(hash)?.as_bytes())?;
                }
            }
        }
        let mut first = self.resolve(&calls[0].args_inline, &calls[0].args_blob)?;
        opts.patch(&mut first)?;
        self.restore(ws, before, opts.force, Restore::Retry(name.clone()))?;
        self.begin()?;
        ws.recorder = Some(Box::new(self.into()));
        let recorder = ws.recorder.as_ref().unwrap();
        for (i, c) in calls.iter().enumerate() {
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
                return Err(incomplete());
            }
            match response {
                Err(mut e) => {
                    e.message = format!("Replay diverged at seq {}: {}", c.seq, e.message);
                    return Err(e);
                }
                Ok(v) if v["isError"] == true || v["ok"] == false => {
                    return Err(conflict(format!("Recorded failure at seq {}", c.seq)));
                }
                _ => (),
            }
        }
        let recorder = recorder.borrow();
        Ok(json!({"branch":name,"materialized":recorder.meta.materialized,"replayed":calls.len()}))
    }
}
