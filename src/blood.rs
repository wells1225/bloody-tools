use crate::child::{Captured, Managed};
use crate::workspace::{limited, text};
use crate::{Args, Error, MAX_FRAME, Reply, Result, Workspace, document, encoded_len, external};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

pub(crate) type Programs = BTreeMap<&'static str, PathBuf>;

#[derive(Default)]
pub(crate) enum Browser {
    #[default]
    Off,
    Bundled,
    File(PathBuf),
}

impl Browser {
    pub fn set(&mut self, choice: Self) -> Result<()> {
        if !matches!(self, Self::Off) {
            return Err(Error::invalid("Use --allow-browser or --browser FILE once"));
        }
        *self = choice;
        Ok(())
    }

    pub fn resolve(&self, root: &Path, writable: bool) -> Result<Option<PathBuf>> {
        let path = match self {
            Self::Off => return Ok(None),
            Self::File(path) => path.clone(),
            Self::Bundled => bundle(root, writable)
                .and_then(|dir| bundled_file(&dir, "blood-browser"))
                .ok_or_else(|| Error::denied("No usable bundled Blood Browser. Install outside the writable workspace or use --browser FILE."))?,
        };
        external::resolve(&path, root, writable).map(Some)
    }
}

pub(crate) fn bundle(root: &Path, writable: bool) -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?.canonicalize().ok()?;
    let dir = exe.parent()?.join("blood");
    let meta = dir.symlink_metadata().ok()?;
    (meta.is_dir() && !crate::workspace::is_link(&meta) && !(writable && dir.starts_with(root)))
        .then_some(dir)
}

pub(crate) fn bundled_file(dir: &Path, name: &str) -> Option<PathBuf> {
    let path = dir.join(format!("{name}{}", std::env::consts::EXE_SUFFIX));
    let meta = path.symlink_metadata().ok()?;
    (meta.is_file() && !crate::workspace::is_link(&meta)).then_some(path)
}

pub(crate) fn bundled_dir(explicit: Option<&Path>, root: &Path) -> Option<PathBuf> {
    if let Some(dir) = explicit {
        if !dir.is_absolute() || !dir.is_dir() {
            return None;
        }
        return dir.canonicalize().ok();
    }
    bundle(root, false)
}

pub(crate) fn programs(explicit: Option<&Path>, root: &Path, writable: bool) -> Result<Programs> {
    let mut programs = Programs::new();
    let Some(dir) = explicit
        .map(Path::to_path_buf)
        .or_else(|| bundle(root, writable))
    else {
        return Ok(programs);
    };
    if !dir.is_absolute() || !dir.is_dir() {
        return Err(Error::invalid(
            "Use an existing absolute Blood tools directory",
        ));
    }
    let dir = dir.canonicalize()?;
    if writable && dir.starts_with(root) {
        return Err(Error::denied(
            "Keep Blood utilities outside the writable workspace",
        ));
    }
    for (tool, program) in [
        ("csv", "bcsv"),
        ("toml", "btoml"),
        ("sort", "bsort"),
        ("array", "bjq"),
    ] {
        if explicit.is_some() {
            let path = dir.join(format!("{program}{}", std::env::consts::EXE_SUFFIX));
            if path.try_exists()? {
                programs.insert(tool, external::resolve(&path, root, writable)?);
            }
        } else if let Some(path) = bundled_file(&dir, program)
            && let Ok(path) = external::resolve(&path, root, writable)
        {
            programs.insert(tool, path);
        }
    }
    if explicit.is_some() && programs.is_empty() {
        return Err(Error::invalid(
            "Expected bcsv, btoml, bsort or bjq in --blood DIR",
        ));
    }
    Ok(programs)
}

fn option(value: &str) -> Result<&str> {
    if value.trim().is_empty()
        || value.starts_with('-')
        || value.len() > 512
        || value.chars().any(char::is_control)
    {
        return Err(Error::invalid(
            "Use 1 to 512 bytes on one line without a leading dash",
        ));
    }
    Ok(value)
}

fn output(ws: &Workspace, args: &Args, name: &str, flags: &[&str]) -> Result<String> {
    let program = ws
        .blood
        .get(name)
        .ok_or_else(|| Error::denied("Enable the matching utility with --blood DIR"))?;
    let file = ws.open(args.path())?;
    ws.backends.disconnect_if_exclusive();
    let max = if matches!(name, "array" | "toml") {
        256 * 1024
    } else {
        MAX_FRAME
    };
    let mut input = limited(file, max)?;
    if input.starts_with(b"\xef\xbb\xbf") {
        input.drain(..3);
    }
    let source = text(&input)?;
    if name == "array" {
        if !source.trim_start().starts_with('[') {
            return Err(Error::invalid("Expected a JSON array"));
        }
        document::select(&input, "", document::Projection::Check)?;
    }
    let mut cmd = Command::new(program);
    let _scratch = external::isolate(&mut cmd, "brisk-data-")?;
    cmd.args(flags);
    let deadline = Instant::now() + Duration::from_secs(5);
    match Managed::capture(cmd, Some(input), args.bytes() + 2, deadline, || {
        Error::new("timeout", "Blood utility exceeded five seconds")
    })? {
        Captured::Truncated(_) => Err(too_large()),
        Captured::Complete(status, body) if status.success() => {
            String::from_utf8(body).map_err(|_| invalid_output())
        }
        Captured::Complete(status, _) => Err(Error::new(
            "blood",
            format!("{name} failed ({status}). Check input, selection and utility version."),
        )),
    }
}

fn too_large() -> Error {
    Error::limit("Result exceeds the byte budget. Increase bytes or narrow the selection")
}

fn invalid_output() -> Error {
    Error::new("blood", "Invalid output from Blood utility")
}

fn structured(args: &Args, data: Value) -> Result<Reply> {
    if encoded_len(&data) > args.bytes() {
        return Err(too_large());
    }
    Ok(Reply::new(data))
}

fn lines(args: &Args, body: String) -> Result<Reply> {
    if body.len() > args.bytes() {
        return Err(too_large());
    }
    Ok(Reply::new(body))
}

fn stats(body: &str) -> Result<Value> {
    let mut lines = body.lines();
    let keys = "count,sum,min,max,mean,stddev";
    if lines.next() != Some(keys) {
        return Err(invalid_output());
    }
    let mut values = lines.next().ok_or_else(invalid_output)?.split(',');
    let mut result = json!({});
    for key in keys.split(',') {
        let value = values.next().ok_or_else(invalid_output)?;
        if value.is_empty() && key != "count" {
            result[key] = Value::Null;
        } else {
            result[key] = Value::Number(value.parse().map_err(|_| invalid_output())?);
        }
    }
    if values.next().is_some() || lines.next().is_some() || !result["count"].is_u64() {
        return Err(invalid_output());
    }
    Ok(result)
}

pub(crate) fn csv(ws: &Workspace, args: &Args) -> Result<Reply> {
    let action = args.get("action").unwrap_or("count");
    let mut flags = vec!["--jobs", "1", "--strict"];
    if args.flag("tsv") {
        flags.push("--tsv");
    }
    flags.push(if action == "rows" { "to-json" } else { action });
    match (action, args.get("column")) {
        ("stats" | "select", Some(column)) => flags.push(option(column)?),
        ("stats" | "select", None) => {
            return Err(Error::invalid("Provide a column for stats or select"));
        }
        (_, Some(_)) => return Err(Error::invalid("Column applies to stats or select only")),
        _ => {}
    }
    let body = output(ws, args, "csv", &flags)?;
    let data = match action {
        "select" => return lines(args, body),
        "count" => {
            let (rows, columns) = body
                .trim_end()
                .split_once('\t')
                .ok_or_else(invalid_output)?;
            let rows = rows.parse::<u64>().map_err(|_| invalid_output())?;
            let columns = columns.parse::<u64>().map_err(|_| invalid_output())?;
            json!({"rows":rows,"columns":columns})
        }
        "stats" => stats(&body)?,
        _ => {
            let rows = format!("[{}]", body.trim_end().replace('\n', ","));
            let data = document::parse(rows.as_bytes())?;
            if !data
                .as_array()
                .is_some_and(|rows| rows.iter().all(Value::is_object))
            {
                return Err(invalid_output());
            }
            data
        }
    };
    structured(args, data)
}

pub(crate) fn toml(ws: &Workspace, args: &Args) -> Result<Reply> {
    let mut flags = vec![];
    if args.flag("tagged") {
        flags.push("--tagged");
    }
    if let Some(path) = args.get("get") {
        flags.extend(["--get", option(path)?]);
    }
    let body = output(ws, args, "toml", &flags)?;
    structured(args, document::parse(body.as_bytes())?)
}

pub(crate) fn sort(ws: &Workspace, args: &Args) -> Result<Reply> {
    let mut flags = vec!["--parallel=1", "-S", "2M"];
    match args.text("order") {
        "number" => flags.push("-n"),
        "size" => flags.push("-h"),
        "version" => flags.push("-V"),
        _ => {}
    }
    let field;
    if args.has("field") {
        let n = args.num("field", 1);
        field = format!("-k{n},{n}");
        flags.extend(["-b", &field]);
    }
    if args.flag("reverse") {
        flags.push("-r");
    }
    if args.flag("unique") {
        flags.push("-u");
    }
    lines(args, output(ws, args, "sort", &flags)?)
}

pub(crate) fn array(ws: &Workspace, args: &Args) -> Result<Reply> {
    let field = args.get("field");
    let filter = match (args.get("action").unwrap_or("sort"), field.is_some()) {
        ("sort", false) => "sort",
        ("unique", false) => "unique",
        ("sort", true) => "sort_by(.[$field])",
        ("unique", true) => "unique_by(.[$field])",
        ("group", true) => "group_by(.[$field])",
        ("pluck", true) => "map(.[$field])",
        _ => return Err(Error::invalid("Provide a field for group or pluck")),
    };
    let mut flags = vec!["-c"];
    if let Some(field) = field {
        flags.extend(["--arg", "field", option(field)?]);
    }
    flags.extend(["--", filter]);
    let body = output(ws, args, "array", &flags)?;
    let data = document::parse(body.as_bytes())?;
    if !data.is_array() {
        return Err(invalid_output());
    }
    structured(args, data)
}
