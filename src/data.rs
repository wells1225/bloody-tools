use crate::document::{self, Projection};
use crate::{
    Args, Error, MAX_FRAME, MAX_LINE, Page, Reply, Result, Workspace, encoded_len,
    workspace::limited,
};
use memchr::memchr_iter;
use serde_json::Value;
use std::io::BufRead;

fn pointer(s: &str) -> Result<String> {
    if s.is_empty() || s == "." {
        return Ok(String::new());
    }
    if let Some(rest) = s.strip_prefix('.') {
        let mut out = String::new();
        for field in rest.split('.') {
            if field.is_empty() {
                return Err(Error::invalid(
                    "Use /path/to/key for empty or dotted fields",
                ));
            }
            out.push('/');
            out.push_str(&field.replace('~', "~0").replace('/', "~1"));
        }
        return Ok(out);
    }
    if !s.starts_with('/') || s.split('~').skip(1).any(|t| !t.starts_with(['0', '1'])) {
        return Err(Error::invalid(
            "Use a JSON Pointer such as /items/0/name or a dotted path such as .items.0.name",
        ));
    }
    Ok(s.to_owned())
}

fn row_error(mut err: Error, line: usize) -> Error {
    err.message = format!("Record {line}. {}", err.message);
    err
}

fn records(mut reader: impl BufRead, mut process: impl FnMut(&[u8]) -> Result<bool>) -> Result<()> {
    let mut partial = Vec::new();
    let mut number = 1;
    let mut record = |row: &[u8], line| {
        let data = if line == 1 {
            crate::without_bom(row)
        } else {
            row
        };
        process(data).map_err(|e| row_error(e, line))
    };
    loop {
        let block = reader.fill_buf()?;
        if block.is_empty() {
            if !partial.is_empty() {
                record(&partial, number)?;
            }
            return Ok(());
        }
        let mut start = 0;
        for end in memchr_iter(b'\n', block) {
            let row = &block[start..=end];
            if row.len() > MAX_LINE - partial.len() {
                return Err(row_error(Error::limit("Record exceeds 256 KiB"), number));
            }
            let complete = if partial.is_empty() {
                row
            } else {
                partial.extend_from_slice(row);
                &partial
            };
            if !record(complete, number)? {
                return Ok(());
            }
            start = end + 1;
            number += 1;
            partial.clear();
        }
        if block.len() - start > MAX_LINE - partial.len() {
            return Err(row_error(Error::limit("Record exceeds 256 KiB"), number));
        }
        partial.extend_from_slice(&block[start..]);
        let n = block.len();
        reader.consume(n);
    }
}

pub(crate) fn json(ws: &Workspace, a: &Args) -> Result<Reply> {
    project(a, || limited(ws.open(a.path())?, MAX_FRAME))
}

pub(crate) fn project(a: &Args, read: impl FnOnce() -> Result<Vec<u8>>) -> Result<Reply> {
    let p = pointer(a.text("pointer"))?;
    if a.flag("keys") && a.flag("length") || a.flag("raw") && a.flag("pretty") {
        return Err(Error::invalid("Choose keys or length, and raw or pretty"));
    }
    let op = if a.flag("keys") {
        Projection::Keys
    } else if a.flag("length") {
        Projection::Length
    } else {
        Projection::Value
    };
    let bytes = read()?;
    let out = document::select(crate::without_bom(&bytes), &p, op)?
        .ok_or_else(|| Error::new("not_found", "JSON Pointer does not exist"))?;
    if encoded_len(&out) > a.bytes() {
        return Err(Error::limit(
            "Value exceeds bytes. Narrow the pointer or use keys or length",
        ));
    }
    Ok(Reply::new(out))
}

pub(crate) fn jsonl(ws: &Workspace, a: &Args) -> Result<Reply> {
    let select = pointer(a.text("pointer"))?;
    let filter = a.get("where").map(pointer).transpose()?;
    let expected = match (a.get("eq"), a.get("equals_json")) {
        (None, None) => None,
        (Some(s), None) => Some(Value::String(s.into())),
        (None, Some(s)) => Some(document::parse(s.as_bytes())?),
        _ => return Err(Error::invalid("Use eq or equals_json, not both")),
    };
    if expected.is_some() && filter.is_none() {
        return Err(Error::invalid("Use where with eq or equals_json"));
    }
    if a.flag("count") && (a.has("skip") || a.has("limit") || a.has("pointer")) {
        return Err(Error::invalid(
            "count covers all filtered rows. Omit skip, limit and pointer",
        ));
    }
    let mut page = Page::new(a);
    let mut matches = 0usize;
    let count = a.flag("count");
    let (predicate, compare) = match &expected {
        Some(Value::String(s)) => (Projection::MatchString(s), None),
        Some(v) => (Projection::Value, Some(v)),
        None => (Projection::Exists, None),
    };
    records(ws.open(a.path())?, |line| {
        if line.iter().all(u8::is_ascii_whitespace) {
            return Ok(true);
        }
        if count || filter.is_some() {
            let Some(actual) = document::select(line, filter.as_deref().unwrap_or(""), predicate)?
            else {
                return Ok(true);
            };
            if compare.is_some_and(|v| v != &actual) {
                return Ok(true);
            }
        }
        matches += 1;
        if count {
            return Ok(true);
        }
        let item = document::select(line, &select, Projection::Value)?
            .ok_or_else(|| Error::new("not_found", "Missing pointer"))?;
        page.add(item)
    })?;
    Ok(if count {
        Reply::new(matches)
    } else {
        page.finish()
    })
}
