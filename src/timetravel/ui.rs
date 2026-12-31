use super::*;

const PAGE: &str = include_str!("timeline.html");

pub(super) fn export(ws: &Workspace, dir: &Path, flags: &[String]) -> Result<Value> {
    let dir = store_dir(dir)?;
    let out = match flags {
        [] => dir.join("timeline.html"),
        [flag, name] if flag == "--out" && !name.is_empty() => PathBuf::from(name),
        _ => return Err(Error::invalid("Use replay ui STORE [--out FILE]")),
    };
    let inside = backends::path_in_root(&dir, &out)?;
    let mode = if inside { Mode::Maintain } else { Mode::Read };
    let mut store = Recorder::open(ws, &dir, mode, None)?;
    if !flags.is_empty()
        && (backends::path_in_root(&ws.root, &out)?
            || backends::path_in_root(&store.meta.workspace_root, &out)?)
    {
        return Err(Error::denied(
            "Timeline output must be outside the workspace",
        ));
    }
    let name = out
        .file_name()
        .ok_or_else(|| Error::invalid("Expected an output file"))?;
    let parent = out
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let parent = parent.canonicalize().map_err(|e| {
        if e.kind() == io::ErrorKind::NotFound {
            Error::new(
                "not_found",
                format!(
                    "Output parent directory does not exist: {}",
                    parent.display()
                ),
            )
        } else {
            e.into()
        }
    })?;
    if !parent.is_dir() {
        return Err(Error::invalid("Expected a directory for the output parent"));
    }
    let path = parent.join(name);
    if let Ok(meta) = path.symlink_metadata()
        && (!meta.is_file() || workspace::is_link(&meta))
    {
        return Err(Error::denied("Expected a regular output file"));
    }
    // Never replace a log, checkpoint, lock, or other store internals.
    if inside
        && (parent != dir
            || path
                .extension()
                .is_none_or(|s| !s.eq_ignore_ascii_case("html")))
    {
        return Err(Error::denied(
            "Use an HTML file at the top level of the store",
        ));
    }
    let payload = store
        .timeline()?
        .to_string()
        .replace('&', "\\u0026")
        .replace('<', "\\u003c")
        .replace('>', "\\u003e")
        .replace('\u{2028}', "\\u2028")
        .replace('\u{2029}', "\\u2029");
    let page = PAGE.replacen("/*TIMELINE_DATA*/", &payload, 1);
    if inside {
        store.atomic(&path, page.as_bytes(), 0).map_err(|e| {
            if e.code == "limit" {
                Error::limit(format!("Timeline would exceed the {}-byte store limit. Use --out FILE outside the store and workspace or increase the limit with replay gc STORE --max-bytes N.", store.meta.max_store_bytes))
            } else {
                e
            }
        })?;
    } else {
        write_private(&path, page.as_bytes())?;
    }
    Ok(json!({"path":path,"bytes":page.len()}))
}

fn quote(path: &Path) -> Result<String> {
    let s = path.to_string_lossy();
    if s.contains(['\r', '\n']) {
        return Err(Error::invalid(
            "Cannot copy a retry command for paths containing line breaks",
        ));
    }
    #[cfg(windows)]
    let s = s
        .strip_prefix(r"\\?\")
        .filter(|p| matches!(p.as_bytes(), [drive, b':', b'\\', ..] if drive.is_ascii_alphabetic()))
        .unwrap_or(&s);
    #[cfg(windows)]
    let s = s.replace(['\'', '\u{2018}', '\u{2019}', '\u{201a}', '\u{201b}'], "''");
    #[cfg(not(windows))]
    let s = s.replace('\'', "'\\''");
    Ok(format!("'{s}'"))
}

impl Recorder {
    fn timeline(&self) -> Result<Value> {
        let mut data = json!({
            "materialized":self.meta.materialized, "branches":self.meta.branches,
            "calls":{}, "diffs":{},
            "retry":format!("bloody-tools --root {} --allow-write replay retry {}",
                quote(&self.meta.workspace_root)?, quote(&self.dir)?)
        });
        for (name, branch) in &self.meta.branches {
            let pos = MaterializedPos {
                branch: name.clone(),
                applied_through_seq: branch.tip_seq,
            };
            let mut calls = Vec::new();
            for call in self.lineage(&pos, false)? {
                let mut detail = self.show(&call)?;
                let obj = detail.as_object_mut().unwrap();
                for key in ["args", "result"] {
                    obj.remove(&format!("{key}_inline"));
                    let mut encoded = obj[key].to_string();
                    if encoded.len() > 16384 {
                        encoded.truncate(encoded.floor_char_boundary(16384));
                        obj.insert(key.into(), format!("{encoded}… [truncated]").into());
                        obj.insert(format!("{key}_truncated"), true.into());
                    }
                }
                calls.push(detail);
            }
            data["calls"][name] = Value::Array(calls);
            if name != "main" {
                data["diffs"][name] = match self.diff("main", name) {
                    Err(err) if err.code == "incomplete_history" => json!({"error":err.message}),
                    other => other?,
                };
            }
        }
        Ok(data)
    }
}
