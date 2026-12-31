use crate::{Error, Result, Tool, catalog::Access};
use std::fs::{self, File, Metadata, OpenOptions};
use std::io::{self, BufRead, BufReader, Read};
use std::path::{Component, Path, PathBuf};

#[derive(Default, Clone, Copy)]
pub(crate) struct Permissions {
    pub experimental_plans: bool,
    pub file_only: bool,
    pub direct: bool,
    pub write: bool,
    pub git: bool,
    pub system: bool,
    pub trust_workspace_programs: bool,
}

pub(crate) struct Workspace {
    pub root: PathBuf,
    pub permissions: Permissions,
    pub discovery: std::cell::OnceCell<crate::discovery::Index>,
    pub backends: crate::backends::Backends,
    pub browser: Option<PathBuf>,
    pub firecrawl: Option<PathBuf>,
    pub plan_blood_check: Option<PathBuf>,
    pub blood: crate::blood::Programs,
}

pub(crate) fn is_link(meta: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    }
    #[cfg(not(windows))]
    {
        meta.is_symlink()
    }
}

pub(crate) fn check_name(name: &std::ffi::OsStr) -> Result<()> {
    let s = name
        .to_str()
        .ok_or_else(|| Error::invalid("Paths must be UTF-8"))?;
    if s.eq_ignore_ascii_case(".git") || s.contains(['\r', '\n', '\0']) {
        return Err(Error::denied("Unsupported workspace path"));
    }
    #[cfg(windows)]
    {
        let part = s
            .split('.')
            .next()
            .unwrap_or("")
            .trim_end()
            .to_ascii_uppercase();
        let device = matches!(
            part.as_str(),
            "AUX" | "NUL" | "PRN" | "CON" | "CONIN$" | "CONOUT$"
        ) || (part.starts_with("COM") || part.starts_with("LPT"))
            && part[3..].chars().count() == 1
            && part.ends_with([
                '0', '1', '2', '3', '4', '5', '6', '7', '8', '9', '¹', '²', '³',
            ]);
        if s.contains(':') || s.ends_with([' ', '.']) || device {
            return Err(Error::denied("Unsupported Windows path"));
        }
    }
    Ok(())
}

#[cfg(windows)]
fn resolved_component(root: &Path, requested: &Path, resolved: PathBuf) -> Result<PathBuf> {
    if !resolved.starts_with(root) {
        return Err(Error::denied("Outside workspace"));
    }
    check_name(
        resolved
            .file_name()
            .ok_or_else(|| Error::denied("Invalid path component"))?,
    )?;
    // GetFinalPathNameByHandleW can follow a rename. A different spelling is
    // valid only while it names the same file, as with case or 8.3 aliases.
    if requested != resolved && !same_file::is_same_file(requested, &resolved)? {
        return Err(Error::new("conflict", "Path changed during resolution"));
    }
    Ok(resolved)
}

impl Workspace {
    pub fn new(
        root: &Path,
        permissions: Permissions,
        backends: crate::backends::Backends,
        browser: &crate::blood::Browser,
        blood: Option<&Path>,
        firecrawl: Option<&Path>,
    ) -> Result<Self> {
        let root = root.canonicalize()?;
        if !root.is_dir() {
            return Err(Error::invalid("The workspace root must be a directory"));
        }
        let programs_outside =
            permissions.write || (!permissions.direct && !permissions.trust_workspace_programs);
        Ok(Self {
            plan_blood_check: None,
            browser: browser.resolve(&root, programs_outside)?,
            firecrawl: firecrawl
                .map(|path| crate::external::resolve(path, &root, programs_outside))
                .transpose()?,
            blood: crate::blood::programs(blood, &root, programs_outside)?,
            root,
            permissions,
            discovery: Default::default(),
            backends,
        })
    }
    pub fn read_only_worker(&self) -> Self {
        Self {
            root: self.root.clone(),
            permissions: Permissions::default(),
            discovery: Default::default(),
            backends: Default::default(),
            browser: None,
            firecrawl: None,
            plan_blood_check: None,
            blood: Default::default(),
        }
    }
    pub fn check(&self, tool: &Tool) -> Result<()> {
        let p = &self.permissions;
        match tool.access {
            Access::Read => Ok(()),
            Access::Change if p.direct || p.write => Ok(()),
            Access::Git if p.direct || p.git => Ok(()),
            Access::System if p.direct || p.system => Ok(()),
            Access::Browser if self.browser.is_some() => Ok(()),
            Access::Firecrawl if self.firecrawl.is_some() => Ok(()),
            Access::Blood if self.blood.contains_key(tool.name) => Ok(()),
            Access::Blood => Err(Error::denied(format!(
                "{} needs its Blood program. Install the bundle outside the workspace or use --blood DIR at process startup.",
                tool.name
            ))),
            Access::Browser => Err(Error::denied(
                "browse requires --allow-browser or --browser FILE at process startup. Trusted pages only.",
            )),
            other => Err(Error::denied(format!(
                "{} requires {} at process startup",
                tool.name,
                other.flag()
            ))),
        }
    }
    pub fn path(&self, input: &str, allow_new: bool) -> Result<PathBuf> {
        if input.is_empty() {
            return Err(Error::invalid("A path cannot be empty"));
        }
        let mut path = self.root.clone();
        let mut components = Path::new(input).components().peekable();
        while let Some(part) = components.next() {
            match part {
                Component::CurDir => continue,
                Component::Normal(name) => {
                    check_name(name)?;
                    path.push(name);
                }
                _ => return Err(Error::denied("Use a workspace-relative path without '..'")),
            }
            match fs::symlink_metadata(&path) {
                Ok(meta) if is_link(&meta) => {
                    return Err(Error::denied("Links and reparse points are excluded"));
                }
                Ok(_) => {
                    #[cfg(windows)]
                    {
                        path = resolved_component(&self.root, &path, path.canonicalize()?)?;
                    }
                }
                Err(e)
                    if allow_new
                        && components.peek().is_none()
                        && e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => return Err(e.into()),
            }
        }
        Ok(path)
    }
    pub fn relative(&self, path: &Path) -> Result<String> {
        let rel = path
            .strip_prefix(&self.root)
            .map_err(|_| Error::denied("Outside workspace"))?;
        if rel.as_os_str().is_empty() {
            return Ok(".".into());
        }
        let text = rel
            .to_str()
            .ok_or_else(|| Error::invalid("Paths must be UTF-8"))?;
        Ok(text.replace(std::path::MAIN_SEPARATOR, "/"))
    }
    pub fn open(&self, input: &str) -> Result<BufReader<Box<dyn Read>>> {
        let r: Box<dyn Read> = if input == "-" && self.permissions.direct {
            Box::new(io::stdin())
        } else {
            Box::new(regular(&self.path(input, false)?)?)
        };
        Ok(BufReader::with_capacity(64 * 1024, r))
    }
}

pub(crate) fn regular(path: &Path) -> Result<File> {
    #[cfg(not(windows))]
    if !fs::symlink_metadata(path)?.is_file() {
        return Err(Error::denied("Expected a regular file"));
    }
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let file = options.open(path)?;
    let meta = file.metadata()?;
    if !meta.is_file() || is_link(&meta) {
        return Err(Error::denied("Expected a regular file"));
    }
    Ok(file)
}

pub(crate) fn limited(reader: impl Read, max: usize) -> Result<Vec<u8>> {
    let mut data = Vec::new();
    reader.take(max as u64 + 1).read_to_end(&mut data)?;
    if data.len() > max {
        return Err(Error::limit(format!("Input exceeds {max} bytes")));
    }
    Ok(data)
}

pub(crate) fn text(bytes: &[u8]) -> Result<&str> {
    if bytes.contains(&0) {
        return Err(Error::new("binary", "NUL byte in text input"));
    }
    std::str::from_utf8(bytes).map_err(|_| Error::new("encoding", "Expected UTF-8 text"))
}

#[derive(Debug, PartialEq)]
pub(crate) enum Line {
    Eof,
    Complete,
    TooLong,
}

pub(crate) fn line(reader: &mut impl BufRead, out: &mut Vec<u8>, max: usize) -> io::Result<Line> {
    out.clear();
    let count = reader.take(max as u64 + 1).read_until(b'\n', out)?;
    if count == 0 {
        return Ok(Line::Eof);
    }
    if count > max {
        if out.last() != Some(&b'\n') {
            reader.skip_until(b'\n')?;
        }
        return Ok(Line::TooLong);
    }
    Ok(Line::Complete)
}

#[cfg(windows)]
#[test]
fn renamed_file_cannot_redirect_an_update_to_the_backup() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let requested = root.join("notes");
    let backup = root.join(".bloody-tools-before-previous");
    fs::write(&requested, "same text").unwrap();
    fs::rename(&requested, &backup).unwrap();
    fs::write(&requested, "same text").unwrap();
    let result = resolved_component(&root, &requested, backup.canonicalize().unwrap());
    assert_eq!(result.unwrap_err().code, "conflict");
    assert_eq!(fs::read(requested).unwrap(), b"same text");
    assert_eq!(fs::read(backup).unwrap(), b"same text");
}
