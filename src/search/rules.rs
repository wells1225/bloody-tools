use super::{Entry, Kind};
use crate::{
    Error, Result,
    workspace::{is_link, limited, regular, text},
};
use ignore::gitignore::{Gitignore, GitignoreBuilder};
use std::path::{Path, PathBuf};

const CACHE_UNITS: usize = 96 * 1024;
const GROUP_UNITS: usize = 24 * 1024;

pub(super) enum Rules {
    Cached {
        matcher: Box<Gitignore>,
        cost: usize,
    },
    Batched {
        root: PathBuf,
        lines: String,
    },
}

fn cost(line: &str) -> usize {
    if line.contains(['*', '?', '[', '{', '\\']) {
        4 * line.len().max(32)
    } else {
        line.len().max(12)
    }
}

fn applies(line: &str, branch: &str) -> bool {
    let line = line.strip_prefix('!').unwrap_or(line);
    let line = line.strip_prefix('/').unwrap_or(line);
    let Some((first, rest)) = line.split_once('/') else {
        return true;
    };
    rest.trim_end().is_empty()
        || first == branch
        || first.is_empty()
        || first.contains(['*', '?', '[', '{', '\\'])
}

fn compile(root: &Path, lines: &str, branch: Option<&str>) -> Result<Gitignore> {
    let mut builder = GitignoreBuilder::new(root);
    for line in lines.lines() {
        if branch.is_some_and(|s| !applies(line, s)) {
            continue;
        }
        builder
            .add_line(None, line)
            .map_err(|e| Error::invalid(format!("Invalid ignore rule. {e}")))?;
    }
    builder.build().map_err(|e| Error::invalid(e.to_string()))
}

impl Rules {
    pub(super) fn load(dir: &Path, stack: &mut Vec<Self>) -> Result<()> {
        let mut lines = String::new();
        let mut size = 0;
        for file in [".gitignore", ".ignore"] {
            let path = dir.join(file);
            match path.symlink_metadata() {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                Err(e) => return Err(e.into()),
                Ok(meta) if !meta.is_file() || is_link(&meta) => continue,
                _ => {}
            }
            let data = limited(regular(&path)?, 64 * 1024)?;
            for line in text(crate::without_bom(&data))?.lines() {
                if line.len() > 1024 {
                    return Err(Error::limit("Ignore rule exceeds 1024 bytes"));
                }
                if !line.is_empty() && !line.starts_with('#') {
                    lines.push_str(line);
                    lines.push('\n');
                    size += cost(line);
                }
            }
        }
        if lines.is_empty() {
            return Ok(());
        }
        let active: usize = stack
            .iter()
            .map(|r| match r {
                Self::Cached { cost, .. } => *cost,
                Self::Batched { .. } => 0,
            })
            .sum();
        if size + active <= CACHE_UNITS {
            let matcher = Box::new(compile(dir, &lines, None)?);
            stack.push(Self::Cached {
                matcher,
                cost: size,
            });
        } else {
            stack.push(Self::Batched {
                root: dir.into(),
                lines,
            });
        }
        Ok(())
    }

    pub(super) fn apply(&self, dir: &Path, first: bool, children: &mut [Entry]) -> Result<()> {
        let mut path = dir.to_path_buf();
        let mut apply = |matcher: &Gitignore| {
            for entry in &mut *children {
                path.push(&entry.name);
                let m = matcher.matched(&path, entry.kind == Kind::Directory);
                if !m.is_none() {
                    entry.ignored = m.is_ignore();
                }
                path.pop();
            }
        };
        match self {
            Self::Cached { matcher, .. } => apply(matcher),
            Self::Batched { root, lines } => {
                let branch = if first {
                    None
                } else {
                    dir.strip_prefix(root)
                        .ok()
                        .and_then(|p| p.iter().next())
                        .and_then(|s| s.to_str())
                };
                let mut start = 0;
                let mut end = 0;
                let mut size = 0;
                for line in lines.split_inclusive('\n') {
                    size += cost(line);
                    end += line.len();
                    if size >= GROUP_UNITS || end == lines.len() {
                        apply(&compile(root, &lines[start..end], branch)?);
                        start = end;
                        size = 0;
                    }
                }
            }
        }
        Ok(())
    }
}
