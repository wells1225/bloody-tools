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

pub(super) fn has_project(text: &str, project: &str) -> Result<bool, &'static str> {
    let root = read_root(text)?;
    Ok(!matches!(
        locate(text, &At::Project(project), &root)?,
        Located::NoProject
    ))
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

struct FinalEntry<'a> {
    name: String,
    value: String,
    prefix: Option<&'a str>,
    separator: Option<&'a str>,
}

fn build_final<'a>(
    text: &'a str,
    fields: &[Field],
    edit: &Edit<'_>,
) -> Result<Vec<FinalEntry<'a>>, &'static str> {
    for name in &edit.remove {
        if !fields.iter().any(|field| field.key == *name) {
            return Err("a server to remove is not in the file");
        }
    }
    let mut entries = Vec::new();
    for (index, field) in fields.iter().enumerate() {
        if edit.remove.iter().any(|name| *name == field.key) {
            continue;
        }
        entries.push(FinalEntry {
            name: field.key.clone(),
            value: text[field.value_start..field.value_end].to_string(),
            prefix: Some(&text[field.key_start..field.value_start]),
            separator: (index > 0).then(|| &text[fields[index - 1].value_end..field.key_start]),
        });
    }
    for (name, value) in &edit.put {
        if let Some(entry) = entries.iter_mut().find(|entry| entry.name == *name) {
            entry.value = value.expose().to_string();
        } else {
            entries.push(FinalEntry {
                name: (*name).to_string(),
                value: value.expose().to_string(),
                prefix: None,
                separator: None,
            });
        }
    }
    Ok(entries)
}

fn json_name(name: &str) -> Result<String, &'static str> {
    serde_json::to_string(name).map_err(|_| "the server name could not be written")
}

fn splice(text: &str, start: usize, end: usize, replacement: &str) -> String {
    format!("{}{}{}", &text[..start], replacement, &text[end..])
}

struct Style {
    single_line: bool,
    eol: &'static str,
    unit: String,
    colon: String,
    inline_sep: String,
}

fn file_style(text: &str, root: &Object) -> Style {
    let single_line = !text.trim_end().contains(['\n', '\r']);
    let eol = if text.contains("\r\n") {
        "\r\n"
    } else if text.contains('\n') {
        "\n"
    } else if text.contains('\r') {
        "\r"
    } else {
        "\n"
    };
    let unit = if let Some(first) = root.fields.first() {
        let key_start = first.key_start;
        let line_start = text[..key_start]
            .rfind(['\n', '\r'])
            .map(|index| index + 1)
            .unwrap_or(0);
        let prefix = &text[line_start..key_start];
        if prefix.bytes().all(|b| b == b' ' || b == b'\t') {
            prefix.to_string()
        } else if single_line {
            String::new()
        } else {
            let bytes = text.as_bytes();
            let mut start = key_start;
            while start > line_start && (bytes[start - 1] == b' ' || bytes[start - 1] == b'\t') {
                start -= 1;
            }
            let ws = &text[start..key_start];
            if ws.is_empty() {
                "  ".to_string()
            } else {
                ws.to_string()
            }
        }
    } else if single_line {
        String::new()
    } else {
        "  ".to_string()
    };
    let colon = if let Some(first) = root.fields.first() {
        text[first.key_end..first.value_start].to_string()
    } else if single_line {
        ":".to_string()
    } else {
        ": ".to_string()
    };
    let inline_sep = if !single_line {
        String::new()
    } else if root.fields.len() >= 2 {
        text[root.fields[0].value_end..root.fields[1].key_start].to_string()
    } else if root.fields.len() == 1 {
        format!(",{}", &text[root.open + 1..root.fields[0].key_start])
    } else {
        ",".to_string()
    };
    Style {
        single_line,
        eol,
        unit,
        colon,
        inline_sep,
    }
}

fn render_entry(entry: &FinalEntry<'_>, colon: &str) -> Result<String, &'static str> {
    match entry.prefix {
        Some(prefix) => Ok(format!("{prefix}{}", entry.value)),
        None => Ok(format!("{}{colon}{}", json_name(&entry.name)?, entry.value)),
    }
}

fn styled_inner(
    style: &Style,
    key_depth: usize,
    entries: &[FinalEntry<'_>],
) -> Result<String, &'static str> {
    let mut pieces = Vec::with_capacity(entries.len());
    for entry in entries {
        pieces.push(render_entry(entry, &style.colon)?);
    }
    if style.single_line {
        Ok(pieces.join(&style.inline_sep))
    } else {
        let entry_indent = style.unit.repeat(key_depth + 1);
        let close_indent = style.unit.repeat(key_depth);
        let separator = format!(",{}{}", style.eol, entry_indent);
        Ok(format!(
            "{}{}{}{}{}",
            style.eol,
            entry_indent,
            pieces.join(&separator),
            style.eol,
            close_indent
        ))
    }
}

fn verify(result: &str, at: &At<'_>, expected: &[(String, String)]) -> Result<(), &'static str> {
    let got = entries(result, at)?;
    if got.len() != expected.len() {
        return Err("the change did not come out as planned");
    }
    for ((name, value), (expected_name, expected_value)) in got.iter().zip(expected.iter()) {
        if name != expected_name || value.expose() != expected_value {
            return Err("the change did not come out as planned");
        }
    }
    Ok(())
}

pub(super) fn edit(text: &str, at: &At<'_>, edit: &Edit<'_>) -> Result<String, &'static str> {
    let root = read_root(text)?;
    let located = locate(text, at, &root)?;
    if edit.remove.is_empty() && edit.put.is_empty() {
        return Ok(text.to_string());
    }
    let (result, expected) = match located {
        Located::Found { object, key_depth } => {
            let entries = build_final(text, &object.fields, edit)?;
            let expected: Vec<(String, String)> = entries
                .iter()
                .map(|entry| (entry.name.clone(), entry.value.clone()))
                .collect();
            let replacement = if entries.is_empty() {
                String::new()
            } else if object.fields.is_empty() {
                let style = file_style(text, &root);
                styled_inner(&style, key_depth, &entries)?
            } else {
                let fields = &object.fields;
                let lead = &text[object.open + 1..fields[0].key_start];
                let last = fields.last().ok_or("the file is not valid JSON")?;
                let trail = &text[last.value_end..object.close];
                let separator = if fields.len() >= 2 {
                    text[fields[0].value_end..fields[1].key_start].to_string()
                } else {
                    format!(",{lead}")
                };
                let colon = &text[fields[0].key_end..fields[0].value_start];
                let mut inner = lead.to_owned();
                for (index, entry) in entries.iter().enumerate() {
                    if index > 0 {
                        inner.push_str(entry.separator.unwrap_or(&separator));
                    }
                    inner.push_str(&render_entry(entry, colon)?);
                }
                inner.push_str(trail);
                inner
            };
            let result = splice(text, object.open + 1, object.close, &replacement);
            (result, expected)
        }
        Located::Missing { parent, key_depth } => {
            let entries = build_final(text, &[], edit)?;
            if entries.is_empty() {
                return Ok(text.to_string());
            }
            let expected: Vec<(String, String)> = entries
                .iter()
                .map(|entry| (entry.name.clone(), entry.value.clone()))
                .collect();
            let style = file_style(text, &root);
            let inner = styled_inner(&style, key_depth, &entries)?;
            let value_text = format!("{{{inner}}}");
            let result = if let Some(first) = parent.fields.first() {
                let last = parent.fields.last().ok_or("the file is not valid JSON")?;
                let parent_colon = &text[first.key_end..first.value_start];
                let new_field = format!("\"mcpServers\"{parent_colon}{value_text}");
                let separator = if parent.fields.len() >= 2 {
                    text[parent.fields[0].value_end..parent.fields[1].key_start].to_string()
                } else {
                    let lead = &text[parent.open + 1..first.key_start];
                    format!(",{lead}")
                };
                let replacement = format!(
                    "{}{}{}{}",
                    &text[parent.open + 1..last.value_end],
                    separator,
                    new_field,
                    &text[last.value_end..parent.close]
                );
                splice(text, parent.open + 1, parent.close, &replacement)
            } else {
                let new_field = format!("\"mcpServers\"{}{value_text}", style.colon);
                let replacement = if style.single_line {
                    new_field
                } else {
                    let key_indent = style.unit.repeat(key_depth);
                    let close_indent = style.unit.repeat(key_depth - 1);
                    format!(
                        "{}{}{}{}{}",
                        style.eol, key_indent, new_field, style.eol, close_indent
                    )
                };
                splice(text, parent.open + 1, parent.close, &replacement)
            };
            (result, expected)
        }
        Located::NoProject => {
            let entries = build_final(text, &[], edit)?;
            if entries.is_empty() {
                return Ok(text.to_string());
            }
            return Err("the project is not in the file");
        }
    };
    verify(&result, at, &expected)?;
    Ok(result)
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

    fn hidden(text: &str) -> Hidden {
        Hidden::new(text.to_string())
    }

    #[test]
    fn removes_and_adds_only_the_named_entries() {
        let before = "{\n  \"numStartups\": 12345678901234567890,\n  \"mcpServers\": {\n    \"one\": {\"command\":\"a\"},\n    \"two\": { \"command\" : \"b\" }\n  },\n  \"z\": 1\n}\n";
        let after = "{\n  \"numStartups\": 12345678901234567890,\n  \"mcpServers\": {\n    \"two\": { \"command\" : \"b\" },\n    \"bloody-tools\": {\"command\":\"x\"}\n  },\n  \"z\": 1\n}\n";
        let bloody_tools = hidden("{\"command\":\"x\"}");
        let change = Edit {
            remove: vec!["one"],
            put: vec![("bloody-tools", &bloody_tools)],
        };
        let result = edit(before, &At::Top, &change).unwrap_or_else(|err| panic!("{err}"));
        assert_eq!(result, after);
        let listed = entries(before, &At::Top).unwrap_or_else(|err| panic!("{err}"));
        let names: Vec<&str> = listed.iter().map(|(name, _)| name.as_str()).collect();
        assert_eq!(names, vec!["one", "two"]);
        assert_eq!(listed[0].1.expose(), "{\"command\":\"a\"}");
        assert_eq!(listed[1].1.expose(), "{ \"command\" : \"b\" }");
    }

    #[test]
    fn keeps_mixed_whitespace_between_untouched_entries() {
        let before = "{\"mcpServers\":{\"old\":{}, \"a\":{} ,\r\n\t\"b\" : { },\t\"c\":{}}}";
        let after =
            "{\"mcpServers\":{\"a\":{} ,\r\n\t\"b\" : { },\t\"c\":{}, \"bloody-tools\":{}}}";
        let bloody_tools = hidden("{}");
        let change = Edit {
            remove: vec!["old"],
            put: vec![("bloody-tools", &bloody_tools)],
        };
        assert_eq!(edit(before, &At::Top, &change).unwrap(), after);
    }

    #[test]
    fn keeps_indents() {
        let before = "{\n    \"a\": 1,\n    \"mcpServers\": {\n        \"one\": {\"command\":\"a\"},\n        \"two\": {\"command\":\"b\"}\n    },\n    \"z\": 2\n}\n";
        let after = "{\n    \"a\": 1,\n    \"mcpServers\": {\n        \"two\": {\"command\":\"b\"},\n        \"bloody-tools\": {\"command\":\"x\"}\n    },\n    \"z\": 2\n}\n";
        let bloody_tools = hidden("{\"command\":\"x\"}");
        let change = Edit {
            remove: vec!["one"],
            put: vec![("bloody-tools", &bloody_tools)],
        };
        let result = edit(before, &At::Top, &change).unwrap_or_else(|err| panic!("{err}"));
        assert_eq!(result, after);

        let before = "{\n\t\"a\": 1,\n\t\"mcpServers\": {\n\t\t\"one\": {\"command\":\"a\"},\n\t\t\"two\": {\"command\":\"b\"}\n\t},\n\t\"z\": 2\n}\n";
        let after = "{\n\t\"a\": 1,\n\t\"mcpServers\": {\n\t\t\"two\": {\"command\":\"b\"},\n\t\t\"bloody-tools\": {\"command\":\"x\"}\n\t},\n\t\"z\": 2\n}\n";
        let result = edit(before, &At::Top, &change).unwrap_or_else(|err| panic!("{err}"));
        assert_eq!(result, after);
    }

    #[test]
    fn keeps_one_line_files() {
        let before = "{\"numStartups\":12345678901234567890,\"mcpServers\":{\"one\":{\"command\":\"a\"},\"two\":{ \"command\" : \"b\" }},\"z\":1}\n";
        let after = "{\"numStartups\":12345678901234567890,\"mcpServers\":{\"two\":{ \"command\" : \"b\" },\"bloody-tools\":{\"command\":\"x\"}},\"z\":1}\n";
        let bloody_tools = hidden("{\"command\":\"x\"}");
        let change = Edit {
            remove: vec!["one"],
            put: vec![("bloody-tools", &bloody_tools)],
        };
        let result = edit(before, &At::Top, &change).unwrap_or_else(|err| panic!("{err}"));
        assert_eq!(result, after);
        assert_eq!(result.matches('\n').count(), 1);
    }

    #[test]
    fn keeps_windows_line_endings() {
        let before = "{\r\n  \"a\": 1,\r\n  \"mcpServers\": {\r\n    \"one\": {\"command\":\"a\"},\r\n    \"two\": {\"command\":\"b\"}\r\n  },\r\n  \"z\": 2\r\n}\r\n";
        let after = "{\r\n  \"a\": 1,\r\n  \"mcpServers\": {\r\n    \"two\": {\"command\":\"b\"},\r\n    \"bloody-tools\": {\"command\":\"x\"}\r\n  },\r\n  \"z\": 2\r\n}\r\n";
        let bloody_tools = hidden("{\"command\":\"x\"}");
        let change = Edit {
            remove: vec!["one"],
            put: vec![("bloody-tools", &bloody_tools)],
        };
        let result = edit(before, &At::Top, &change).unwrap_or_else(|err| panic!("{err}"));
        assert_eq!(result, after);
        assert_eq!(result.replace("\r\n", "").matches('\n').count(), 0);
    }

    #[test]
    fn keeps_a_byte_order_mark() {
        let body_before = "{\n  \"mcpServers\": {\n    \"one\": {\"command\":\"a\"},\n    \"two\": {\"command\":\"b\"}\n  }\n}\n";
        let body_after = "{\n  \"mcpServers\": {\n    \"two\": {\"command\":\"b\"},\n    \"bloody-tools\": {\"command\":\"x\"}\n  }\n}\n";
        let before = format!("\u{feff}{body_before}");
        let after = format!("\u{feff}{body_after}");
        let bloody_tools = hidden("{\"command\":\"x\"}");
        let change = Edit {
            remove: vec!["one"],
            put: vec![("bloody-tools", &bloody_tools)],
        };
        let result = edit(&before, &At::Top, &change).unwrap_or_else(|err| panic!("{err}"));
        assert_eq!(result, after);
        assert!(result.starts_with('\u{feff}'));
    }

    #[test]
    fn replace_in_place() {
        let before = "{\n  \"mcpServers\": {\n    \"first\": {\"command\":\"a\"},\n    \"two\":   { \"command\" : \"b\" },\n    \"last\": {\"command\":\"c\"}\n  },\n  \"z\": 1\n}\n";
        let after = "{\n  \"mcpServers\": {\n    \"first\": {\"command\":\"a\"},\n    \"two\":   {\"command\":\"new\"},\n    \"last\": {\"command\":\"c\"}\n  },\n  \"z\": 1\n}\n";
        let replacement = hidden("{\"command\":\"new\"}");
        let change = Edit {
            remove: vec![],
            put: vec![("two", &replacement)],
        };
        let result = edit(before, &At::Top, &change).unwrap_or_else(|err| panic!("{err}"));
        assert_eq!(result, after);
        let listed = entries(&result, &At::Top).unwrap_or_else(|err| panic!("{err}"));
        let names: Vec<&str> = listed.iter().map(|(name, _)| name.as_str()).collect();
        assert_eq!(names, vec!["first", "two", "last"]);
        assert_eq!(listed[1].1.expose(), "{\"command\":\"new\"}");
    }

    #[test]
    fn empty_block_and_missing_block() {
        let bloody_tools = hidden("{\"command\":\"x\"}");

        let before = "{\n  \"a\": 1,\n  \"mcpServers\": {\n    \"one\": {\"command\":\"a\"},\n    \"two\": {\"command\":\"b\"}\n  },\n  \"z\": 2\n}\n";
        let after = "{\n  \"a\": 1,\n  \"mcpServers\": {},\n  \"z\": 2\n}\n";
        let change = Edit {
            remove: vec!["one", "two"],
            put: vec![],
        };
        let result = edit(before, &At::Top, &change).unwrap_or_else(|err| panic!("{err}"));
        assert_eq!(result, after);

        let before = "{\n  \"a\": 1,\n  \"mcpServers\": {}\n}\n";
        let after = "{\n  \"a\": 1,\n  \"mcpServers\": {\n    \"bloody-tools\": {\"command\":\"x\"}\n  }\n}\n";
        let change = Edit {
            remove: vec![],
            put: vec![("bloody-tools", &bloody_tools)],
        };
        let result = edit(before, &At::Top, &change).unwrap_or_else(|err| panic!("{err}"));
        assert_eq!(result, after);

        let before = "{\n  \"a\": 1,\n  \"z\": 2\n}\n";
        let after = "{\n  \"a\": 1,\n  \"z\": 2,\n  \"mcpServers\": {\n    \"bloody-tools\": {\"command\":\"x\"}\n  }\n}\n";
        assert!(
            entries(before, &At::Top)
                .unwrap_or_else(|err| panic!("{err}"))
                .is_empty()
        );
        let result = edit(before, &At::Top, &change).unwrap_or_else(|err| panic!("{err}"));
        assert_eq!(result, after);

        let before = "{}";
        let after = "{\"mcpServers\":{\"bloody-tools\":{\"command\":\"x\"}}}";
        assert!(
            entries(before, &At::Top)
                .unwrap_or_else(|err| panic!("{err}"))
                .is_empty()
        );
        let result = edit(before, &At::Top, &change).unwrap_or_else(|err| panic!("{err}"));
        assert_eq!(result, after);

        let before = "{\n  \"projects\": {\n    \"C:\\\\work\": {\n      \"allowedTools\": []\n    }\n  },\n  \"z\": 2\n}\n";
        let after = "{\n  \"projects\": {\n    \"C:\\\\work\": {\n      \"allowedTools\": [],\n      \"mcpServers\": {\n        \"bloody-tools\": {\"command\":\"x\"}\n      }\n    }\n  },\n  \"z\": 2\n}\n";
        let at = At::Project("C:\\work");
        assert!(
            entries(before, &at)
                .unwrap_or_else(|err| panic!("{err}"))
                .is_empty()
        );
        let result = edit(before, &at, &change).unwrap_or_else(|err| panic!("{err}"));
        assert_eq!(result, after);

        let before = "{\"a\":1}\n";
        let after = "{\"a\":1,\"mcpServers\":{\"bloody-tools\":{\"command\":\"x\"}}}\n";
        let result = edit(before, &At::Top, &change).unwrap_or_else(|err| panic!("{err}"));
        assert_eq!(result, after);

        let before = "{\n  \"projects\": {\n    \"C:\\\\work\": {}\n  }\n}\n";
        let after = "{\n  \"projects\": {\n    \"C:\\\\work\": {\n      \"mcpServers\": {\n        \"bloody-tools\": {\"command\":\"x\"}\n      }\n    }\n  }\n}\n";
        let result = edit(before, &at, &change).unwrap_or_else(|err| panic!("{err}"));
        assert_eq!(result, after);
    }

    #[test]
    fn edits_the_right_project() {
        let before = "{\n  \"projects\": {\n    \"C:\\\\work\": {\n      \"mcpServers\": {\n        \"one\": {\"command\":\"p1one\"},\n        \"two\": {\"command\":\"p1two\"}\n      }\n    },\n    \"C:\\\\other\": {\n      \"mcpServers\": {\n        \"one\": {\"command\":\"p2one\"},\n        \"two\": {\"command\":\"p2two\"}\n      }\n    }\n  },\n  \"mcpServers\": {\n    \"one\": {\"command\":\"topone\"},\n    \"two\": {\"command\":\"toptwo\"}\n  },\n  \"z\": 1\n}\n";
        let after = "{\n  \"projects\": {\n    \"C:\\\\work\": {\n      \"mcpServers\": {\n        \"two\": {\"command\":\"p1two\"},\n        \"bloody-tools\": {\"command\":\"p1x\"}\n      }\n    },\n    \"C:\\\\other\": {\n      \"mcpServers\": {\n        \"one\": {\"command\":\"p2one\"},\n        \"two\": {\"command\":\"p2two\"}\n      }\n    }\n  },\n  \"mcpServers\": {\n    \"one\": {\"command\":\"topone\"},\n    \"two\": {\"command\":\"toptwo\"}\n  },\n  \"z\": 1\n}\n";
        let bloody_tools = hidden("{\"command\":\"p1x\"}");
        let change = Edit {
            remove: vec!["one"],
            put: vec![("bloody-tools", &bloody_tools)],
        };
        let at = At::Project("C:\\work");
        let result = edit(before, &at, &change).unwrap_or_else(|err| panic!("{err}"));
        assert_eq!(result, after);
        let listed = entries(&result, &at).unwrap_or_else(|err| panic!("{err}"));
        let names: Vec<&str> = listed.iter().map(|(name, _)| name.as_str()).collect();
        assert_eq!(names, vec!["two", "bloody-tools"]);
        let other =
            entries(&result, &At::Project("C:\\other")).unwrap_or_else(|err| panic!("{err}"));
        assert_eq!(other[0].1.expose(), "{\"command\":\"p2one\"}");
        assert_eq!(other[1].1.expose(), "{\"command\":\"p2two\"}");
        let top = entries(&result, &At::Top).unwrap_or_else(|err| panic!("{err}"));
        assert_eq!(top[0].1.expose(), "{\"command\":\"topone\"}");
        assert_eq!(top[1].1.expose(), "{\"command\":\"toptwo\"}");
    }

    #[test]
    fn a_value_that_mentions_mcp_servers_is_left_alone() {
        let before = "{\n  \"note\": \"mcpServers is just text here\",\n  \"mcpServers\": {\n    \"one\": {\"command\":\"a\",\"args\":[\"--server\",\"mcpServers\"]},\n    \"two\": {\"command\":\"b\"}\n  },\n  \"deep\": {\"mcpServers\": {\"inside\": 1}}\n}\n";
        let after = "{\n  \"note\": \"mcpServers is just text here\",\n  \"mcpServers\": {\n    \"two\": {\"command\":\"b\"},\n    \"bloody-tools\": {\"command\":\"x\",\"args\":[\"mcpServers\"]}\n  },\n  \"deep\": {\"mcpServers\": {\"inside\": 1}}\n}\n";
        let bloody_tools = hidden("{\"command\":\"x\",\"args\":[\"mcpServers\"]}");
        let change = Edit {
            remove: vec!["one"],
            put: vec![("bloody-tools", &bloody_tools)],
        };
        let result = edit(before, &At::Top, &change).unwrap_or_else(|err| panic!("{err}"));
        assert_eq!(result, after);
    }

    #[test]
    fn refuses_the_same_name_twice() {
        let no_change = Edit {
            remove: vec![],
            put: vec![],
        };
        let twice = "{\"mcpServers\":{\"a\":{\"command\":\"x\"},\"a\":{\"command\":\"y\"}}}";
        assert_eq!(
            entries(twice, &At::Top).err(),
            Some("the same server name appears twice")
        );
        assert_eq!(
            edit(twice, &At::Top, &no_change).err(),
            Some("the same server name appears twice")
        );
        let escaped =
            "{\"mcpServers\":{\"a\":{\"command\":\"x\"},\"\\u0061\":{\"command\":\"y\"}}}";
        assert_eq!(
            entries(escaped, &At::Top).err(),
            Some("the same server name appears twice")
        );
        assert_eq!(
            edit(escaped, &At::Top, &no_change).err(),
            Some("the same server name appears twice")
        );
        let two_blocks = "{\"mcpServers\":{},\"mcpServers\":{}}";
        assert!(entries(two_blocks, &At::Top).err().is_some());
        let two_projects = "{\"projects\":{},\"projects\":{}}";
        assert!(entries(two_projects, &At::Project("p")).err().is_some());
        let same_project = "{\"projects\":{\"p\":{},\"p\":{}}}";
        assert!(entries(same_project, &At::Project("p")).err().is_some());
    }

    #[test]
    fn broken_files_are_errors() {
        let bloody_tools = hidden("{\"command\":\"x\"}");
        let change = Edit {
            remove: vec![],
            put: vec![("bloody-tools", &bloody_tools)],
        };
        assert!(entries("", &At::Top).err().is_some());
        assert!(edit("", &At::Top, &change).err().is_some());
        assert!(entries("[]", &At::Top).err().is_some());
        assert!(edit("[]", &At::Top, &change).err().is_some());
        let sample = "{\"mcpServers\":{\"a\":{\"command\":\"x\"}},\"z\":1}";
        for len in 0..sample.len() {
            let cut = &sample[..len];
            assert!(entries(cut, &At::Top).err().is_some(), "entries at {len}");
            assert!(
                edit(cut, &At::Top, &change).err().is_some(),
                "edit at {len}"
            );
        }
        for bad in [
            "{\"mcpServers\":5}",
            "{\"mcpServers\":null}",
            "{\"mcpServers\":[]}",
        ] {
            assert!(entries(bad, &At::Top).err().is_some());
            assert!(edit(bad, &At::Top, &change).err().is_some());
        }
        let project_bad = "{\"projects\":{\"p\":{\"mcpServers\":5}}}";
        assert!(entries(project_bad, &At::Project("p")).err().is_some());
        assert!(
            edit(project_bad, &At::Project("p"), &change)
                .err()
                .is_some()
        );
        let remove_missing = Edit {
            remove: vec!["missing"],
            put: vec![],
        };
        let good = "{\"mcpServers\":{\"a\":{}}}";
        assert_eq!(
            edit(good, &At::Top, &remove_missing).err(),
            Some("a server to remove is not in the file")
        );
    }

    #[test]
    fn there_and_back() {
        let before = "{\n  \"mcpServers\": {\n    \"one\": {\"command\":\"a\"},\n    \"two\": {\"command\":\"b\"},\n    \"three\": {\"command\":\"c\"}\n  }\n}\n";
        let after_one = "{\n  \"mcpServers\": {\n    \"three\": {\"command\":\"c\"},\n    \"bloody-tools\": {\"command\":\"x\"}\n  }\n}\n";
        let after_two = "{\n  \"mcpServers\": {\n    \"three\": {\"command\":\"c\"},\n    \"one\": {\"command\":\"a\"},\n    \"two\": {\"command\":\"b\"}\n  }\n}\n";
        let one = hidden("{\"command\":\"a\"}");
        let two = hidden("{\"command\":\"b\"}");
        let bloody_tools = hidden("{\"command\":\"x\"}");
        let there = Edit {
            remove: vec!["one", "two"],
            put: vec![("bloody-tools", &bloody_tools)],
        };
        let middle = edit(before, &At::Top, &there).unwrap_or_else(|err| panic!("{err}"));
        assert_eq!(middle, after_one);
        let listed = entries(&middle, &At::Top).unwrap_or_else(|err| panic!("{err}"));
        let names: Vec<&str> = listed.iter().map(|(name, _)| name.as_str()).collect();
        assert_eq!(names, vec!["three", "bloody-tools"]);
        let back = Edit {
            remove: vec!["bloody-tools"],
            put: vec![("one", &one), ("two", &two)],
        };
        let result = edit(&middle, &At::Top, &back).unwrap_or_else(|err| panic!("{err}"));
        assert_eq!(result, after_two);
        let original = entries(before, &At::Top).unwrap_or_else(|err| panic!("{err}"));
        let returned = entries(&result, &At::Top).unwrap_or_else(|err| panic!("{err}"));
        let mut original_set: Vec<(String, String)> = original
            .iter()
            .map(|(name, value)| (name.clone(), value.expose().to_string()))
            .collect();
        let mut returned_set: Vec<(String, String)> = returned
            .iter()
            .map(|(name, value)| (name.clone(), value.expose().to_string()))
            .collect();
        original_set.sort();
        returned_set.sort();
        assert_eq!(returned_set, original_set);
    }
}
