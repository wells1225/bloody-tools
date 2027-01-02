//! Exact edits of Codex's `config.toml`.

use super::Edit;
use crate::backends::hidden::Hidden;
use toml_edit::{Document, DocumentMut, InlineTable, Item, RawString, Table, Value};

type Span = std::ops::Range<usize>;
type Res<T> = Result<T, &'static str>;

const BAD_TOML: &str = "the settings file is not valid TOML";
const BAD_PUT: &str = "a server to add is not valid TOML";
const BAD_PARENT: &str = "mcp_servers is not a table";
const BAD_SERVER: &str = "a server is not a table";
const BAD_FORM: &str = "this server cannot be edited exactly";
const MISSING: &str = "a server to remove is not in the file";
const CHANGED_ELSEWHERE: &str = "the edit would change settings outside mcp_servers";
const CHANGED_SERVERS: &str = "the edit would not keep the servers as asked";
const BOM: &str = "\u{feff}";

/// The text of one entry is a small TOML document with the keys of that server's table.
pub(super) fn entries(text: &str) -> Res<Vec<(String, Hidden)>> {
    let doc: DocumentMut = strip_bom(text).1.parse().map_err(|_| BAD_TOML)?;
    let mut out = Vec::new();
    match doc.as_table().get("mcp_servers") {
        None => return Ok(out),
        Some(Item::Table(servers)) => {
            for (name, item) in servers.iter() {
                out.push((name.into(), Hidden::new(render_entry(entry_table(item)?))));
            }
        }
        Some(Item::Value(v)) => {
            for (name, value) in inline_of(v, BAD_PARENT)?.iter() {
                let table = entry_table(&Item::Value(value.clone()))?;
                out.push((name.into(), Hidden::new(render_entry(table))));
            }
        }
        Some(_) => return Err(BAD_PARENT),
    }
    Ok(out)
}

pub(super) fn edit(text: &str, edit: &Edit<'_>) -> Res<String> {
    let doc = Document::parse(text).map_err(|_| BAD_TOML)?;
    if let Some(item) = doc.as_table().get("mcp_servers") {
        match item {
            Item::Value(v) if v.is_inline_table() => {
                let out = edit_inline(text, &doc, edit)?;
                check_safety(text, &out, edit)?;
                return Ok(out);
            }
            Item::Table(_) => {}
            _ => return Err(BAD_PARENT),
        }
    }
    let parent = doc.as_table().get("mcp_servers").and_then(Item::as_table);
    let servers = match parent {
        Some(table) => collect_servers(table, text)?,
        None => Vec::new(),
    };
    if edit
        .remove
        .iter()
        .any(|name| !servers.iter().any(|s| s.name == *name))
    {
        return Err(MISSING);
    }
    let puts = parse_puts(edit)?;
    if edit.remove.is_empty() && puts.is_empty() {
        return Ok(text.to_string());
    }
    let out = edit_blocks(text, parent, &servers, edit, puts)?;
    check_safety(text, &out, edit)?;
    Ok(out)
}

fn parse_puts(edit: &Edit<'_>) -> Res<Vec<(String, Table)>> {
    edit.put
        .iter()
        .map(|(name, value)| Ok(((*name).to_string(), parse_put(value.expose())?)))
        .collect()
}

fn inline_of<'a>(value: &'a Value, bad: &'static str) -> Res<&'a InlineTable> {
    value.as_inline_table().ok_or(bad)
}

fn needed<T>(value: Option<T>) -> Res<T> {
    value.ok_or(BAD_FORM)
}

fn entry_table(item: &Item) -> Res<Table> {
    let mut table = match item {
        Item::Table(table) => table.clone(),
        Item::Value(value) => inline_of(value, BAD_SERVER)?.clone().into_table(),
        _ => return Err(BAD_SERVER),
    };
    table.decor_mut().clear();
    table.set_dotted(false);
    Ok(table)
}

fn render_entry(table: Table) -> String {
    let mut doc = DocumentMut::new();
    *doc.as_table_mut() = table;
    doc.to_string()
}

fn edit_inline(text: &str, doc: &Document<&str>, edit: &Edit<'_>) -> Res<String> {
    let parent = doc
        .as_table()
        .get("mcp_servers")
        .and_then(Item::as_value)
        .ok_or(BAD_PARENT)?;
    let source = inline_of(parent, BAD_PARENT)?;
    if source.iter().any(|(_, v)| v.as_inline_table().is_none()) {
        return Err(BAD_SERVER);
    }
    if edit.remove.iter().any(|name| !source.contains_key(name)) {
        return Err(MISSING);
    }
    let puts = parse_puts(edit)?;
    if edit.remove.is_empty() && puts.is_empty() {
        return Ok(text.to_string());
    }
    let span = needed(parent.span())?;
    let mut doc: DocumentMut = text.parse().map_err(|_| BAD_TOML)?;
    let table = doc
        .as_table_mut()
        .get_mut("mcp_servers")
        .and_then(Item::as_value_mut)
        .and_then(Value::as_inline_table_mut)
        .ok_or(BAD_PARENT)?;
    for name in &edit.remove {
        if !inline_remove(table, name) {
            return Err(MISSING);
        }
    }
    for (name, put) in puts {
        let fresh = table_to_inline(&put)?;
        if table.contains_key(&name) {
            let key = table.key(&name).cloned().ok_or(BAD_SERVER)?;
            let decor = table
                .get(&name)
                .map(|v| v.decor().clone())
                .ok_or(BAD_SERVER)?;
            let mut value = Value::InlineTable(fresh);
            *value.decor_mut() = decor;
            table.insert_formatted(&key, value);
        } else {
            inline_insert(table, &name, Value::InlineTable(fresh));
        }
    }
    table.decor_mut().clear();
    Ok(format!(
        "{}{}{}",
        &text[..span.start],
        table,
        &text[span.end..]
    ))
}

struct Block {
    range: Span,
    content_end: usize,
    trailing_blank: bool,
    header: usize,
}

struct Server {
    name: String,
    blocks: Vec<Block>,
    key_lines: Vec<Span>,
    value_span: Option<Span>,
}

fn collect_servers(parent: &Table, text: &str) -> Res<Vec<Server>> {
    let mut out = Vec::new();
    for (name, item) in parent.iter() {
        let mut server = Server {
            name: name.into(),
            blocks: Vec::new(),
            key_lines: Vec::new(),
            value_span: None,
        };
        match item {
            Item::Table(table) => {
                collect_blocks(table, text, &mut server.blocks, &mut server.key_lines)?;
                server.blocks.sort_by_key(|b| b.range.start);
                if server.blocks.is_empty() && server.key_lines.is_empty() {
                    return Err(BAD_SERVER);
                }
            }
            Item::Value(value) => {
                if value.as_inline_table().is_none() {
                    return Err(BAD_SERVER);
                }
                let key = needed(parent.key(name).and_then(|k| k.span()))?;
                let span = needed(value.span())?;
                server.key_lines.push(key_line_range(text, key, span.end));
                server.value_span = Some(span);
            }
            _ => return Err(BAD_SERVER),
        }
        out.push(server);
    }
    Ok(out)
}

fn collect_blocks(
    table: &Table,
    text: &str,
    out: &mut Vec<Block>,
    key_lines: &mut Vec<Span>,
) -> Res<()> {
    if table.is_dotted() {
        for (name, item) in table.iter() {
            match item {
                Item::Value(value) => {
                    let key = needed(table.key(name).and_then(|k| k.span()))?;
                    let span = needed(value.span())?;
                    key_lines.push(key_line_range(text, key, span.end));
                }
                Item::Table(child) => collect_blocks(child, text, out, key_lines)?,
                Item::ArrayOfTables(_) => return Err(BAD_FORM),
                _ => {}
            }
        }
        return Ok(());
    }
    if !table.is_implicit() && table.span().is_some() {
        out.push(make_block(table, text)?);
    }
    for (_, item) in table.iter() {
        match item {
            Item::Table(child) if !child.is_dotted() => {
                collect_blocks(child, text, out, key_lines)?;
            }
            Item::ArrayOfTables(_) => return Err(BAD_FORM),
            _ => {}
        }
    }
    Ok(())
}

fn key_line_range(text: &str, key: Span, value_end: usize) -> Span {
    let start = expand_comments_up(text, line_start(text, key.start));
    start..line_end(text, key.end.max(value_end))
}

fn make_block(table: &Table, text: &str) -> Res<Block> {
    let header = needed(table.span())?;
    let header = line_start(text, header.start);
    let start = expand_comments_up(text, header);
    let content_end = line_end(text, last_value_end(table).unwrap_or(header));
    let mut end = content_end;
    let mut trailing_blank = false;
    if content_end < text.len() {
        let next = line_end(text, content_end);
        if text[content_end..next].trim().is_empty() {
            end = next;
            trailing_blank = true;
        }
    }
    Ok(Block {
        range: start..end,
        content_end,
        trailing_blank,
        header,
    })
}

fn edit_blocks(
    text: &str,
    parent: Option<&Table>,
    servers: &[Server],
    edit: &Edit<'_>,
    puts: Vec<(String, Table)>,
) -> Res<String> {
    let eol = eol(text);
    let renamed = match (edit.remove.as_slice(), puts.as_slice()) {
        (["brisk"], [(name, _)]) if name == "bloody-tools" => Some("brisk"),
        _ => None,
    };
    let mut cuts: Vec<Span> = Vec::new();
    let mut ops: Vec<(Span, String)> = Vec::new();
    for s in servers {
        if edit.remove.iter().any(|name| *name == s.name)
            && !(renamed == Some(&s.name) && !s.blocks.is_empty())
        {
            cuts.extend(s.blocks.iter().map(|b| b.range.clone()));
            cuts.extend(s.key_lines.iter().cloned());
        }
    }
    let mut inserts = Vec::new();
    let mut replaced = Vec::new();
    let mut fresh = Vec::new();
    for (name, table) in puts {
        let removed = edit.remove.iter().any(|remove| *remove == name);
        let existing = if removed {
            None
        } else {
            servers
                .iter()
                .find(|s| s.name == name || (renamed == Some(&s.name) && !s.blocks.is_empty()))
        };
        match existing {
            Some(s) if !s.blocks.is_empty() => {
                cuts.extend(s.blocks.iter().map(|b| b.range.clone()));
                cuts.extend(s.key_lines.iter().cloned());
                replaced.push(name.clone());
                let first = &s.blocks[0];
                let comments = &text[first.range.start..first.header];
                let mut block_text = format!("{comments}{}", render_block(&name, table, eol)?);
                if first.trailing_blank {
                    block_text.push_str(eol);
                }
                inserts.push((first.range.start, block_text));
            }
            Some(s) => {
                let span = needed(s.value_span.clone())?;
                ops.push((span, render_inline(&table, eol)?));
            }
            None => fresh.push((name, table)),
        }
    }
    let mut anchor: Option<usize> = None;
    // A table header after a root-level dotted key would claim any root settings below it.
    let root_keys = parent.is_some_and(Table::is_dotted);
    for s in servers {
        if edit.remove.iter().any(|name| *name == s.name) || replaced.contains(&s.name) {
            continue;
        }
        let ends = s.blocks.iter().map(|b| b.content_end);
        let lines = s
            .key_lines
            .iter()
            .filter(|_| !root_keys)
            .map(|line| line.end);
        for end in ends.chain(lines) {
            anchor = Some(anchor.map_or(end, |old| old.max(end)));
        }
    }
    if let Some(p) = parent
        && !p.is_implicit()
        && !p.is_dotted()
        && let Some(span) = p.span()
    {
        let end = line_end(text, span.end);
        anchor = Some(anchor.map_or(end, |old| old.max(end)));
    }
    for cut in cuts.clone() {
        ops.push((cut, String::new()));
    }
    for (pos, block_text) in inserts {
        ops.push((pos..pos, block_text));
    }
    if !fresh.is_empty() {
        let pos = anchor.unwrap_or(text.len());
        let mut inserted = insertion_prefix(text, pos, &cuts, eol);
        for (i, (name, table)) in fresh.into_iter().enumerate() {
            if i > 0 {
                inserted.push_str(eol);
            }
            inserted.push_str(&render_block(&name, table, eol)?);
        }
        ops.push((pos..pos, inserted));
    }
    assemble(text, ops)
}

fn assemble(text: &str, mut ops: Vec<(Span, String)>) -> Res<String> {
    ops.sort_by_key(|(range, _)| (range.start, range.end));
    let mut cursor = 0;
    for (range, _) in &ops {
        if range.start < cursor || range.end > text.len() {
            return Err(BAD_FORM);
        }
        cursor = cursor.max(range.end);
    }
    let mut out = String::with_capacity(text.len());
    cursor = 0;
    for (range, replacement) in ops {
        out.push_str(&text[cursor..range.start]);
        out.push_str(&replacement);
        cursor = cursor.max(range.end);
    }
    out.push_str(&text[cursor..]);
    Ok(out)
}

fn strip_bom(text: &str) -> (bool, &str) {
    text.strip_prefix(BOM)
        .map_or((false, text), |rest| (true, rest))
}

fn eol(text: &str) -> &'static str {
    let b = text.as_bytes();
    let i = text.find('\n').unwrap_or(0);
    if i > 0 && b.get(i - 1) == Some(&b'\r') {
        "\r\n"
    } else {
        "\n"
    }
}

fn line_start(text: &str, offset: usize) -> usize {
    let base = text.len() - strip_bom(text).1.len();
    let from = offset.min(text.len()).max(base);
    text[..from].rfind('\n').map_or(base, |i| (i + 1).max(base))
}

fn line_end(text: &str, offset: usize) -> usize {
    let from = offset.min(text.len());
    text[from..].find('\n').map_or(text.len(), |i| from + i + 1)
}

fn prev_line_start(text: &str, start: usize) -> Option<usize> {
    let base = text.len() - strip_bom(text).1.len();
    (start > base).then(|| {
        let previous = text[..start - 1].rfind('\n').map_or(base, |i| i + 1);
        previous.max(base)
    })
}

fn expand_comments_up(text: &str, mut start: usize) -> usize {
    while let Some(previous) = prev_line_start(text, start) {
        if !text[previous..start].trim_start().starts_with('#') {
            break;
        }
        start = previous;
    }
    start
}

fn last_value_end(table: &Table) -> Option<usize> {
    table
        .iter()
        .filter_map(|(_, item)| match item {
            Item::Value(value) => value.span().map(|span| span.end),
            Item::Table(child) if child.is_dotted() => last_value_end(child),
            _ => None,
        })
        .max()
}

fn insertion_prefix(text: &str, pos: usize, cuts: &[Span], eol: &str) -> String {
    let mut tail: Vec<u8> = Vec::new();
    let mut i = pos;
    while i > 0 && tail.len() < 4 {
        i -= 1;
        if !cuts.iter().any(|r| r.start <= i && i < r.end) {
            tail.push(text.as_bytes()[i]);
        }
    }
    if tail.is_empty() {
        return String::new();
    }
    let ends_lf = tail[0] == b'\n';
    let blank = (tail.len() > 1 && tail[0] == b'\n' && tail[1] == b'\n')
        || (tail.len() > 3
            && tail[0] == b'\n'
            && tail[1] == b'\r'
            && tail[2] == b'\n'
            && tail[3] == b'\r');
    let mut prefix = String::new();
    if !ends_lf {
        prefix.push_str(eol);
    }
    if !blank {
        prefix.push_str(eol);
    }
    prefix
}

fn with_eol(text: String, eol: &str) -> String {
    if eol == "\r\n" {
        text.replace('\n', "\r\n")
    } else {
        text
    }
}

fn parse_put(text: &str) -> Res<Table> {
    let doc: DocumentMut = strip_bom(text).1.parse().map_err(|_| BAD_PUT)?;
    let mut table = doc.into_table();
    table.decor_mut().clear();
    table.set_dotted(false);
    table.set_implicit(false);
    Ok(table)
}

fn table_to_inline(table: &Table) -> Res<InlineTable> {
    let mut inline = InlineTable::new();
    for (key, item) in table.iter() {
        let mut value = match item {
            Item::Value(value) => value.clone(),
            Item::Table(child) => Value::InlineTable(table_to_inline(child)?),
            _ => return Err(BAD_PUT),
        };
        value.decor_mut().clear();
        inline.insert(key, value);
    }
    Ok(inline)
}

fn render_block(name: &str, table: Table, eol: &str) -> Res<String> {
    let mut servers = Table::new();
    servers.set_implicit(true);
    servers.insert(name, Item::Table(table));
    let mut doc = DocumentMut::new();
    doc.as_table_mut()
        .insert("mcp_servers", Item::Table(servers));
    Ok(with_eol(doc.to_string(), eol))
}

fn render_inline(table: &Table, eol: &str) -> Res<String> {
    let mut inline = table_to_inline(table)?;
    inline.decor_mut().clear();
    Ok(with_eol(inline.to_string(), eol))
}

fn inline_remove(table: &mut InlineTable, name: &str) -> bool {
    let names: Vec<String> = table.iter().map(|(key, _)| key.into()).collect();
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
    if let Some(last) = last {
        let tail = table.get_mut(&last).map(|previous| {
            let suffix = previous
                .decor()
                .suffix()
                .cloned()
                .unwrap_or_else(|| RawString::from(" "));
            previous.decor_mut().set_suffix("");
            suffix
        });
        if let Some(tail) = tail {
            value.decor_mut().set_suffix(tail);
        }
    }
    table.insert(name, value);
}

fn take_servers(table: &mut toml::Table) -> Res<toml::Table> {
    match table.remove("mcp_servers") {
        None => Ok(toml::Table::new()),
        Some(toml::Value::Table(servers)) => Ok(servers),
        Some(_) => Err(BAD_PARENT),
    }
}

fn check_safety(original: &str, new: &str, edit: &Edit<'_>) -> Res<()> {
    let parse = |text: &str, bad: &'static str| -> Res<toml::Table> {
        toml::from_str::<toml::Table>(strip_bom(text).1).map_err(|_| bad)
    };
    let mut before = parse(original, BAD_TOML)?;
    let mut after = parse(new, BAD_TOML)?;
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
            toml::Value::Table(parse(value.expose(), BAD_PUT)?),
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

    fn bloody_tools(text: &str) -> Hidden {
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

[mcp_servers.bloody-tools]
command = "bloody-tools-bin"
"#;
        let put = bloody_tools("command = \"bloody-tools-bin\"\n");
        let edited = edit(
            before,
            &Edit {
                remove: vec!["two"],
                put: vec![("bloody-tools", &put)],
            },
        )
        .unwrap();
        assert_eq!(edited, after);
    }

    #[test]
    fn a_server_goes_with_its_sub_tables() {
        let before = "[mcp_servers.a]\ncommand = \"a\"\n\n[mcp_servers.a.env]\nK = \"SENTINEL-a\"\n\n[other]\nx = 1\n\n[mcp_servers.b]\ncommand = \"b\"\n\n[mcp_servers.b.env]\nB = \"SENTINEL-b\"\n\n[mcp_servers.a.extra]\nN = 2\n\n[mcp_servers.c]\ncommand = \"c\"\n";
        let after = "[other]\nx = 1\n\n[mcp_servers.b]\ncommand = \"b\"\n\n[mcp_servers.b.env]\nB = \"SENTINEL-b\"\n\n[mcp_servers.c]\ncommand = \"c\"\n";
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
        let after = "mcp_servers = { a = { command = \"a\" }, c = { command = \"c\" }, bloody-tools = { command = \"x\" } }\n";
        let put = bloody_tools("command = \"x\"\n");
        let edited = edit(
            before,
            &Edit {
                remove: vec!["b"],
                put: vec![("bloody-tools", &put)],
            },
        )
        .unwrap();
        assert_eq!(edited, after);

        let before =
            "[mcp_servers]\na = { command = \"a\" }\nb = { command = \"b\" }\n\n[other]\nx = 1\n";
        let after = "[mcp_servers]\nb = { command = \"b\" }\n\n[mcp_servers.bloody-tools]\ncommand = \"x\"\n\n[other]\nx = 1\n";
        let edited = edit(
            before,
            &Edit {
                remove: vec!["a"],
                put: vec![("bloody-tools", &put)],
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
        let put = bloody_tools("command = \"changed\"\n");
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
                put: vec![("new server", &bloody_tools("command = \"new\"\n"))],
            },
        )
        .unwrap();
        assert_eq!(edited, after);
    }

    #[test]
    fn replace_in_place() {
        let before = "model = \"m\"\n\n[mcp_servers.a]\ncommand = \"old\"\nargs = [\"1\"]\n\n# about b\n[mcp_servers.b]\ncommand = \"b\"\n\n[mcp_servers.c]\ncommand = \"c\"\n";
        let after = "model = \"m\"\n\n[mcp_servers.a]\ncommand = \"new\"\nargs = [\"2\"]\n\n[mcp_servers.a.env]\nK = \"SENTINEL-new\"\n\n# about b\n[mcp_servers.b]\ncommand = \"b\"\n\n[mcp_servers.c]\ncommand = \"c\"\n";
        let put =
            bloody_tools("command = \"new\"\nargs = [\"2\"]\n\n[env]\nK = \"SENTINEL-new\"\n");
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
        let put = bloody_tools("command = \"bloody-tools\"\n");
        let before = "model = \"m\"\n\n[other]\nx = 1\n";
        let after = "model = \"m\"\n\n[other]\nx = 1\n\n[mcp_servers.bloody-tools]\ncommand = \"bloody-tools\"\n";
        let edited = edit(
            before,
            &Edit {
                remove: Vec::new(),
                put: vec![("bloody-tools", &put)],
            },
        )
        .unwrap();
        assert_eq!(edited, after);

        let after = "[mcp_servers.bloody-tools]\ncommand = \"bloody-tools\"\n";
        let edited = edit(
            "",
            &Edit {
                remove: Vec::new(),
                put: vec![("bloody-tools", &put)],
            },
        )
        .unwrap();
        assert_eq!(edited, after);

        let before = "# only a comment\n# another\n";
        let after = "# only a comment\n# another\n\n[mcp_servers.bloody-tools]\ncommand = \"bloody-tools\"\n";
        let edited = edit(
            before,
            &Edit {
                remove: Vec::new(),
                put: vec![("bloody-tools", &put)],
            },
        )
        .unwrap();
        assert_eq!(edited, after);
    }

    #[test]
    fn keeps_windows_line_endings() {
        let before = "[mcp_servers.a]\r\ncommand = \"a\"\r\n";
        let after = "[mcp_servers.bloody-tools]\r\ncommand = \"bloody-tools\"\r\n";
        let put = bloody_tools("command = \"bloody-tools\"\n");
        let edited = edit(
            before,
            &Edit {
                remove: vec!["a"],
                put: vec![("bloody-tools", &put)],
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
        let after = "model = \"m\"\r\n[mcp_servers.a]\r\ncommand = \"bloody-tools\"\r\n";
        let edited = edit(
            mixed,
            &Edit {
                remove: Vec::new(),
                put: vec![("a", &put)],
            },
        )
        .unwrap();
        assert_eq!(edited, after);
    }

    #[test]
    fn keeps_a_byte_order_mark() {
        let before = "\u{feff}# top\n[mcp_servers.a]\ncommand = \"a\"\n";
        let after = "\u{feff}# top\n[mcp_servers.a]\ncommand = \"bloody-tools\"\n";
        let put = bloody_tools("command = \"bloody-tools\"\n");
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
        let after = "# about b\n[mcp_servers.b]\ncommand = \"b\"\n";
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
        let after = "# general note about servers\n\n[mcp_servers.b]\ncommand = \"b\"\n";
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
        let put = bloody_tools("command = \"bloody-tools\"\n");
        let add = Edit {
            remove: Vec::new(),
            put: vec![("bloody-tools", &put)],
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
        let bloody_tools = bloody_tools("command = \"bloody-tools\"\n");
        let first = edit(
            before,
            &Edit {
                remove: vec!["a", "b"],
                put: vec![("bloody-tools", &bloody_tools)],
            },
        )
        .unwrap();
        let after_first = entries(&first).unwrap();
        assert_eq!(after_first.len(), 1);
        let bloody_tools_text = &after_first[0].1;
        assert_eq!(after_first[0].0, "bloody-tools");
        let second = edit(
            &first,
            &Edit {
                remove: vec!["bloody-tools"],
                put: vec![("a", a_text), ("b", b_text)],
            },
        )
        .unwrap();
        let restored: toml::Table = toml::from_str(&second).unwrap();
        assert_eq!(restored, original);
        let _ = bloody_tools_text;
    }

    #[test]
    fn there_and_back_with_windows_line_endings() {
        let before = "model = \"m\"\r\n\r\n[mcp_servers.a]\r\ncommand = \"a\"\r\nargs = [\r\n  \"--x\",\r\n]\r\n\r\n[mcp_servers.a.env]\r\nK = \"SENTINEL-a\"\r\n\r\n[z]\r\ny = 1\r\n";
        let listed = entries(before).unwrap();
        let ours = bloody_tools("command = \"bloody-tools\"\n");
        let there = edit(
            before,
            &Edit {
                remove: vec!["a"],
                put: vec![("bloody-tools", &ours)],
            },
        )
        .unwrap();
        let back = edit(
            &there,
            &Edit {
                remove: vec!["bloody-tools"],
                put: vec![("a", &listed[0].1)],
            },
        )
        .unwrap();
        assert!(!back.contains("\r\r"), "{back:?}");
        assert_eq!(back.matches('\n').count(), back.matches("\r\n").count());
        assert_eq!(
            toml::from_str::<toml::Table>(&back).unwrap(),
            toml::from_str::<toml::Table>(before).unwrap()
        );
    }

    #[test]
    fn everything_else_stays_byte_for_byte() {
        let before = concat!(
            "model   =   \"m\"  # model comment\r\n",
            "\r\n",
            "[notes]\n",
            "[[x]]\n",
            "when = 2026-12-29\n",
            "text = \"\"\"\n[mcp_servers.a]\ncommand = \"fake\"\n\"\"\"\n",
            "literal = '''\n[mcp_servers.b]\n'''\n",
            "note = \"keep  spaces  and tabs\t\" # trailing comment\r\n",
            "\r\n",
            "# comment for a\n",
            "[mcp_servers.a]\r\n",
            "command = \"a\"\n",
            "args = [\"--one\", \"--two\"] # a comment\r\n",
            "\r\n",
            "[[x]]\r\n",
            "when = 1970-01-01T00:00:00Z\n",
            "\r\n",
            "[between]\n",
            "value = 1.5\n",
            "\r\n",
            "[mcp_servers.a.env]\n",
            "K = \"SENTINEL-a\"\r\n",
            "\r\n",
            "# comment for b\r\n",
            "[mcp_servers.b]\r\n",
            "command = \"b\"\r\n",
            "env = { K = \"SENTINEL-b\" }\r\n",
            "\r\n",
            "# footer comment\r\n",
        );
        let start = before.find("# comment for b").unwrap();
        let end = before.find("# footer comment").unwrap();
        let expected = format!("{}{}", &before[..start], &before[end..]);
        let edited = edit(
            before,
            &Edit {
                remove: vec!["b"],
                put: Vec::new(),
            },
        )
        .unwrap();
        assert_eq!(edited, expected);

        let before = "[mcp_servers]\na = { command = \"old\" } # keep\n";
        let after = "[mcp_servers]\na = { command = \"new\" } # keep\n";
        let put = bloody_tools("command = \"new\"\n");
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

    #[test]
    fn dotted_key_with_subtable_edits_cleanly() {
        let before = "[mcp_servers]\na.command = \"a\"\n\n[mcp_servers.a.env]\nK = \"SENTINEL-a\"\n\n[mcp_servers.b]\ncommand = \"b\"\n";
        let put = bloody_tools("command = \"bloody-tools\"\n");
        let edited = edit(
            before,
            &Edit {
                remove: vec!["a"],
                put: vec![("bloody-tools", &put)],
            },
        )
        .unwrap();
        let names: Vec<String> = entries(&edited)
            .unwrap()
            .into_iter()
            .map(|(name, _)| name)
            .collect();
        assert_eq!(names, vec!["b", "bloody-tools"]);
        assert!(!edited.contains("SENTINEL-a"));
    }
}
