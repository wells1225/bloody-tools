//! Exact edits of Codex's `config.toml`.
use super::Edit;
use crate::backends::hidden::Hidden;
use std::collections::BTreeSet;
use toml_edit::{DocumentMut, InlineTable, Item, RawString, Table, Value};

const BAD_TOML: &str = "the settings file is not valid TOML";
const BAD_PUT: &str = "a server to add is not valid TOML";
const BAD_PARENT: &str = "mcp_servers is not a table";
const BAD_SERVER: &str = "a server is not a table";
const MISSING: &str = "a server to remove is not in the file";
const MIXED_ENDINGS: &str = "the settings file mixes Windows and other line endings";
const CHANGED_ELSEWHERE: &str = "the edit would change settings outside mcp_servers";
const CHANGED_SERVERS: &str = "the edit would not keep the servers as asked";

/// The text of one entry is a small TOML document with the keys of that server's table.
pub(super) fn entries(text: &str) -> Result<Vec<(String, Hidden)>, &'static str> {
    let (_, body) = strip_bom(text);
    let doc: DocumentMut = body.parse().map_err(|_| BAD_TOML)?;
    let mut out = Vec::new();
    match doc.as_table().get("mcp_servers") {
        None => Ok(out),
        Some(Item::Table(servers)) => {
            for (name, item) in servers.iter() {
                let table = match item {
                    Item::Table(table) => entry_table(table),
                    Item::Value(value) => match value.as_inline_table() {
                        Some(inline) => entry_table(&inline.clone().into_table()),
                        None => return Err(BAD_SERVER),
                    },
                    _ => return Err(BAD_SERVER),
                };
                out.push((name.to_string(), Hidden::new(render_entry(table))));
            }
            Ok(out)
        }
        Some(Item::Value(value)) => match value.as_inline_table() {
            Some(inline) => {
                for (name, value) in inline.iter() {
                    let server = value.as_inline_table().ok_or(BAD_SERVER)?;
                    let table = entry_table(&server.clone().into_table());
                    out.push((name.to_string(), Hidden::new(render_entry(table))));
                }
                Ok(out)
            }
            None => Err(BAD_PARENT),
        },
        Some(_) => Err(BAD_PARENT),
    }
}

pub(super) fn edit(text: &str, edit: &Edit<'_>) -> Result<String, &'static str> {
    let (bom, body) = strip_bom(text);
    let endings = detect_line_endings(body);
    let mut doc: DocumentMut = body.parse().map_err(|_| BAD_TOML)?;
    let kind = parent_kind(&doc)?;
    let existing = validate_servers(&doc)?;
    for name in &edit.remove {
        if !existing.iter().any(|found| found == name) {
            return Err(MISSING);
        }
    }
    let puts = edit
        .put
        .iter()
        .map(|(name, value)| Ok(((*name).to_string(), parse_put(value.expose())?)))
        .collect::<Result<Vec<_>, &'static str>>()?;
    if edit.remove.is_empty() && puts.is_empty() {
        return Ok(text.to_string());
    }
    let orig_order = collect_table_order(&doc);
    match kind {
        ParentKind::Missing => {
            let mut parent = Table::new();
            parent.set_implicit(true);
            let mut order = orig_order;
            for (name, mut table) in puts {
                table.decor_mut().clear();
                table.set_dotted(false);
                table.set_implicit(false);
                let root = vec!["mcp_servers".to_string(), name.clone()];
                let mut paths = vec![root.clone()];
                for rel in relative_table_paths(&table) {
                    let mut path = root.clone();
                    path.extend(rel);
                    paths.push(path);
                }
                parent.insert(&name, Item::Table(table));
                order.extend(paths);
            }
            doc.as_table_mut()
                .insert("mcp_servers", Item::Table(parent));
            apply_order(&mut doc, &order);
            finish_edit(text, doc, bom, endings, edit)
        }
        ParentKind::Inline => {
            let parent = doc
                .as_table_mut()
                .get_mut("mcp_servers")
                .and_then(Item::as_value_mut)
                .and_then(Value::as_inline_table_mut)
                .ok_or(BAD_PARENT)?;
            for name in &edit.remove {
                if !inline_remove(parent, name) {
                    return Err(MISSING);
                }
            }
            for (name, table) in puts {
                let new_inline = table_to_inline(&table)?;
                if parent.contains_key(&name) {
                    let old_key = parent.key(&name).cloned().ok_or(BAD_SERVER)?;
                    let old_decor = parent
                        .get(&name)
                        .map(|value| value.decor().clone())
                        .ok_or(BAD_SERVER)?;
                    let mut value = Value::InlineTable(new_inline);
                    *value.decor_mut() = old_decor;
                    parent.insert_formatted(&old_key, value);
                } else {
                    inline_insert(parent, &name, Value::InlineTable(new_inline));
                }
            }
            finish_edit(text, doc, bom, endings, edit)
        }
        ParentKind::Table => {
            edit_table(text, doc, bom, endings, &existing, &orig_order, edit, puts)
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn edit_table(
    original: &str,
    mut doc: DocumentMut,
    bom: bool,
    endings: LineEndings,
    existing: &[String],
    orig_order: &[Vec<String>],
    edit: &Edit<'_>,
    puts: Vec<(String, Table)>,
) -> Result<String, &'static str> {
    let parent_path = vec!["mcp_servers".to_string()];
    let remove_names: Vec<String> = existing
        .iter()
        .filter(|name| edit.remove.iter().any(|remove| remove == *name))
        .cloned()
        .collect();
    let mut order = orig_order.to_vec();
    let mut pending: Vec<(Option<usize>, String)> = Vec::new();
    let mut direct: Vec<(Option<KeepTarget>, String)> = Vec::new();

    for name in &remove_names {
        let server_path = vec!["mcp_servers".to_string(), name.clone()];
        let fallback = orig_order
            .iter()
            .position(|path| path == &server_path)
            .or_else(|| {
                orig_order.iter().position(|path| {
                    path.len() >= 2 && path[0] == "mcp_servers" && &path[1] == name
                })
            })
            .or_else(|| orig_order.iter().position(|path| path == &parent_path));
        let Some(parent) = table_ref(&doc, &parent_path) else {
            return Err(BAD_PARENT);
        };
        match parent.get(name) {
            Some(Item::Table(table)) => {
                collect_table_keeps(table, &server_path, orig_order, fallback, &mut pending);
            }
            Some(Item::Value(value)) if value.is_inline_table() => {
                let prefix = parent
                    .key(name)
                    .and_then(|key| key.leaf_decor().prefix())
                    .and_then(RawString::as_str)
                    .unwrap_or("")
                    .to_string();
                let (keep, _) = split_prefix(&prefix);
                if !keep.is_empty() {
                    let names: Vec<String> =
                        parent.iter().map(|(key, _)| key.to_string()).collect();
                    let next_inline = names
                        .iter()
                        .skip_while(|found| *found != name)
                        .skip(1)
                        .find(|found| {
                            if remove_names.contains(found) {
                                return false;
                            }
                            matches!(parent.get(found), Some(Item::Value(item)) if item.is_inline_table())
                        })
                        .cloned();
                    if let Some(next) = next_inline {
                        direct.push((Some(KeepTarget::InlineKey(parent_path.clone(), next)), keep));
                    } else {
                        pending.push((fallback, keep));
                    }
                }
            }
            _ => {}
        }
    }

    let removed_paths: BTreeSet<Vec<String>> = orig_order
        .iter()
        .filter(|path| {
            path.len() >= 2
                && path[0] == "mcp_servers"
                && remove_names.iter().any(|name| name == &path[1])
        })
        .cloned()
        .collect();
    order.retain(|path| !removed_paths.contains(path));

    {
        let parent = table_mut(&mut doc, &parent_path).ok_or(BAD_PARENT)?;
        for name in &remove_names {
            parent.remove_entry(name);
        }
    }

    for (name, table) in puts {
        let form = {
            let parent = table_ref(&doc, &parent_path).ok_or(BAD_PARENT)?;
            match parent.get(&name) {
                Some(item) => Some(server_form(item)?),
                None => None,
            }
        };
        match form {
            Some(Form::Inline) => {
                let new_inline = table_to_inline(&table)?;
                let parent = table_mut(&mut doc, &parent_path).ok_or(BAD_PARENT)?;
                let old_key = parent.key(&name).cloned().ok_or(BAD_SERVER)?;
                let old_decor = parent
                    .get(&name)
                    .and_then(Item::as_value)
                    .map(|value| value.decor().clone())
                    .ok_or(BAD_SERVER)?;
                let mut value = Value::InlineTable(new_inline);
                *value.decor_mut() = old_decor;
                parent.insert_formatted(&old_key, Item::Value(value));
            }
            Some(Form::Table) => {
                let root_path = vec!["mcp_servers".to_string(), name.clone()];
                let (old_key, old_decor, old_table) = {
                    let parent = table_ref(&doc, &parent_path).ok_or(BAD_PARENT)?;
                    let key = parent.key(&name).cloned().ok_or(BAD_SERVER)?;
                    let table = parent
                        .get(&name)
                        .and_then(Item::as_table)
                        .ok_or(BAD_SERVER)?;
                    (key, table.decor().clone(), table.clone())
                };
                let root_anchor = orig_order.iter().position(|path| path == &root_path);
                for (key, item) in old_table.iter() {
                    if let Item::Table(child) = item {
                        let mut child_path = root_path.clone();
                        child_path.push(key.to_string());
                        let anchor = orig_order
                            .iter()
                            .position(|path| path == &child_path)
                            .or(root_anchor);
                        collect_table_keeps(child, &child_path, orig_order, anchor, &mut pending);
                    }
                }
                let first_slot = order.iter().position(|path| {
                    path.len() >= 2 && path[0] == "mcp_servers" && path[1] == name
                });
                order.retain(|path| {
                    !(path.len() >= 2 && path[0] == "mcp_servers" && path[1] == name)
                });
                let mut new_paths = vec![root_path.clone()];
                for rel in relative_table_paths(&table) {
                    let mut path = root_path.clone();
                    path.extend(rel);
                    new_paths.push(path);
                }
                let slot = match first_slot {
                    Some(index) => index.min(order.len()),
                    None => {
                        let names: Vec<String> = table_ref(&doc, &parent_path)
                            .map(|parent| {
                                parent
                                    .iter()
                                    .map(|(key, _)| key.to_string())
                                    .filter(|key| key != &name)
                                    .collect()
                            })
                            .unwrap_or_default();
                        insertion_slot(&order, &names)
                    }
                };
                order.splice(slot..slot, new_paths);
                let parent = table_mut(&mut doc, &parent_path).ok_or(BAD_PARENT)?;
                let _ = parent.remove_entry(&name).ok_or(MISSING)?;
                let mut new_table = table;
                new_table.decor_mut().clear();
                *new_table.decor_mut() = old_decor;
                new_table.set_dotted(false);
                new_table.set_implicit(false);
                parent.insert_formatted(&old_key, Item::Table(new_table));
            }
            None => {
                let names: Vec<String> = table_ref(&doc, &parent_path)
                    .map(|parent| parent.iter().map(|(key, _)| key.to_string()).collect())
                    .unwrap_or_default();
                let slot = insertion_slot(&order, &names);
                let root_path = vec!["mcp_servers".to_string(), name.clone()];
                let mut new_paths = vec![root_path.clone()];
                for rel in relative_table_paths(&table) {
                    let mut path = root_path.clone();
                    path.extend(rel);
                    new_paths.push(path);
                }
                order.splice(slot..slot, new_paths);
                let mut new_table = table;
                new_table.decor_mut().clear();
                new_table.set_dotted(false);
                new_table.set_implicit(false);
                let parent = table_mut(&mut doc, &parent_path).ok_or(BAD_PARENT)?;
                parent.insert(&name, Item::Table(new_table));
            }
        }
    }

    let mut resolved: Vec<(Option<KeepTarget>, String)> = Vec::new();
    pending.sort_by_key(|(anchor, _)| anchor.unwrap_or(usize::MAX));
    for (anchor, keep) in pending {
        let target = match anchor {
            Some(index) => orig_order
                .iter()
                .skip(index + 1)
                .find(|path| order.contains(path))
                .cloned(),
            None => None,
        };
        resolved.push((target.map(KeepTarget::Table), keep));
    }
    resolved.extend(direct);
    apply_keeps(&mut doc, &resolved);
    apply_order(&mut doc, &order);
    finish_edit(original, doc, bom, endings, edit)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Form {
    Table,
    Inline,
}

fn server_form(item: &Item) -> Result<Form, &'static str> {
    match item {
        Item::Table(_) => Ok(Form::Table),
        Item::Value(value) if value.is_inline_table() => Ok(Form::Inline),
        _ => Err(BAD_SERVER),
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ParentKind {
    Missing,
    Inline,
    Table,
}

fn parent_kind(doc: &DocumentMut) -> Result<ParentKind, &'static str> {
    match doc.as_table().get("mcp_servers") {
        None => Ok(ParentKind::Missing),
        Some(Item::Table(_)) => Ok(ParentKind::Table),
        Some(Item::Value(value)) if value.is_inline_table() => Ok(ParentKind::Inline),
        Some(_) => Err(BAD_PARENT),
    }
}

fn validate_servers(doc: &DocumentMut) -> Result<Vec<String>, &'static str> {
    let mut names = Vec::new();
    match doc.as_table().get("mcp_servers") {
        None => Ok(names),
        Some(Item::Table(servers)) => {
            for (name, item) in servers.iter() {
                server_form(item)?;
                names.push(name.to_string());
            }
            Ok(names)
        }
        Some(Item::Value(value)) => match value.as_inline_table() {
            Some(inline) => {
                for (name, value) in inline.iter() {
                    if value.as_inline_table().is_none() {
                        return Err(BAD_SERVER);
                    }
                    names.push(name.to_string());
                }
                Ok(names)
            }
            None => Err(BAD_PARENT),
        },
        Some(_) => Err(BAD_PARENT),
    }
}

#[derive(Clone, PartialEq, Eq)]
enum KeepTarget {
    Table(Vec<String>),
    InlineKey(Vec<String>, String),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum LineEndings {
    Lf,
    Crlf,
    Mixed,
}

fn strip_bom(text: &str) -> (bool, &str) {
    match text.strip_prefix('\u{feff}') {
        Some(rest) => (true, rest),
        None => (false, text),
    }
}

fn detect_line_endings(text: &str) -> LineEndings {
    let bytes = text.as_bytes();
    let (mut crlf, mut lf, mut lone_cr) = (false, false, false);
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'\r' {
            if index + 1 < bytes.len() && bytes[index + 1] == b'\n' {
                crlf = true;
                index += 2;
                continue;
            }
            lone_cr = true;
        } else if bytes[index] == b'\n' {
            lf = true;
        }
        index += 1;
    }
    if lone_cr || (crlf && lf) {
        LineEndings::Mixed
    } else if crlf {
        LineEndings::Crlf
    } else {
        LineEndings::Lf
    }
}

fn parse_put(text: &str) -> Result<Table, &'static str> {
    let (_, body) = strip_bom(text);
    let doc: DocumentMut = body.parse().map_err(|_| BAD_PUT)?;
    let mut table = doc.into_table();
    table.decor_mut().clear();
    table.set_dotted(false);
    table.set_implicit(false);
    Ok(table)
}

fn entry_table(table: &Table) -> Table {
    let mut table = table.clone();
    table.decor_mut().clear();
    table.set_dotted(false);
    table
}

fn render_entry(table: Table) -> String {
    let mut doc = DocumentMut::new();
    *doc.as_table_mut() = table;
    doc.to_string()
}

fn collect_table_order(doc: &DocumentMut) -> Vec<Vec<String>> {
    fn walk(table: &Table, path: &mut Vec<String>, found: &mut Vec<(isize, Vec<String>)>) {
        for (key, item) in table.iter() {
            if let Item::Table(child) = item {
                path.push(key.to_string());
                if !child.is_dotted()
                    && let Some(position) = child.position()
                {
                    found.push((position, path.clone()));
                }
                walk(child, path, found);
                path.pop();
            }
        }
    }
    let mut found = Vec::new();
    let mut path = Vec::new();
    walk(doc.as_table(), &mut path, &mut found);
    found.sort_by_key(|(position, _)| *position);
    found.into_iter().map(|(_, path)| path).collect()
}

fn relative_table_paths(table: &Table) -> Vec<Vec<String>> {
    fn walk(
        table: &Table,
        prefix: &mut Vec<String>,
        found: &mut Vec<(Option<isize>, usize, Vec<String>)>,
    ) {
        for (key, item) in table.iter() {
            if let Item::Table(child) = item {
                if child.is_dotted() {
                    walk(child, prefix, found);
                } else {
                    prefix.push(key.to_string());
                    let index = found.len();
                    found.push((child.position(), index, prefix.clone()));
                    walk(child, prefix, found);
                    prefix.pop();
                }
            }
        }
    }
    let mut found = Vec::new();
    let mut prefix = Vec::new();
    walk(table, &mut prefix, &mut found);
    found.sort_by_key(|(position, index, _)| (position.unwrap_or(isize::MAX), *index));
    found.into_iter().map(|(_, _, path)| path).collect()
}

fn table_ref<'a>(doc: &'a DocumentMut, path: &[String]) -> Option<&'a Table> {
    let mut table = doc.as_table();
    for key in path {
        table = table.get(key)?.as_table()?;
    }
    Some(table)
}

fn table_mut<'a>(doc: &'a mut DocumentMut, path: &[String]) -> Option<&'a mut Table> {
    let mut table = doc.as_table_mut();
    for key in path {
        table = table.get_mut(key)?.as_table_mut()?;
    }
    Some(table)
}

fn collect_table_keeps(
    table: &Table,
    path: &[String],
    orig_order: &[Vec<String>],
    fallback: Option<usize>,
    pending: &mut Vec<(Option<usize>, String)>,
) {
    let prefix = table
        .decor()
        .prefix()
        .and_then(RawString::as_str)
        .unwrap_or("")
        .to_string();
    let (keep, _) = split_prefix(&prefix);
    let anchor = orig_order
        .iter()
        .position(|found| found.as_slice() == path)
        .or(fallback);
    if !keep.is_empty() {
        pending.push((anchor, keep));
    }
    for (key, item) in table.iter() {
        if let Item::Table(child) = item {
            let mut child_path = path.to_vec();
            child_path.push(key.to_string());
            collect_table_keeps(child, &child_path, orig_order, anchor, pending);
        }
    }
}

fn split_prefix(prefix: &str) -> (String, String) {
    if prefix.is_empty() {
        return (String::new(), String::new());
    }
    let (content, had_newline) = match prefix.strip_suffix('\n') {
        Some(stripped) => (stripped, true),
        None => (prefix, false),
    };
    let lines: Vec<&str> = content.split('\n').collect();
    let mut start = lines.len();
    while start > 0 && lines[start - 1].trim_start().starts_with('#') {
        start -= 1;
    }
    if start == lines.len() {
        return (prefix.to_string(), String::new());
    }
    let mut keep = if start == 0 {
        String::new()
    } else {
        lines[..start].join("\n")
    };
    if had_newline && start > 0 {
        keep.push('\n');
    }
    let mut gone = lines[start..].join("\n");
    if had_newline {
        gone.push('\n');
    }
    (keep, gone)
}

fn insertion_slot(order: &[Vec<String>], names: &[String]) -> usize {
    let mut last = None;
    for (index, path) in order.iter().enumerate() {
        if path.len() >= 2 && path[0] == "mcp_servers" && names.iter().any(|name| name == &path[1])
        {
            last = Some(index);
        }
    }
    if let Some(index) = last {
        return index + 1;
    }
    if let Some(index) = order
        .iter()
        .position(|path| path.len() == 1 && path[0] == "mcp_servers")
    {
        return index + 1;
    }
    order.len()
}

fn apply_order(doc: &mut DocumentMut, order: &[Vec<String>]) {
    for (index, path) in order.iter().enumerate() {
        if let Some(table) = table_mut(doc, path) {
            table.set_position(Some((index + 1) as isize));
        }
    }
}

fn apply_keeps(doc: &mut DocumentMut, keeps: &[(Option<KeepTarget>, String)]) {
    let mut groups: Vec<(Option<KeepTarget>, String)> = Vec::new();
    for (target, keep) in keeps {
        if keep.is_empty() {
            continue;
        }
        if let Some((_, existing)) = groups.iter_mut().find(|(found, _)| found == target) {
            existing.push_str(keep);
        } else {
            groups.push((target.clone(), keep.clone()));
        }
    }
    let mut trailing = String::new();
    for (target, keep) in groups {
        match target {
            Some(KeepTarget::Table(path)) => {
                if let Some(table) = table_mut(doc, &path) {
                    prepend_table_prefix(table, &keep);
                } else {
                    trailing.push_str(&keep);
                }
            }
            Some(KeepTarget::InlineKey(parent, name)) => {
                let done = match table_mut(doc, &parent) {
                    Some(table) => prepend_key_prefix(table, &name, &keep),
                    None => false,
                };
                if !done {
                    trailing.push_str(&keep);
                }
            }
            None => trailing.push_str(&keep),
        }
    }
    if !trailing.is_empty() {
        let old = doc.trailing().as_str().unwrap_or("").to_string();
        doc.set_trailing(format!("{}{}", trailing, old));
    }
}

fn prepend_table_prefix(table: &mut Table, keep: &str) {
    let old = table
        .decor()
        .prefix()
        .and_then(RawString::as_str)
        .unwrap_or("")
        .to_string();
    table.decor_mut().set_prefix(format!("{}{}", keep, old));
}

fn prepend_key_prefix(table: &mut Table, name: &str, keep: &str) -> bool {
    let Some(key) = table.key(name) else {
        return false;
    };
    let old = key
        .leaf_decor()
        .prefix()
        .and_then(RawString::as_str)
        .unwrap_or("")
        .to_string();
    if let Some(mut key) = table.key_mut(name) {
        key.leaf_decor_mut().set_prefix(format!("{}{}", keep, old));
        true
    } else {
        false
    }
}

fn inline_remove(table: &mut InlineTable, name: &str) -> bool {
    let names: Vec<String> = table.iter().map(|(key, _)| key.to_string()).collect();
    let Some(position) = names.iter().position(|found| found == name) else {
        return false;
    };
    let Some((_, value)) = table.remove_entry(name) else {
        return false;
    };
    if position + 1 == names.len() && position > 0 {
        let tail = value
            .decor()
            .suffix()
            .cloned()
            .unwrap_or_else(|| RawString::from(" "));
        if let Some(previous) = table.get_mut(&names[position - 1]) {
            previous.decor_mut().set_suffix(tail);
        }
    }
    true
}

fn inline_insert(table: &mut InlineTable, name: &str, mut value: Value) {
    let last = table.iter().last().map(|(key, _)| key.to_string());
    let tail = if let Some(last) = last {
        table.get_mut(&last).map(|previous| {
            let suffix = previous
                .decor()
                .suffix()
                .cloned()
                .unwrap_or_else(|| RawString::from(" "));
            previous.decor_mut().set_suffix("");
            suffix
        })
    } else {
        None
    };
    if let Some(tail) = tail {
        value.decor_mut().set_suffix(tail);
    }
    table.insert(name, value);
}

fn table_to_inline(table: &Table) -> Result<InlineTable, &'static str> {
    let mut inline = InlineTable::new();
    for (key, item) in table.iter() {
        match item {
            Item::Value(value) => {
                let mut value = value.clone();
                clean_value(&mut value);
                inline.insert(key, value);
            }
            Item::Table(child) => {
                let nested = table_to_inline(child)?;
                let mut value = Value::InlineTable(nested);
                value.decor_mut().clear();
                inline.insert(key, value);
            }
            _ => return Err(BAD_PUT),
        }
    }
    Ok(inline)
}

fn clean_value(value: &mut Value) {
    value.decor_mut().clear();
    match value {
        Value::Array(array) => {
            for item in array.iter_mut() {
                clean_value(item);
            }
        }
        Value::InlineTable(table) => {
            table.decor_mut().clear();
            let keys: Vec<String> = table.iter().map(|(key, _)| key.to_string()).collect();
            for key_name in keys {
                if let Some(mut key) = table.key_mut(&key_name) {
                    key.leaf_decor_mut().clear();
                    key.dotted_decor_mut().clear();
                }
                if let Some(item) = table.get_mut(&key_name) {
                    clean_value(item);
                }
            }
        }
        _ => {}
    }
}

fn to_crlf(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut previous = '\0';
    for ch in text.chars() {
        if ch == '\n' && previous != '\r' {
            out.push('\r');
        }
        out.push(ch);
        previous = ch;
    }
    out
}

fn mixed_touches_crlf(original_body: &str, rendered: &str) -> bool {
    let mut flags = Vec::new();
    for line in original_body.split_inclusive('\n') {
        flags.push(line.ends_with("\r\n"));
    }
    let original_lf = original_body.replace("\r\n", "\n");
    let rendered = rendered.to_string();
    let diff = similar::TextDiff::from_lines(&original_lf, &rendered);
    for op in diff.ops() {
        if op.tag() == similar::DiffTag::Equal {
            for index in op.old_range() {
                if flags.get(index).copied().unwrap_or(false) {
                    return true;
                }
            }
        }
    }
    false
}

fn finish_edit(
    original: &str,
    doc: DocumentMut,
    bom: bool,
    endings: LineEndings,
    edit: &Edit<'_>,
) -> Result<String, &'static str> {
    let rendered = doc.to_string();
    let (_, original_body) = strip_bom(original);
    let body = match endings {
        LineEndings::Crlf => to_crlf(&rendered),
        LineEndings::Lf => rendered,
        LineEndings::Mixed => {
            if mixed_touches_crlf(original_body, &rendered) {
                return Err(MIXED_ENDINGS);
            }
            rendered
        }
    };
    let mut out = String::new();
    if bom {
        out.push('\u{feff}');
    }
    out.push_str(&body);
    check_safety(original, &out, edit)?;
    Ok(out)
}

fn parse_plain(text: &str) -> Result<toml::Table, &'static str> {
    let (_, body) = strip_bom(text);
    toml::from_str::<toml::Table>(body).map_err(|_| BAD_TOML)
}

fn parse_put_plain(text: &str) -> Result<toml::Table, &'static str> {
    let (_, body) = strip_bom(text);
    toml::from_str::<toml::Table>(body).map_err(|_| BAD_PUT)
}

fn take_servers(table: &mut toml::Table) -> Result<toml::Table, &'static str> {
    match table.remove("mcp_servers") {
        None => Ok(toml::Table::new()),
        Some(toml::Value::Table(servers)) => Ok(servers),
        Some(_) => Err(BAD_PARENT),
    }
}

fn check_safety(original: &str, new: &str, edit: &Edit<'_>) -> Result<(), &'static str> {
    let mut before = parse_plain(original)?;
    let mut after = parse_plain(new)?;
    let before_servers = take_servers(&mut before)?;
    let after_servers = take_servers(&mut after)?;
    if before != after {
        return Err(CHANGED_ELSEWHERE);
    }
    let mut expected = before_servers;
    for name in &edit.remove {
        expected.remove(*name);
    }
    for (name, value) in &edit.put {
        expected.insert(
            (*name).to_string(),
            toml::Value::Table(parse_put_plain(value.expose())?),
        );
    }
    if after_servers != expected {
        return Err(CHANGED_SERVERS);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn brisk(text: &str) -> Hidden {
        Hidden::new(text.to_string())
    }

    #[test]
    fn comments_and_order_elsewhere_survive() {
        let before = r#"# Codex settings
model = "gpt-5"
approval_policy = "on-request"

[projects."C:\\work"]
trust_level = "trusted"

[projects.'C:\notes']
trust_level = "trusted"

# keep this comment
[mcp_servers.one]
command = "one-bin"
args = ["--flag"]

[mcp_servers.two]
command = "two-bin"

# about three
[mcp_servers.three]
command = "three-bin"
"#;
        let after = r#"# Codex settings
model = "gpt-5"
approval_policy = "on-request"

[projects."C:\\work"]
trust_level = "trusted"

[projects.'C:\notes']
trust_level = "trusted"

# keep this comment
[mcp_servers.one]
command = "one-bin"
args = ["--flag"]


# about three
[mcp_servers.three]
command = "three-bin"

[mcp_servers.brisk]
command = "brisk-bin"
"#;
        let put = brisk("command = \"brisk-bin\"\n");
        let edited = edit(
            before,
            &Edit {
                remove: vec!["two"],
                put: vec![("brisk", &put)],
            },
        )
        .unwrap();
        assert_eq!(edited, after);
    }

    #[test]
    fn a_server_goes_with_its_sub_tables() {
        let before = "[mcp_servers.a]\ncommand = \"a\"\n\n[mcp_servers.a.env]\nK = \"SENTINEL-a\"\n\n[other]\nx = 1\n\n[mcp_servers.b]\ncommand = \"b\"\n\n[mcp_servers.b.env]\nB = \"SENTINEL-b\"\n\n[mcp_servers.a.extra]\nN = 2\n\n[mcp_servers.c]\ncommand = \"c\"\n";
        let after = "\n\n[other]\nx = 1\n\n[mcp_servers.b]\ncommand = \"b\"\n\n[mcp_servers.b.env]\nB = \"SENTINEL-b\"\n\n\n[mcp_servers.c]\ncommand = \"c\"\n";
        let edited = edit(
            before,
            &Edit {
                remove: vec!["a"],
                put: Vec::new(),
            },
        )
        .unwrap();
        assert_eq!(edited, after);
        let names: Vec<String> = entries(&edited)
            .unwrap()
            .into_iter()
            .map(|(name, _)| name)
            .collect();
        assert_eq!(names, vec!["b", "c"]);
    }

    #[test]
    fn inline_servers() {
        let before = "mcp_servers = { a = { command = \"a\" }, b = { command = \"b\" }, c = { command = \"c\" } }\n";
        let after = "mcp_servers = { a = { command = \"a\" }, c = { command = \"c\" }, brisk = { command = \"x\" } }\n";
        let put = brisk("command = \"x\"\n");
        let edited = edit(
            before,
            &Edit {
                remove: vec!["b"],
                put: vec![("brisk", &put)],
            },
        )
        .unwrap();
        assert_eq!(edited, after);

        let before =
            "[mcp_servers]\na = { command = \"a\" }\nb = { command = \"b\" }\n\n[other]\nx = 1\n";
        let after = "[mcp_servers]\nb = { command = \"b\" }\n\n[mcp_servers.brisk]\ncommand = \"x\"\n\n[other]\nx = 1\n";
        let edited = edit(
            before,
            &Edit {
                remove: vec!["a"],
                put: vec![("brisk", &put)],
            },
        )
        .unwrap();
        assert_eq!(edited, after);

        let dotted = "mcp_servers.a.command = \"a\"\nmodel = \"m\"\n";
        let listed = entries(dotted).unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].0, "a");
        assert_eq!(listed[0].1.expose(), "command = \"a\"\n");
        let removed = edit(
            dotted,
            &Edit {
                remove: vec!["a"],
                put: Vec::new(),
            },
        )
        .unwrap();
        assert_eq!(removed, "model = \"m\"\n");
    }

    #[test]
    fn quoted_names() {
        let before = "[mcp_servers.\"my server\"]\ncommand = \"space\"\n\n[mcp_servers.\"a.b\"]\ncommand = \"dot\"\n";
        let names: Vec<String> = entries(before)
            .unwrap()
            .into_iter()
            .map(|(name, _)| name)
            .collect();
        assert_eq!(names, vec!["my server", "a.b"]);
        let put = brisk("command = \"changed\"\n");
        let after = "[mcp_servers.\"my server\"]\ncommand = \"changed\"\n\n[mcp_servers.\"a.b\"]\ncommand = \"dot\"\n";
        let edited = edit(
            before,
            &Edit {
                remove: Vec::new(),
                put: vec![("my server", &put)],
            },
        )
        .unwrap();
        assert_eq!(edited, after);

        let before = "[mcp_servers.a]\ncommand = \"a\"\n";
        let after =
            "[mcp_servers.a]\ncommand = \"a\"\n\n[mcp_servers.\"new server\"]\ncommand = \"new\"\n";
        let edited = edit(
            before,
            &Edit {
                remove: Vec::new(),
                put: vec![("new server", &brisk("command = \"new\"\n"))],
            },
        )
        .unwrap();
        assert_eq!(edited, after);
    }

    #[test]
    fn replace_in_place() {
        let before = "model = \"m\"\n\n[mcp_servers.a]\ncommand = \"old\"\nargs = [\"1\"]\n\n# about b\n[mcp_servers.b]\ncommand = \"b\"\n\n[mcp_servers.c]\ncommand = \"c\"\n";
        let after = "model = \"m\"\n\n[mcp_servers.a]\ncommand = \"new\"\nargs = [\"2\"]\n\n[mcp_servers.a.env]\nK = \"SENTINEL-new\"\n\n# about b\n[mcp_servers.b]\ncommand = \"b\"\n\n[mcp_servers.c]\ncommand = \"c\"\n";
        let put = brisk("command = \"new\"\nargs = [\"2\"]\n\n[env]\nK = \"SENTINEL-new\"\n");
        let edited = edit(
            before,
            &Edit {
                remove: Vec::new(),
                put: vec![("a", &put)],
            },
        )
        .unwrap();
        assert_eq!(edited, after);
    }

    #[test]
    fn adds_the_first_server() {
        let put = brisk("command = \"brisk\"\n");
        let before = "model = \"m\"\n\n[other]\nx = 1\n";
        let after = "model = \"m\"\n\n[other]\nx = 1\n\n[mcp_servers.brisk]\ncommand = \"brisk\"\n";
        let edited = edit(
            before,
            &Edit {
                remove: Vec::new(),
                put: vec![("brisk", &put)],
            },
        )
        .unwrap();
        assert_eq!(edited, after);

        let after = "[mcp_servers.brisk]\ncommand = \"brisk\"\n";
        let edited = edit(
            "",
            &Edit {
                remove: Vec::new(),
                put: vec![("brisk", &put)],
            },
        )
        .unwrap();
        assert_eq!(edited, after);

        let before = "# only a comment\n# another\n";
        let after = "[mcp_servers.brisk]\ncommand = \"brisk\"\n# only a comment\n# another\n";
        let edited = edit(
            before,
            &Edit {
                remove: Vec::new(),
                put: vec![("brisk", &put)],
            },
        )
        .unwrap();
        assert_eq!(edited, after);
    }

    #[test]
    fn keeps_windows_line_endings() {
        let before = "[mcp_servers.a]\r\ncommand = \"a\"\r\n";
        let after = "[mcp_servers.brisk]\r\ncommand = \"brisk\"\r\n";
        let put = brisk("command = \"brisk\"\n");
        let edited = edit(
            before,
            &Edit {
                remove: vec!["a"],
                put: vec![("brisk", &put)],
            },
        )
        .unwrap();
        assert_eq!(edited, after);
        let bytes = edited.as_bytes();
        for (index, byte) in bytes.iter().enumerate() {
            if *byte == b'\n' {
                assert!(index > 0 && bytes[index - 1] == b'\r');
            }
        }

        let mixed = "model = \"m\"\r\n[mcp_servers.a]\ncommand = \"a\"\n";
        let edited = edit(
            mixed,
            &Edit {
                remove: Vec::new(),
                put: vec![("a", &put)],
            },
        );
        assert!(edited.err().is_some());
    }

    #[test]
    fn keeps_a_byte_order_mark() {
        let before = "\u{feff}# top\n[mcp_servers.a]\ncommand = \"a\"\n";
        let after = "\u{feff}# top\n[mcp_servers.a]\ncommand = \"brisk\"\n";
        let put = brisk("command = \"brisk\"\n");
        let listed = entries(before).unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].0, "a");
        assert_eq!(listed[0].1.expose(), "command = \"a\"\n");
        let edited = edit(
            before,
            &Edit {
                remove: Vec::new(),
                put: vec![("a", &put)],
            },
        )
        .unwrap();
        assert_eq!(edited, after);
    }

    #[test]
    fn comment_above_a_removed_server() {
        let before = "# directly above a\n[mcp_servers.a]\ncommand = \"a\"\n\n# about b\n[mcp_servers.b]\ncommand = \"b\"\n";
        let after = "\n# about b\n[mcp_servers.b]\ncommand = \"b\"\n";
        let edited = edit(
            before,
            &Edit {
                remove: vec!["a"],
                put: Vec::new(),
            },
        )
        .unwrap();
        assert_eq!(edited, after);

        let before = "# general note about servers\n\n[mcp_servers.a]\ncommand = \"a\"\n\n[mcp_servers.b]\ncommand = \"b\"\n";
        let after = "# general note about servers\n\n\n[mcp_servers.b]\ncommand = \"b\"\n";
        let edited = edit(
            before,
            &Edit {
                remove: vec!["a"],
                put: Vec::new(),
            },
        )
        .unwrap();
        assert_eq!(edited, after);
    }

    #[test]
    fn broken_files_are_errors() {
        assert!(entries("mcp_servers = 5\n").err().is_some());
        assert!(entries("mcp_servers.a = 5\n").err().is_some());
        let put = brisk("command = \"brisk\"\n");
        let add = Edit {
            remove: Vec::new(),
            put: vec![("brisk", &put)],
        };
        assert!(edit("mcp_servers = 5\n", &add).err().is_some());
        assert!(edit("mcp_servers.a = 5\n", &add).err().is_some());
        assert!(
            edit(
                "[mcp_servers.a]\ncommand = \"x\"\n",
                &Edit {
                    remove: vec!["missing"],
                    put: Vec::new(),
                }
            )
            .err()
            .is_some()
        );

        let sample = "[mcp_servers.a]\ncommand = \"x\"\n\n[mcp_servers.a.env]\nK = \"SENTINEL\"\n";
        for end in 0..=sample.len() {
            let prefix = &sample[..end];
            let _ = entries(prefix);
            let _ = edit(prefix, &add);
        }

        let duplicate = "[mcp_servers.a]\ncommand = \"x\"\n\n[mcp_servers.a]\ncommand = \"y\"\n";
        assert!(entries(duplicate).err().is_some());
        assert!(edit(duplicate, &add).err().is_some());
    }

    #[test]
    fn there_and_back() {
        let before = "model = \"m\"\n\n[mcp_servers.a]\ncommand = \"a\"\nargs = [\"--x\"]\n\n[mcp_servers.b]\ncommand = \"b\"\nenv = { K = \"SENTINEL-b\" }\n";
        let original: toml::Table = toml::from_str(before).unwrap();
        let listed = entries(before).unwrap();
        let a_text = &listed.iter().find(|(name, _)| name == "a").unwrap().1;
        let b_text = &listed.iter().find(|(name, _)| name == "b").unwrap().1;
        let brisk = brisk("command = \"brisk\"\n");
        let first = edit(
            before,
            &Edit {
                remove: vec!["a", "b"],
                put: vec![("brisk", &brisk)],
            },
        )
        .unwrap();
        let after_first = entries(&first).unwrap();
        assert_eq!(after_first.len(), 1);
        let brisk_text = &after_first[0].1;
        assert_eq!(after_first[0].0, "brisk");
        let second = edit(
            &first,
            &Edit {
                remove: vec!["brisk"],
                put: vec![("a", a_text), ("b", b_text)],
            },
        )
        .unwrap();
        let restored: toml::Table = toml::from_str(&second).unwrap();
        assert_eq!(restored, original);
        let _ = brisk_text;
    }

    #[test]
    fn entry_text_stands_alone() {
        let files = [
            "[mcp_servers.a]\ncommand = \"a\"\nargs = [\"--x\"]\n\n[mcp_servers.a.env]\nK = \"SENTINEL-a\"\n\n[mcp_servers.b]\ncommand = \"b\"\n",
            "mcp_servers = { a = { command = \"a\", env = { K = \"SENTINEL-a\" } }, b = { command = \"b\" } }\n",
            "[mcp_servers]\na = { command = \"a\" }\nb.command = \"b\"\n",
        ];
        for file in files {
            let plain: toml::Table = toml::from_str(file).unwrap();
            let servers = match plain.get("mcp_servers") {
                Some(toml::Value::Table(servers)) => servers,
                _ => panic!("expected mcp_servers table"),
            };
            let listed = entries(file).unwrap();
            assert_eq!(listed.len(), servers.len());
            for (name, text) in listed {
                let entry: toml::Table = toml::from_str(text.expose()).unwrap();
                let expected = match servers.get(&name) {
                    Some(toml::Value::Table(table)) => table,
                    _ => panic!("expected server table"),
                };
                assert_eq!(&entry, expected);
            }
        }
    }
}
