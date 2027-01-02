use crate::{Error, Result, workspace::check_name};
use globset::{GlobBuilder, GlobSet, GlobSetBuilder};
use std::{collections::BTreeSet, time::Instant};

const MAX_PATH_BYTES: usize = 4_096;

pub(super) fn normalize(input: &str) -> Result<String> {
    if input.len() > MAX_PATH_BYTES {
        return Err(Error::limit("Plan path exceeds 4096 bytes"));
    }
    if input.is_empty() || input.starts_with(['/', '\\']) || input.as_bytes().get(1) == Some(&b':')
    {
        return Err(Error::denied(
            "Use a nonempty workspace-relative path without a leading slash or drive prefix",
        ));
    }
    #[cfg(not(windows))]
    if input.contains('\\') {
        return Err(Error::denied("Use / separators in plans"));
    }
    let mut parts = Vec::new();
    for name in input.split(['/', '\\']) {
        match name {
            "." | "" => continue,
            ".." => return Err(Error::denied("Plan paths cannot contain ..")),
            _ => check_name(name.as_ref()).map_err(|_| Error::denied(format!(
                "Invalid path component {:?}. Exclude .git, NUL, CR and LF. On Windows also exclude device names, colons and trailing dots or spaces", super::excerpt(name, 80)
            )))?,
        }
        parts.push(name);
    }
    Ok(if parts.is_empty() {
        ".".into()
    } else {
        parts.join("/")
    })
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum PathMode {
    Any,
    DirectoryOnly,
    FileOnly,
}

pub(super) struct Paths {
    children: GlobSet,
    root_children: bool,
    allowed: GlobSet,
    trees: GlobSet,
    exact: BTreeSet<String>,
    all: bool,
}
fn glob(s: &str) -> Result<globset::Glob> {
    GlobBuilder::new(&fold(s))
        .literal_separator(true)
        .case_insensitive(cfg!(windows))
        .build()
        .map_err(|e| Error::invalid(e.to_string()))
}
fn fold(s: &str) -> String {
    if cfg!(windows) {
        s.to_lowercase()
    } else {
        s.into()
    }
}
const MAX_PATH_PATTERNS: usize = 64;
const MAX_PATH_PATTERN_BYTES: usize = 1024;

impl Paths {
    pub(super) fn is_scoped(&self) -> bool {
        !self.all
    }

    pub fn compile(patterns: Option<&[String]>, deadline: Instant) -> Result<Self> {
        let mut allowed = GlobSetBuilder::new();
        let mut trees = GlobSetBuilder::new();
        let mut children = GlobSetBuilder::new();
        let mut exact = BTreeSet::new();
        let mut all = patterns.is_none();
        let mut root_children = false;
        if patterns == Some(&[]) {
            return Err(Error::invalid("scope.paths cannot be empty"));
        }
        if let Some(list) = patterns
            && list.len() > MAX_PATH_PATTERNS
        {
            return Err(Error::limit(format!(
                "scope.paths accepts at most {MAX_PATH_PATTERNS} patterns"
            )));
        }
        for p in patterns.unwrap_or_default() {
            super::expr::check_time(deadline)?;
            if p.len() > MAX_PATH_PATTERN_BYTES {
                return Err(Error::limit(format!(
                    "scope.paths pattern exceeds {MAX_PATH_PATTERN_BYTES} bytes"
                )));
            }
            let p = normalize(p)?;
            all |= p == "**";
            allowed.add(glob(&p)?);
            if p == "*" {
                root_children = true;
                children.add(glob(".")?);
            } else if let Some(prefix) = p.strip_suffix("/*").filter(|s| !s.is_empty()) {
                children.add(glob(prefix)?);
            }
            if let Some(prefix) = p.strip_suffix("/**") {
                trees.add(glob(prefix)?);
                trees.add(glob(&p)?);
            }
            if !p.contains(['*', '?', '[', '{']) {
                exact.insert(fold(&p));
            }
        }
        Ok(Self {
            root_children,
            children: children
                .build()
                .map_err(|e| Error::invalid(e.to_string()))?,
            allowed: allowed.build().map_err(|e| Error::invalid(e.to_string()))?,
            trees: trees.build().map_err(|e| Error::invalid(e.to_string()))?,
            exact,
            all,
        })
    }
    pub fn check(&self, tool: &str, path: &str, deep: bool) -> Result<(String, PathMode)> {
        use PathMode::*;
        let path = normalize(path)?;
        if self.all {
            return Ok((path, Any));
        }
        let key = fold(&path);
        let root = path == ".";
        let exact = self.exact.contains(&key);
        let matched = !root && self.allowed.is_match(&key);
        let tree = !root && self.trees.is_match(&key);
        let children = self.children.is_match(&key) && (!root || self.root_children);
        let mode = match tool {
            "ls" | "find" | "du" | "grep" | "fuzzy" | "git" if tree => {
                if matched {
                    Any
                } else {
                    DirectoryOnly
                }
            }
            "ls" if !deep && children => {
                if matched {
                    Any
                } else {
                    DirectoryOnly
                }
            }
            "ls" if !deep && !root && (exact || matched) => FileOnly,
            "git" if !root && (exact || matched) => FileOnly,
            "grep" if !root && exact => FileOnly,
            "ls" | "find" | "du" | "grep" | "fuzzy" | "git" => {
                let grant = match (tool == "ls" && !deep, root) {
                    (true, true) => "* or **",
                    (true, false) => "dir/* or dir/**",
                    (false, true) => "**",
                    (false, false) => "dir/**",
                };
                return Err(Error::denied(format!(
                    "{tool} path {:?} needs {grant} in scope.paths for directory access",
                    super::excerpt(&path, 160)
                )));
            }
            _ if exact || matched => Any,
            _ => {
                return Err(Error::denied(format!(
                    "{tool} path {:?} is outside scope.paths. Use an explicitly granted path",
                    super::excerpt(&path, 160)
                )));
            }
        };
        Ok((path, mode))
    }
}

#[test]
fn expired_deadline_stops_pattern_compilation() {
    let err = Paths::compile(Some(&["src/**".into()]), Instant::now())
        .err()
        .unwrap();
    assert_eq!(err.code, "timeout");
}
