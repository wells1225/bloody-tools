mod rules;

use crate::{
    Args, Error, MAX_LINE, Page, Reply, Result, Workspace,
    workspace::{self, Line, is_link, regular, text},
};
use globset::{GlobBuilder, GlobMatcher};
use memchr::{memchr, memchr_iter, memmem::Finder, memrchr};
use regex::{Regex, RegexBuilder};
use rules::Rules;
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    fs,
    io::{BufRead, BufReader},
    path::Path,
};

const GENERATED: &[&str] = &[
    "target",
    "node_modules",
    "dist",
    "build",
    "__pycache__",
    "coverage",
];
const MAX_ENTRIES: usize = 100_000;
const MAX_NAMES: usize = 8 * 1024 * 1024;

#[derive(PartialEq, Clone, Copy)]
enum Kind {
    Directory,
    File,
    Other,
}

struct Entry {
    name: std::ffi::OsString,
    kind: Kind,
    ignored: bool,
}

fn entry_kind(entry: &fs::DirEntry) -> std::io::Result<Kind> {
    #[cfg(windows)]
    let kind = {
        let meta = entry.metadata()?;
        if is_link(&meta) {
            return Ok(Kind::Other);
        }
        meta.file_type()
    };
    #[cfg(not(windows))]
    let kind = entry.file_type()?;
    Ok(if kind.is_dir() {
        Kind::Directory
    } else if kind.is_file() {
        Kind::File
    } else {
        Kind::Other
    })
}

struct Walk<'a> {
    ws: &'a Workspace,
    depth: usize,
    hidden: bool,
    ignore: bool,
    glob: Option<(GlobMatcher, bool)>,
    rules: Vec<Rules>,
    names: usize,
    entries: usize,
    skipped: usize,
}

impl<'a> Walk<'a> {
    fn new(ws: &'a Workspace, a: &Args, depth: usize) -> Result<Self> {
        let glob = if let Some(pattern) = a.get("glob") {
            if pattern.is_empty() || pattern.len() > 1024 {
                return Err(Error::invalid("Use a glob of 1 to 1024 bytes"));
            }
            let g = GlobBuilder::new(pattern)
                .literal_separator(true)
                .build()
                .map_err(|e| Error::invalid(e.to_string()))?;
            Some((g.compile_matcher(), pattern.contains('/')))
        } else {
            None
        };
        Ok(Self {
            ws,
            depth: a.num("depth", depth),
            hidden: a.flag("hidden"),
            ignore: !a.flag("no_ignore"),
            glob,
            rules: vec![],
            names: 0,
            entries: 0,
            skipped: 0,
        })
    }
    fn matches(&self, path: &Path) -> bool {
        let Some((g, full)) = &self.glob else {
            return true;
        };
        if *full {
            g.is_match(path.strip_prefix(&self.ws.root).unwrap_or(path))
        } else {
            path.file_name().is_some_and(|s| g.is_match(s))
        }
    }
    fn load_rules(&mut self, dir: &Path) -> Result<()> {
        if self.ignore {
            Rules::load(dir, &mut self.rules)?;
        }
        Ok(())
    }
    fn visit(
        &mut self,
        dir: &Path,
        depth: usize,
        process: &mut impl FnMut(&Path, Kind) -> Result<bool>,
    ) -> Result<bool> {
        if depth > 1
            && !dir
                .symlink_metadata()
                .is_ok_and(|meta| meta.is_dir() && !is_link(&meta))
        {
            self.skipped += 1;
            return Ok(true);
        }
        let before = self.rules.len();
        let children_iter = match fs::read_dir(dir) {
            Ok(iter) => iter,
            Err(_) if depth > 1 => {
                self.skipped += 1;
                return Ok(true);
            }
            Err(e) => return Err(e.into()),
        };
        if let Err(e) = self.load_rules(dir) {
            if depth == 1 {
                return Err(e);
            }
            self.skipped += 1;
            return Ok(true);
        }
        let mut children = vec![];
        for entry in children_iter {
            let Ok(entry) = entry else {
                self.skipped += 1;
                continue;
            };
            let name = entry.file_name();
            if self.entries >= MAX_ENTRIES || name.len() > MAX_NAMES - self.names {
                return Err(Error::limit(
                    "Walk exceeds 100000 entries or 8 MiB of names. Narrow path or depth",
                ));
            }
            self.entries += 1;
            self.names += name.len();
            let Some(s) = name.to_str() else {
                self.skipped += 1;
                continue;
            };
            if s.contains(['\r', '\n']) {
                self.skipped += 1;
                continue;
            }
            if (!self.hidden && s.starts_with('.')) || s.eq_ignore_ascii_case(".git") {
                continue;
            }
            let Ok(kind) = entry_kind(&entry) else {
                self.skipped += 1;
                continue;
            };
            let ignored = self.ignore && kind == Kind::Directory && GENERATED.contains(&s);
            children.push(Entry {
                name,
                kind,
                ignored,
            });
        }
        for rules in &self.rules {
            if let Err(e) = rules.apply(dir, depth == 1, &mut children) {
                self.rules.truncate(before);
                if depth == 1 {
                    return Err(e);
                }
                self.skipped += 1;
                return Ok(true);
            }
        }
        children.retain(|entry| !entry.ignored);
        children.sort_unstable_by(|a, b| a.name.cmp(&b.name));
        for Entry { name, kind, .. } in children {
            if kind == Kind::Other {
                self.skipped += 1;
                continue;
            }
            let path = dir.join(&name);
            let is_dir = kind == Kind::Directory;
            if self.matches(&path) {
                match process(&path, kind) {
                    Ok(false) => return Ok(false),
                    Ok(true) => {}
                    Err(e) if matches!(e.code, "io" | "denied" | "not_found" | "conflict") => {
                        self.skipped += 1;
                        continue;
                    }
                    Err(e) => return Err(e),
                }
            }
            if is_dir && depth < self.depth && !self.visit(&path, depth + 1, process)? {
                return Ok(false);
            }
        }
        self.rules.truncate(before);
        Ok(true)
    }
    fn run(
        &mut self,
        input: &str,
        mut process: impl FnMut(&Path, Kind) -> Result<bool>,
    ) -> Result<()> {
        let path = self.ws.path(input, false)?;
        if path.is_dir() {
            if self.ws.permissions.file_only {
                return Err(Error::denied(
                    "Recursive traversal needs dir/** in scope.paths",
                ));
            }
            for dir in path
                .ancestors()
                .skip(1)
                .take_while(|d| d.starts_with(&self.ws.root))
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
            {
                self.load_rules(dir)?;
            }
            self.visit(&path, 1, &mut process)?;
        } else if self.matches(&path) {
            if !path.is_file() {
                return Err(Error::invalid("Expected a directory or regular file"));
            }
            process(&path, Kind::File)?;
        }
        Ok(())
    }
}

fn listing(ws: &Workspace, a: &Args, directories: bool) -> Result<Reply> {
    let mut walk = Walk::new(ws, a, if directories { 1 } else { 64 })?;
    let mut page = Page::new(a);
    let mut total = 0usize;
    let count = check_count(a)?;
    walk.run(a.path(), |path, kind| {
        let dir = kind == Kind::Directory;
        if dir && !directories {
            return Ok(true);
        }
        if count {
            total += 1;
            return Ok(true);
        }
        let mut name = ws.relative(path)?;
        if dir {
            name.push('/')
        }
        page.add(name.into())
    })?;
    let mut r = if count {
        Reply::new(total)
    } else {
        page.finish()
    };
    r.skipped = walk.skipped;
    Ok(r)
}
pub(crate) fn ls(ws: &Workspace, a: &Args) -> Result<Reply> {
    listing(ws, a, true)
}

pub(crate) fn du(ws: &Workspace, a: &Args) -> Result<Reply> {
    use std::{cmp::Reverse, collections::BinaryHeap};
    let mut walk = Walk::new(ws, a, 64)?;
    let (mut files, mut bytes) = (0usize, 0u64);
    let limit = a.num("limit", 10);
    let mut largest = BinaryHeap::with_capacity(limit + 1);
    walk.run(a.path(), |path, kind| {
        if kind == Kind::File {
            let meta = path.symlink_metadata()?;
            if !meta.is_file() || is_link(&meta) {
                return Err(Error::denied("Expected a regular file"));
            }
            files += 1;
            bytes = bytes
                .checked_add(meta.len())
                .ok_or_else(|| Error::limit("Byte count overflow"))?;
            largest.push(Reverse((meta.len(), Reverse(ws.relative(path)?))));
            if largest.len() > limit {
                largest.pop();
            }
        }
        Ok(true)
    })?;
    let mut selected = Page::new(a);
    for Reverse((bytes, Reverse(path))) in largest.into_sorted_vec() {
        if !selected.add(json!({"path":path,"bytes":bytes}))? {
            break;
        }
    }
    let mut r = selected.finish();
    r.next = None;
    r.data = json!({"files":files,"bytes":bytes,"largest":r.data});
    r.skipped = walk.skipped;
    Ok(r)
}
pub(crate) fn find(ws: &Workspace, a: &Args) -> Result<Reply> {
    listing(ws, a, false)
}

pub(crate) fn fuzzy_input(ws: &Workspace, a: &Args) -> Result<(String, usize)> {
    let mut walk = Walk::new(ws, a, 64)?;
    let mut names = String::new();
    walk.run(a.path(), |path, kind| {
        if kind == Kind::File {
            let name = ws.relative(path)?;
            if names.len() + name.len() + 1 > crate::MAX_FRAME {
                return Err(Error::limit(
                    "Fuzzy paths exceed 1 MiB. Narrow path, glob or depth",
                ));
            }
            names.push_str(&name);
            names.push('\0');
        }
        Ok(true)
    })?;
    Ok((names, walk.skipped))
}

fn check_count(a: &Args) -> Result<bool> {
    if a.flag("count") && (a.has("limit") || a.has("skip") || a.has("context")) {
        return Err(Error::invalid(
            "count covers all results. Omit limit, skip and context",
        ));
    }
    Ok(a.flag("count"))
}

enum Pattern<'a> {
    Literal(Box<Finder<'a>>),
    Regex(Regex),
}
impl<'a> Pattern<'a> {
    fn parse(a: &'a Args) -> Result<Self> {
        let s = a.text("pattern");
        if s.is_empty() || s.len() > 8192 || s.contains(['\n', '\r', '\0']) {
            return Err(Error::invalid(
                "Use a single-line pattern of 1 to 8192 bytes",
            ));
        }
        if a.flag("regex") || a.flag("ignore_case") {
            let expr = if a.flag("regex") {
                s.to_owned()
            } else {
                regex::escape(s)
            };
            let r = RegexBuilder::new(&expr)
                .size_limit(2 * 1024 * 1024)
                .dfa_size_limit(512 * 1024)
                .case_insensitive(a.flag("ignore_case"))
                .build()
                .map_err(|e| Error::invalid(format!("Invalid regex. {e:.300}")))?;
            Ok(Self::Regex(r))
        } else {
            Ok(Self::Literal(Box::new(Finder::new(s))))
        }
    }
    fn first(&self, line: &str) -> Option<usize> {
        match self {
            Self::Literal(f) => f.find(line.as_bytes()),
            Self::Regex(r) => r.find(line).map(|m| m.start()),
        }
    }
}

struct Hits<'a> {
    pattern: Pattern<'a>,
    context: usize,
    count: bool,
    total: usize,
    skipped: usize,
    page: Page,
}

fn snippet(s: &str, pos: usize, max: usize) -> &str {
    let left = s.floor_char_boundary(pos.saturating_sub(max / 3));
    let right = s.floor_char_boundary((left + max).min(s.len()));
    &s[left..right]
}

fn skip_complete_nonmatches(
    reader: &mut impl BufRead,
    finder: &Finder<'_>,
) -> Result<(usize, usize)> {
    let buf = reader.fill_buf()?;
    let prefix = &buf[..finder.find(buf).unwrap_or(buf.len())];
    let Some(end) = memrchr(b'\n', prefix) else {
        return Ok((0, 0));
    };
    let block = &prefix[..=end];
    let n = memchr_iter(b'\n', block).count();
    let malformed =
        |bytes: &[u8]| memchr(0, bytes).is_some() || std::str::from_utf8(bytes).is_err();
    let skipped = if malformed(block) {
        block
            .split(|b| *b == b'\n')
            .filter(|row| malformed(row))
            .count()
    } else {
        0
    };
    reader.consume(end + 1);
    Ok((n, skipped))
}

impl Hits<'_> {
    fn file(&mut self, reader: &mut impl BufRead, name: &str) -> Result<bool> {
        if memchr(0, reader.fill_buf()?).is_some() {
            self.skipped += 1;
            return Ok(true);
        }
        let mut before: VecDeque<(String, bool)> = VecDeque::new();
        let mut pending: VecDeque<Value> = VecDeque::new();
        let mut line = vec![];
        let mut num = 0usize;
        loop {
            if self.context == 0
                && let Pattern::Literal(finder) = &self.pattern
            {
                let (lines, skipped) = skip_complete_nonmatches(reader, finder)?;
                num += lines;
                self.skipped += skipped;
            }
            let row = match workspace::line(reader, &mut line, MAX_LINE)? {
                Line::Eof => break,
                Line::TooLong => None,
                Line::Complete => text(&line).ok(),
            };
            num += 1;
            let Some(row) = row else {
                self.skipped += 1;
                for hit in pending.drain(..) {
                    if !self.page.add(hit)? {
                        return Ok(false);
                    }
                }
                before.clear();
                continue;
            };
            let s = row.strip_suffix('\n').unwrap_or(row);
            let s = s.strip_suffix('\r').unwrap_or(s);
            let found = self.pattern.first(s);
            if self.context == 0 && found.is_none() {
                continue;
            }
            let context = (self.context > 0).then(|| snippet(s, 0, 256));
            if let Some(excerpt) = context {
                for hit in pending.iter_mut() {
                    hit["after"].as_array_mut().unwrap().push(excerpt.into());
                    if excerpt.len() != s.len() {
                        hit["context_clipped"] = true.into();
                    }
                }
                if pending
                    .front()
                    .is_some_and(|v| v["after"].as_array().unwrap().len() == self.context)
                    && !self.page.add(pending.pop_front().unwrap())?
                {
                    return Ok(false);
                }
            }
            if let Some(pos) = found {
                self.total += 1;
                if self.count {
                    continue;
                }
                let fragment = snippet(s, pos, 2048);
                let mut hit = json!({"path":name,"line":num,"column":pos+1,"text":fragment});
                if fragment.len() != s.len() {
                    hit["clipped"] = true.into()
                }
                if self.context > 0 {
                    hit["before"] = before
                        .iter()
                        .map(|(line, _)| Value::from(line.as_str()))
                        .collect();
                    if before.iter().any(|(_, clipped)| *clipped) {
                        hit["context_clipped"] = true.into();
                    }
                    hit["after"] = json!([]);
                    pending.push_back(hit);
                } else if !self.page.add(hit)? {
                    return Ok(false);
                }
            }
            if let Some(excerpt) = context {
                if before.len() == self.context {
                    before.pop_front();
                }
                before.push_back((excerpt.to_owned(), excerpt.len() != s.len()));
            }
        }
        for hit in pending {
            if !self.page.add(hit)? {
                return Ok(false);
            }
        }
        Ok(true)
    }
}

pub(crate) fn validate_search(ws: &Workspace, a: &Args) -> Result<()> {
    Walk::new(ws, a, 64)?;
    check_count(a)?;
    if a.get("pattern").is_some() {
        Pattern::parse(a)?;
    }
    Ok(())
}

pub(crate) fn grep(ws: &Workspace, a: &Args) -> Result<Reply> {
    let mut hits = Hits {
        pattern: Pattern::parse(a)?,
        context: a.num("context", 0),
        count: check_count(a)?,
        total: 0,
        skipped: 0,
        page: Page::new(a),
    };
    let mut walk = Walk::new(ws, a, 64)?;
    if a.path() == "-" && ws.permissions.direct {
        hits.file(&mut ws.open("-")?, "-")?;
    } else {
        let max_size = a.num("max_file_bytes", usize::MAX);
        walk.run(a.path(), |path, kind| {
            if kind == Kind::Directory {
                return Ok(true);
            }
            if max_size != usize::MAX && path.symlink_metadata()?.len() > max_size as u64 {
                hits.skipped += 1;
                return Ok(true);
            }
            let file = regular(path)?;
            hits.file(
                &mut BufReader::with_capacity(64 * 1024, file),
                &ws.relative(path)?,
            )
        })?;
    }
    let mut result = if hits.count {
        Reply::new(hits.total)
    } else {
        hits.page.finish()
    };
    result.skipped = hits.skipped + walk.skipped;
    Ok(result)
}
