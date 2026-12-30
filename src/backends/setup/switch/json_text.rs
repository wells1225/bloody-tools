//! Exact edits of Claude Code's `.claude.json`.
use super::{At, Edit};
use crate::backends::hidden::Hidden;
use serde::de::{Deserialize, Deserializer, MapAccess, Visitor};
use serde_json::value::RawValue;
use std::fmt;

#[derive(Clone)]
struct Field {
    key: String,
    key_start: usize,
    key_end: usize,
    value_start: usize,
    value_end: usize,
}

struct Object {
    open: usize,
    close: usize,
    fields: Vec<Field>,
}

struct RawField<'a> {
    key: String,
    raw: &'a str,
}

struct RawObject<'a> {
    fields: Vec<RawField<'a>>,
}

impl<'de: 'a, 'a> Deserialize<'de> for RawObject<'a> {
    fn deserialize<D: Deserializer<'de>>(de: D) -> Result<Self, D::Error> {
        struct ObjectVisitor;
        impl<'de> Visitor<'de> for ObjectVisitor {
            type Value = RawObject<'de>;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a JSON object")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut fields = Vec::new();
                while let Some(key) = map.next_key::<String>()? {
                    let raw: &'de RawValue = map.next_value()?;
                    fields.push(RawField {
                        key,
                        raw: raw.get(),
                    });
                }
                Ok(RawObject { fields })
            }
        }
        de.deserialize_map(ObjectVisitor)
    }
}

fn parse_object<'a>(
    text: &'a str,
    start: usize,
    end: usize,
) -> Result<RawObject<'a>, &'static str> {
    serde_json::from_str::<RawObject<'a>>(&text[start..end])
        .map_err(|_| "the file is not valid JSON")
}

fn is_ws(byte: u8) -> bool {
    matches!(byte, b' ' | b'\t' | b'\n' | b'\r')
}

fn skip_ws(bytes: &[u8], pos: &mut usize) {
    while *pos < bytes.len() && is_ws(bytes[*pos]) {
        *pos += 1;
    }
}

fn offset(text: &str, raw: &str) -> usize {
    raw.as_ptr() as usize - text.as_ptr() as usize
}

fn locate_fields(
    text: &str,
    open: usize,
    close: usize,
    raw: &RawObject<'_>,
) -> Result<Vec<Field>, &'static str> {
    let bytes = text.as_bytes();
    let mut fields = Vec::with_capacity(raw.fields.len());
    let mut pos = open + 1;
    for (index, field) in raw.fields.iter().enumerate() {
        skip_ws(bytes, &mut pos);
        if index > 0 {
            if pos >= close || bytes[pos] != b',' {
                return Err("the file is not valid JSON");
            }
            pos += 1;
            skip_ws(bytes, &mut pos);
        }
        if pos >= close || bytes[pos] != b'"' {
            return Err("the file is not valid JSON");
        }
        let key_start = pos;
        let mut cursor = pos + 1;
        loop {
            if cursor >= close {
                return Err("the file is not valid JSON");
            }
            match bytes[cursor] {
                b'\\' => cursor += 2,
                b'"' => {
                    cursor += 1;
                    break;
                }
                _ => cursor += 1,
            }
        }
        let key_end = cursor;
        skip_ws(bytes, &mut cursor);
        if cursor >= close || bytes[cursor] != b':' {
            return Err("the file is not valid JSON");
        }
        cursor += 1;
        skip_ws(bytes, &mut cursor);
        let value_start = offset(text, field.raw);
        let value_end = value_start + field.raw.len();
        if cursor != value_start || value_end > close {
            return Err("the file is not valid JSON");
        }
        fields.push(Field {
            key: field.key.clone(),
            key_start,
            key_end,
            value_start,
            value_end,
        });
        pos = value_end;
    }
    skip_ws(bytes, &mut pos);
    if pos != close {
        return Err("the file is not valid JSON");
    }
    Ok(fields)
}

fn read_root(text: &str) -> Result<Object, &'static str> {
    let parse_start = if text.starts_with('\u{feff}') { 3 } else { 0 };
    let raw = parse_object(text, parse_start, text.len())?;
    let bytes = text.as_bytes();
    let mut open = parse_start;
    while open < bytes.len() && is_ws(bytes[open]) {
        open += 1;
    }
    let mut end = bytes.len();
    while end > open && is_ws(bytes[end - 1]) {
        end -= 1;
    }
    if open >= end || bytes[open] != b'{' || bytes[end - 1] != b'}' {
        return Err("the file is not a JSON object");
    }
    let close = end - 1;
    let fields = locate_fields(text, open, close, &raw)?;
    Ok(Object {
        open,
        close,
        fields,
    })
}

fn read_nested(text: &str, raw: &str, not_object: &'static str) -> Result<Object, &'static str> {
    if raw.len() < 2 || !raw.starts_with('{') || !raw.ends_with('}') {
        return Err(not_object);
    }
    let open = offset(text, raw);
    let close = open + raw.len() - 1;
    let parsed = parse_object(text, open, open + raw.len())?;
    let fields = locate_fields(text, open, close, &parsed)?;
    Ok(Object {
        open,
        close,
        fields,
    })
}

pub(super) fn entries(_text: &str, _at: &At<'_>) -> Result<Vec<(String, Hidden)>, &'static str> {
    Err("not built yet")
}

pub(super) fn edit(_text: &str, _at: &At<'_>, _edit: &Edit<'_>) -> Result<String, &'static str> {
    Err("not built yet")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_object_positions() {
        let text = "{\"mcpServers\": {\"a\": {\"command\": \"x\"}}}";
        let root = read_root(text).unwrap_or_else(|err| panic!("{err}"));
        assert_eq!(root.open, 0);
        assert_eq!(root.close, text.len() - 1);
        assert_eq!(root.fields.len(), 1);
        assert_eq!(root.fields[0].key, "mcpServers");
        assert_eq!(root.fields[0].key_start, 1);
        assert_eq!(
            &text[root.fields[0].key_start..root.fields[0].key_end],
            "\"mcpServers\""
        );
        assert_eq!(
            &text[root.fields[0].value_start..root.fields[0].value_end],
            "{\"a\": {\"command\": \"x\"}}"
        );
        let inner = read_nested(
            text,
            &text[root.fields[0].value_start..root.fields[0].value_end],
            "mcpServers is not an object",
        )
        .unwrap_or_else(|err| panic!("{err}"));
        assert_eq!(inner.open, root.fields[0].value_start);
        assert_eq!(inner.close, root.fields[0].value_end - 1);
        assert_eq!(inner.fields.len(), 1);
        assert_eq!(inner.fields[0].key, "a");
        assert_eq!(
            &text[inner.fields[0].key_start..inner.fields[0].key_end],
            "\"a\""
        );
        assert_eq!(
            &text[inner.fields[0].value_start..inner.fields[0].value_end],
            "{\"command\": \"x\"}"
        );
    }
}
