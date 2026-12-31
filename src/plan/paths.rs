use crate::{Error, Result, workspace::check_name};
use globset::{GlobBuilder, GlobSet, GlobSetBuilder};
use std::collections::BTreeSet;

pub(super) fn normalize(input: &str) -> Result<String> {
    if input.is_empty() || input.starts_with(['/', '\\']) || input.as_bytes().get(1) == Some(&b':')
    {
        return Err(Error::denied("Expected a workspace-relative path"));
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
            _ => check_name(name.as_ref())?,
        }
        parts.push(name);
    }
    Ok(if parts.is_empty() {
        ".".into()
    } else {
        parts.join("/")
    })
}

pub(super) struct Paths {
    allowed: GlobSet,
    trees: GlobSet,
    exact: BTreeSet<String>,
    all: bool,
}
fn glob(s: &str) -> Result<globset::Glob> {
    GlobBuilder::new(s)
        .literal_separator(true)
        .case_insensitive(cfg!(windows))
        .build()
        .map_err(|e| Error::invalid(e.to_string()))
}
fn fold(s: &str) -> String {
    if cfg!(windows) {
        s.to_ascii_lowercase()
    } else {
        s.into()
    }
}
impl Paths {
    pub fn compile(patterns: Option<&[String]>) -> Result<Self> {
        let mut allowed = GlobSetBuilder::new();
        let mut trees = GlobSetBuilder::new();
        let mut exact = BTreeSet::new();
        let mut all = patterns.is_none();
        if patterns == Some(&[]) {
            return Err(Error::invalid("scope.paths cannot be empty"));
        }
        for p in patterns.unwrap_or_default() {
            let p = normalize(p)?;
            all |= p == "**";
            allowed.add(glob(&p)?);
            if let Some(prefix) = p.strip_suffix("/**") {
                trees.add(glob(prefix)?);
                trees.add(glob(&p)?);
            }
            if !p.contains(['*', '?', '[', '{']) {
                exact.insert(fold(&p));
            }
        }
        Ok(Self {
            allowed: allowed.build().map_err(|e| Error::invalid(e.to_string()))?,
            trees: trees.build().map_err(|e| Error::invalid(e.to_string()))?,
            exact,
            all,
        })
    }
    // A single-file grep is legal under an exact grant. Walk must not descend
    // if the same name turns out to refer to a directory at execution time.
    pub fn file_only(&self, path: &str) -> bool {
        !self.all && !self.covers_tree(path)
    }
    fn covers_tree(&self, path: &str) -> bool {
        path != "." && self.trees.is_match(path)
    }
    pub fn directory_only(&self, path: &str) -> bool {
        !self.all && self.covers_tree(path) && !self.allowed.is_match(path)
    }
    pub fn check(&self, tool: &str, path: &str, deep: bool) -> Result<String> {
        let path = normalize(path)?;
        if self.all
            || (matches!(tool, "ls" | "find" | "du" | "grep" | "fuzzy") && self.covers_tree(&path))
        {
            return Ok(path);
        }
        let exact = self.exact.contains(&fold(&path));
        let allowed = match tool {
            "find" | "du" | "fuzzy" => false,
            "ls" if deep => false,
            "grep" => path != "." && exact,
            _ if path == "." => exact,
            _ => self.allowed.is_match(&path),
        };
        if !allowed {
            return Err(Error::denied(format!(
                "Path outside scope.paths for {tool}: {path:.160}. Recursive traversal needs dir/**"
            )));
        }
        Ok(path)
    }
}
