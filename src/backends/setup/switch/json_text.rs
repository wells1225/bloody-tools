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

#[derive(Clone)]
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

#[derive(Clone)]

enum Located {
    Found { object: Object, key_depth: usize },
    Missing { parent: Object, key_depth: usize },
    NoProject,
}

fn find_unique<'a>(fields: &'a [Field], key: &str) -> Result<Option<&'a Field>, &'static str> {
    let mut found = None;
    for field in fields {
        if field.key == key {
            if found.is_some() {
                return Err("the same key appears twice");
            }
            found = Some(field);
        }
    }
    Ok(found)
}

fn check_duplicate_keys(fields: &[Field], message: &'static str) -> Result<(), &'static str> {
    for (index, field) in fields.iter().enumerate() {
        if fields[..index].iter().any(|other| other.key == field.key) {
            return Err(message);
        }
    }
    Ok(())
}

fn locate(text: &str, at: &At<'_>, root: &Object) -> Result<Located, &'static str> {
    let mcp_top = find_unique(&root.fields, "mcpServers")?.map(|f| (f.value_start, f.value_end));
    let projects = find_unique(&root.fields, "projects")?.map(|f| (f.value_start, f.value_end));
    match at {
        At::Top => match mcp_top {
            Some((start, end)) => {
                let object = read_nested(text, &text[start..end], "mcpServers is not an object")?;
                check_duplicate_keys(&object.fields, "the same server name appears twice")?;
                Ok(Located::Found {
                    object,
                    key_depth: 1,
                })
            }
            None => Ok(Located::Missing {
                parent: root.clone(),
                key_depth: 1,
            }),
        },
        At::Project(project) => {
            let Some((p_start, p_end)) = projects else {
                return Ok(Located::NoProject);
            };
            let projects_obj =
                read_nested(text, &text[p_start..p_end], "projects is not an object")?;
            check_duplicate_keys(&projects_obj.fields, "the same project appears twice")?;
            let Some(project_field) = projects_obj.fields.iter().find(|f| f.key == *project) else {
                return Ok(Located::NoProject);
            };
            let proj_raw = &text[project_field.value_start..project_field.value_end];
            let project_obj =
                read_nested(text, proj_raw, "the project settings are not an object")?;
            match find_unique(&project_obj.fields, "mcpServers")?
                .map(|f| (f.value_start, f.value_end))
            {
                Some((start, end)) => {
                    let object =
                        read_nested(text, &text[start..end], "mcpServers is not an object")?;
                    check_duplicate_keys(&object.fields, "the same server name appears twice")?;
                    Ok(Located::Found {
                        object,
                        key_depth: 3,
                    })
                }
                None => Ok(Located::Missing {
                    parent: project_obj,
                    key_depth: 3,
                }),
            }
        }
    }
}

pub(super) fn entries(text: &str, at: &At<'_>) -> Result<Vec<(String, Hidden)>, &'static str> {
    let root = read_root(text)?;
    match locate(text, at, &root)? {
        Located::Found { object, .. } => Ok(object
            .fields
            .into_iter()
            .map(|field| {
                let raw = text[field.value_start..field.value_end].to_string();
                (field.key, Hidden::new(raw))
            })
            .collect()),
        Located::Missing { .. } | Located::NoProject => Ok(Vec::new()),
    }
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
