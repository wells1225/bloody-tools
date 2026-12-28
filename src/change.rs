use crate::{
    Args, Error, Reply, Result, Workspace,
    workspace::{limited, regular, text},
};
use memchr::memchr_iter;
use same_file::Handle;
use serde_json::json;
use sha2::{Digest, Sha256};
use similar::TextDiff;
use std::{
    io::{self, Write},
    path::Path,
    time::Duration,
};

const MAX_FILE: usize = 2 * 1024 * 1024;
const MAX_DIFF_LINES: usize = 50_000;

fn sha(data: &str) -> String {
    format!("{:x}", Sha256::digest(data.as_bytes()))
}

fn load(path: &Path) -> Result<String> {
    let data = limited(regular(path)?, MAX_FILE)?;
    text(&data)?;
    Ok(String::from_utf8(data).expect("checked UTF-8"))
}

struct Excerpt {
    buf: Vec<u8>,
    left: usize,
}
impl io::Write for Excerpt {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        let count = self.left.min(data.len());
        self.buf.extend_from_slice(&data[..count]);
        self.left -= count;
        if count != data.len() {
            return Err(io::ErrorKind::WriteZero.into());
        }
        Ok(count)
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn compare(left: &str, right: &str, old: &str, new: &str, bytes: usize) -> Result<Reply> {
    if [old, new].iter().any(|v| {
        memchr_iter(b'\n', v.as_bytes())
            .nth(MAX_DIFF_LINES)
            .is_some()
    }) {
        return Err(Error::limit(
            "Diff inputs may contain at most 50000 newlines each",
        ));
    }
    let mut out = Excerpt {
        buf: vec![],
        left: bytes,
    };
    let diff = TextDiff::configure()
        .timeout(Duration::from_millis(200))
        .diff_lines(old, new);
    let result = diff.unified_diff().header(left, right).to_writer(&mut out);
    let clipped = match result {
        Ok(()) => false,
        Err(e) if e.kind() == io::ErrorKind::WriteZero => true,
        Err(e) => return Err(e.into()),
    };
    if let Err(e) = std::str::from_utf8(&out.buf) {
        out.buf.truncate(e.valid_up_to());
    }
    let mut reply = Reply::new(json!({"changed":old!=new,"diff":text(&out.buf)?}));
    reply.truncated = clipped;
    Ok(reply)
}

pub(crate) fn diff(ws: &Workspace, a: &Args) -> Result<Reply> {
    let left = a.text("left");
    let right = a.text("right");
    compare(
        left,
        right,
        &load(&ws.path(left, false)?)?,
        &load(&ws.path(right, false)?)?,
        a.bytes(),
    )
}

fn conflict() -> Error {
    Error::new(
        "conflict",
        "File changed or is busy. Preview again and use the current digest.",
    )
}

#[cfg(windows)]
mod windows;

#[cfg(windows)]
use windows::prepare;

#[cfg(target_os = "linux")]
fn has_attributes(file: &std::fs::File) -> Result<bool> {
    use std::os::fd::AsRawFd;
    // With zero space flistxattr returns only the required size and ignores the pointer.
    let n = unsafe { libc::flistxattr(file.as_raw_fd(), std::ptr::null_mut(), 0) };
    if n >= 0 {
        return Ok(n > 0);
    }
    let e = io::Error::last_os_error();
    if e.raw_os_error() == Some(libc::ENOTSUP) {
        Ok(false)
    } else {
        Err(e.into())
    }
}

#[cfg(unix)]
fn prepare(
    _: &Path,
    current: &std::fs::File,
    temp: tempfile::NamedTempFile,
) -> Result<impl FnOnce(&Path, Handle) -> Result<()> + use<>> {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let source = current.metadata()?;
    if source.nlink() == 0 {
        return Err(conflict());
    }
    let target = temp.as_file().metadata()?;
    if source.uid() != target.uid()
        || source.gid() != target.gid()
        || source.nlink() > 1
        || source.mode() & 0o7000 != 0
    {
        return Err(Error::denied(
            "Cannot preserve file owner, group, special bits or hard links",
        ));
    }
    #[cfg(target_os = "linux")]
    if has_attributes(current)? || has_attributes(temp.as_file())? {
        return Err(Error::denied(
            "Use a metadata-aware editor for files with extended attributes or ACLs",
        ));
    }
    temp.as_file()
        .set_permissions(std::fs::Permissions::from_mode(source.mode() & 0o777))?;
    temp.as_file().sync_all()?;
    Ok(move |path: &Path, _locked_original: Handle| {
        temp.persist(path)
            .map(|_| ())
            .map_err(|e| Error::from(e.error))
    })
}

fn persist(path: &Path, original: Option<&str>, new: &str) -> Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| Error::invalid("File must have a parent directory"))?;
    let mut builder = tempfile::Builder::new();
    builder.prefix(".brisk-");
    #[cfg(unix)]
    if original.is_none() {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(std::fs::Permissions::from_mode(0o666));
    }
    #[cfg(windows)]
    let mut temp = if original.is_some() {
        builder.make_in(parent, windows::private_file)?
    } else {
        builder.tempfile_in(parent)?
    };
    #[cfg(unix)]
    let mut temp = builder.tempfile_in(parent)?;
    temp.write_all(new.as_bytes())?;
    if let Some(old) = original {
        let mut current = regular(path).map_err(|_| conflict())?;
        current.try_lock().map_err(|_| conflict())?;
        if current.metadata()?.permissions().readonly() {
            return Err(Error::denied("Refusing to replace a read-only file"));
        }
        let replace = prepare(path, &current, temp)?;
        if limited(&mut current, MAX_FILE)? != old.as_bytes() {
            return Err(conflict());
        }
        let handle = Handle::from_file(current)?;
        let latest = Handle::from_path(path).map_err(|e| match e.kind() {
            io::ErrorKind::NotFound => conflict(),
            _ => Error::from(e),
        })?;
        if latest != handle {
            return Err(conflict());
        }
        replace(path, handle)?;
    } else {
        temp.as_file().sync_all()?;
        temp.persist_noclobber(path)
            .map_err(|e| Error::from(e.error))?;
    }
    Ok(())
}

struct Original {
    text: String,
    digest: String,
}

fn checked_original(path: &Path, a: &Args) -> Result<Option<Original>> {
    let text = match load(path) {
        Ok(text) => text,
        Err(e) if e.code == "not_found" && a.has("expect") => return Err(conflict()),
        Err(e) if e.code == "not_found" => return Ok(None),
        Err(e) => return Err(e),
    };
    if a.flag("apply") && !a.has("expect") {
        return Err(Error::new(
            "precondition",
            "Preview first, then pass the returned before digest as expect",
        ));
    }
    let digest = sha(&text);
    if a.get("expect").is_some_and(|expected| expected != digest) {
        return Err(conflict());
    }
    Ok(Some(Original { text, digest }))
}

fn finish(a: &Args, path: &Path, current: Option<Original>, new: &str, n: usize) -> Result<Reply> {
    if new.len() > MAX_FILE {
        return Err(Error::limit("New file would exceed 2 MiB"));
    }
    text(new.as_bytes())?;
    let original = current.as_ref().map(|o| o.text.as_str());
    let name = a.path();
    let mut r = compare(
        if original.is_some() {
            name
        } else {
            "/dev/null"
        },
        name,
        original.unwrap_or_default(),
        new,
        a.bytes(),
    )?;
    let changed = original != Some(new);
    let apply = a.flag("apply") && changed;
    if apply {
        persist(path, original, new)?
    }
    r.data["path"] = name.into();
    r.data["changed"] = changed.into();
    r.data["applied"] = apply.into();
    r.data["before"] = current.map(|o| o.digest).into();
    r.data["after"] = sha(new).into();
    r.data["bytes"] = new.len().into();
    r.data["replacements"] = n.into();
    Ok(r)
}

pub(crate) fn write(ws: &Workspace, a: &Args) -> Result<Reply> {
    let path = ws.path(a.path(), true)?;
    let current = checked_original(&path, a)?;
    finish(a, &path, current, a.text("content"), 0)
}

pub(crate) fn edit(ws: &Workspace, a: &Args) -> Result<Reply> {
    let path = ws.path(a.path(), true)?;
    let old = a.text("old");
    let new = a.text("new");
    if old.is_empty() {
        return Err(Error::invalid("old cannot be empty"));
    }
    let current =
        checked_original(&path, a)?.ok_or_else(|| Error::new("not_found", "No file to edit"))?;
    let original = &current.text;
    let first = original
        .find(old)
        .ok_or_else(|| Error::new("not_found", "old does not occur in this file"))?;
    if !a.flag("all") && Some(first) != original.rfind(old) {
        return Err(Error::new(
            "ambiguous",
            "Give a unique passage or set all to replace every match",
        ));
    }
    let n = original.matches(old).count();
    if new.len() > old.len() && (new.len() - old.len()) > (MAX_FILE - original.len()) / n {
        return Err(Error::limit("Replacement would exceed 2 MiB"));
    }
    let updated = original.replace(old, new);
    finish(a, &path, Some(current), &updated, n)
}

#[test]
fn stale_open_handle_after_atomic_replacement_is_a_conflict() {
    use std::fs;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("data");
    fs::write(&path, "before").unwrap();
    let original = fs::File::open(&path).unwrap();
    persist(&path, Some("before"), "winner").unwrap();
    original.try_lock().unwrap();
    let stage = tempfile::NamedTempFile::new_in(dir.path()).unwrap();
    let error = prepare(&path, &original, stage).err().unwrap();
    assert_eq!(error.code, "conflict");
    assert!(!error.outcome_unknown);
    assert_eq!(fs::read(path).unwrap(), b"winner");
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
}
