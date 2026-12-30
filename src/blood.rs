use crate::child::{Captured, Managed};
use crate::workspace::{limited, text};
use crate::{
    Args, Error, MAX_FRAME, Page, Reply, Result, Workspace, data, document, encoded_len, external,
    search,
};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashSet};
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
        ("fuzzy", "bfzf"),
        ("yaml", "brisk-yaml"),
        ("markdown", "brisk-markdown"),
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
            "Expected bcsv, btoml, bsort, bjq, bfzf, brisk-yaml or brisk-markdown in --blood DIR",
        ));
    }
    Ok(programs)
}

fn literal(value: &str) -> Result<&str> {
    if value.len() > 512 || value.chars().any(char::is_control) {
        return Err(Error::invalid(
            "Use up to 512 bytes without control characters",
        ));
    }
    Ok(value)
}

fn option(value: &str) -> Result<&str> {
    if value.trim().is_empty() || value.starts_with('-') {
        return Err(Error::invalid(
            "Use 1 to 512 bytes on one line without a leading dash",
        ));
    }
    literal(value)
}

fn file_input(ws: &Workspace, args: &Args, name: &str) -> Result<Vec<u8>> {
    let file = ws.open(args.path())?;
    let max = if matches!(name, "array" | "toml" | "yaml") {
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
    Ok(input)
}

fn run(ws: &Workspace, name: &str, flags: &[&str], input: Vec<u8>, max: usize) -> Result<String> {
    let program = ws
        .blood
        .get(name)
        .ok_or_else(|| Error::denied("Enable the matching utility with --blood DIR"))?;
    ws.backends.disconnect_if_exclusive();
    let mut cmd = Command::new(program);
    let _scratch = external::isolate(&mut cmd, "brisk-data-")?;
    cmd.args(flags);
    let deadline = Instant::now() + Duration::from_secs(5);
    match Managed::capture(cmd, Some(input), max, deadline, || {
        Error::new("timeout", "Blood utility exceeded five seconds")
    })? {
        Captured::Truncated(_) => Err(too_large()),
        Captured::Complete(status, body) if status.success() => {
            String::from_utf8(body).map_err(|_| invalid_output())
        }
        Captured::Complete(status, body)
            if name == "fuzzy" && status.code() == Some(1) && body.is_empty() =>
        {
            Ok(String::new())
        }
        Captured::Complete(status, _) => Err(match (name, status.code()) {
            ("yaml" | "markdown", Some(3)) => Error::new("not_found", "Selection does not exist"),
            ("yaml", Some(4)) => Error::invalid(
                "Multiple YAML documents. Choose one with --doc N (doc in JSON), starting at 0",
            ),
            ("markdown", Some(4)) => {
                Error::new("ambiguous", "Multiple headings match. Select by index")
            }
            ("yaml" | "markdown", Some(5)) => Error::limit("Blood document limit exceeded"),
            ("yaml", Some(6)) => Error::new(
                "blood",
                "YAML contains a non-finite number. Quote the value to read it as text",
            ),
            _ => Error::new(
                "blood",
                format!("{name} failed ({status}). Check input, selection and utility version."),
            ),
        }),
    }
}

fn output(ws: &Workspace, args: &Args, name: &str, flags: &[&str]) -> Result<String> {
    let input = file_input(ws, args, name)?;
    run(ws, name, flags, input, args.bytes() + 2)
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
    if action != "slice" && (args.has("start") || args.has("len")) {
        return Err(Error::invalid("Start and len apply to slice only"));
    }
    if action != "filter" && (args.has("op") || args.has("value")) {
        return Err(Error::invalid("Op and value apply to filter only"));
    }
    let start;
    let len;
    match action {
        "stats" | "select" => {
            let column = args
                .get("column")
                .ok_or_else(|| Error::invalid("Provide a column for stats or select"))?;
            flags.push(option(column)?);
        }
        "filter" => {
            let (Some(column), Some(op), Some(value)) =
                (args.get("column"), args.get("op"), args.get("value"))
            else {
                return Err(Error::invalid("Provide column, op and value for filter"));
            };
            flags.extend(["--", option(column)?, op, literal(value)?]);
        }
        _ if args.has("column") => {
            return Err(Error::invalid(
                "Column applies to stats, select or filter only",
            ));
        }
        "slice" => {
            if args.has("start") {
                start = args.num("start", 0).to_string();
                flags.extend(["--start", &start]);
            }
            if args.has("len") {
                len = args.num("len", 0).to_string();
                flags.extend(["--len", &len]);
            }
        }
        _ => {}
    }
    let body = output(ws, args, "csv", &flags)?;
    let data = match action {
        "select" | "filter" | "slice" => return lines(args, body),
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

pub(crate) fn fuzzy(ws: &Workspace, args: &Args) -> Result<Reply> {
    let query = literal(args.text("query"))?;
    if query.trim().is_empty() {
        return Err(Error::invalid("Provide a fuzzy search query"));
    }
    let query = format!("--query={query}");
    let mut page = Page::new(args);
    let requested = page.skip + page.limit + 1;
    let limit = requested.to_string();
    let mut flags = vec![
        "--threads",
        "1",
        "--limit",
        &limit,
        "--read0",
        "--print0",
        "--color",
        "never",
        &query,
    ];
    match args.text("case") {
        "sensitive" => flags.push("--case-sensitive"),
        "insensitive" => flags.push("--ignore-case"),
        _ => {}
    }
    if args.flag("exact") {
        flags.push("--exact");
    }
    let (names, skipped) = search::fuzzy_input(ws, args)?;
    let mut candidates: HashSet<_> = names.split_terminator('\0').collect();
    if page.skip < candidates.len() {
        let body = run(ws, "fuzzy", &flags, names.as_bytes().to_vec(), MAX_FRAME)?;
        if !body.is_empty() && !body.ends_with('\0') {
            return Err(invalid_output());
        }
        for (i, path) in body.split_terminator('\0').enumerate() {
            if i >= requested || !candidates.remove(path) {
                return Err(invalid_output());
            }
            if !page.full {
                page.add(path.into())?;
            }
        }
    }
    let mut reply = page.finish();
    reply.skipped = skipped;
    Ok(reply)
}

pub(crate) fn yaml(ws: &Workspace, args: &Args) -> Result<Reply> {
    data::project(args, || {
        let input = file_input(ws, args, "yaml")?;
        let doc;
        let flags: &[&str] = if args.has("doc") {
            doc = args.num("doc", 0).to_string();
            &["--doc", &doc]
        } else {
            &[]
        };
        run(ws, "yaml", flags, input, MAX_FRAME).map(String::into_bytes)
    })
}

fn valid_heading(row: &Value) -> bool {
    row["index"].is_u64()
        && matches!(row["level"].as_u64(), Some(1..=6))
        && row["title"].is_string()
        && matches!((row["line"].as_u64(), row["end_line"].as_u64()),
            (Some(start), Some(end)) if start > 0 && start <= end)
}

pub(crate) fn markdown(ws: &Workspace, args: &Args) -> Result<Reply> {
    let action = args.get("action").unwrap_or("outline");
    let mut flags = vec![action];
    let number;
    match action {
        "outline" => {
            if args.has("heading") || args.has("index") {
                return Err(Error::invalid("Heading and index apply to section only"));
            }
            if args.has("max_level") {
                number = args.num("max_level", 6).to_string();
                flags.extend(["--max-level", &number]);
            }
        }
        _ => {
            if args.has("max_level") {
                return Err(Error::invalid("Max-level applies to outline only"));
            }
            match (args.get("heading"), args.has("index")) {
                (Some(title), false) if !title.trim().is_empty() => {
                    flags.extend(["--heading", literal(title)?]);
                }
                (None, true) => {
                    number = args.num("index", 0).to_string();
                    flags.extend(["--index", &number]);
                }
                _ => return Err(Error::invalid("Provide one heading or index for section")),
            }
        }
    }
    let body = output(ws, args, "markdown", &flags)?;
    let data = document::parse(body.as_bytes())?;
    let valid = match action {
        "outline" => data
            .as_array()
            .is_some_and(|rows| rows.iter().all(valid_heading)),
        _ => valid_heading(&data) && data["text"].is_string(),
    };
    if !valid {
        return Err(invalid_output());
    }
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
