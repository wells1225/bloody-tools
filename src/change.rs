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

pub(crate) const MAX_FILE: usize = 2 * 1024 * 1024;
const MAX_DIFF_LINES: usize = 50_000;

pub(crate) fn sha(data: &str) -> String {
    format!("{:x}", Sha256::digest(data.as_bytes()))
}

pub(crate) fn load(path: &Path) -> Result<String> {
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

pub(crate) fn compare(
    left: &str,
    right: &str,
    old: &str,
    new: &str,
    bytes: usize,
) -> Result<Reply> {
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
#[cfg(windows)]
pub(crate) use windows::{private_dir, private_file};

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
fn check_preserved(current: &std::fs::File, temp: &tempfile::NamedTempFile) -> Result<u32> {
    use std::os::unix::fs::MetadataExt;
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
    Ok(source.mode() & 0o777)
}

#[cfg(unix)]
fn prepare(
    _: &Path,
    current: &std::fs::File,
    temp: tempfile::NamedTempFile,
) -> Result<impl FnOnce(&Path, Handle) -> Result<()> + use<>> {
    use std::os::unix::fs::PermissionsExt;
    let mode = check_preserved(current, &temp)?;
    temp.as_file()
        .set_permissions(std::fs::Permissions::from_mode(mode))?;
    temp.as_file().sync_all()?;
    Ok(move |path: &Path, _locked_original: Handle| {
        temp.persist(path)
            .map(|_| ())
            .map_err(|e| Error::from(e.error))
    })
}

pub(crate) fn replace(path: &Path, original: &str, new: &str, limit: usize) -> Result<()> {
    if new.len() > limit {
        return Err(Error::limit(format!("New file would exceed {limit} bytes")));
    }
    let parent = path
        .parent()
        .ok_or_else(|| Error::invalid("File must have a parent directory"))?;
    let mut builder = tempfile::Builder::new();
    builder.prefix(".bloody-tools-");
    #[cfg(windows)]
    let mut temp = builder.make_in(parent, windows::private_file)?;
    #[cfg(unix)]
    let mut temp = builder.tempfile_in(parent)?;
    temp.write_all(new.as_bytes())?;
    let mut current = regular(path).map_err(|_| conflict())?;
    current.try_lock().map_err(|_| conflict())?;
    if current.metadata()?.permissions().readonly() {
        return Err(Error::denied("Refusing to replace a read-only file"));
    }
    let replace = prepare(path, &current, temp)?;
    if limited(&mut current, limit)? != original.as_bytes() {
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
    Ok(())
}

pub(crate) fn replaceable(path: &Path) -> Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| Error::invalid("File must have a parent directory"))?;
    let mut builder = tempfile::Builder::new();
    builder.prefix(".bloody-tools-");
    #[cfg(windows)]
    let temp = builder.make_in(parent, windows::private_file)?;
    #[cfg(unix)]
    let temp = builder.tempfile_in(parent)?;
    let current = regular(path).map_err(|_| conflict())?;
    current.try_lock().map_err(|_| conflict())?;
    if current.metadata()?.permissions().readonly() {
        return Err(Error::denied("Refusing to replace a read-only file"));
    }
    #[cfg(unix)]
    check_preserved(&current, &temp)?;
    #[cfg(windows)]
    windows::check_preserved(path, &current, &temp)?;
    Ok(())
}

pub(crate) fn guarded_delete(path: &Path, digest: &str, apply: bool) -> Result<()> {
    let mut file = regular(path)?;
    file.try_lock().map_err(|_| conflict())?;
    if file.metadata()?.permissions().readonly() {
        return Err(Error::denied("Refusing to delete a read-only file"));
    }
    if sha(text(&limited(&mut file, MAX_FILE)?)?) != digest {
        return Err(conflict());
    }
    let locked = Handle::from_file(file)?;
    if locked != Handle::from_path(path)? {
        return Err(conflict());
    }
    if apply {
        std::fs::remove_file(path)?;
    }
    Ok(())
}

pub(crate) fn persist(path: &Path, original: Option<&str>, new: &str) -> Result<()> {
    if let Some(old) = original {
        return replace(path, old, new, MAX_FILE);
    }
    let parent = path
        .parent()
        .ok_or_else(|| Error::invalid("File must have a parent directory"))?;
    let mut builder = tempfile::Builder::new();
    builder.prefix(".bloody-tools-");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(std::fs::Permissions::from_mode(0o666));
    }
    let mut temp = builder.tempfile_in(parent)?;
    temp.write_all(new.as_bytes())?;
    temp.as_file().sync_all()?;
    temp.persist_noclobber(path)
        .map_err(|e| Error::from(e.error))?;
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

fn finish(
    ws: &Workspace,
    a: &Args,
    path: &Path,
    current: Option<Original>,
    new: &str,
    n: usize,
) -> Result<Reply> {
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
    let after = sha(new);
    if apply {
        if let Some(recorder) = &ws.recorder {
            let mut recorder = recorder.borrow_mut();
            let before = current
                .as_ref()
                .map(|o| (o.text.as_str(), o.digest.as_str()));
            #[cfg(target_os = "macos")]
            let resolved;
            #[cfg(target_os = "macos")]
            let path = if current.is_some() {
                resolved = path.canonicalize()?;
                if !resolved.starts_with(&ws.root) || !same_file::is_same_file(path, &resolved)? {
                    return Err(conflict());
                }
                resolved.as_path()
            } else {
                path
            };
            let staged = recorder.stage(ws.relative(path)?, before);
            let result = persist(path, original, new);
            // Windows can report a backup cleanup failure after replacing the file.
            if result.is_ok() || result.as_ref().is_err_and(|e| e.code == "backup_retained") {
                recorder.commit_effect(staged, new, &after);
            }
            result?;
        } else {
            persist(path, original, new)?
        }
    }
    r.data["path"] = name.into();
    r.data["changed"] = changed.into();
    r.data["applied"] = apply.into();
    r.data["before"] = current.map(|o| o.digest).into();
    r.data["after"] = after.into();
    r.data["bytes"] = new.len().into();
    r.data["replacements"] = n.into();
    Ok(r)
}

pub(crate) fn write(ws: &Workspace, a: &Args) -> Result<Reply> {
    let path = ws.path(a.path(), true)?;
    let current = checked_original(&path, a)?;
    finish(ws, a, &path, current, a.text("content"), 0)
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
    finish(ws, a, &path, Some(current), &updated, n)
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

#[cfg(test)]
fn listing(dir: &Path) -> Vec<std::ffi::OsString> {
    let mut names: Vec<_> = std::fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    names.sort();
    names
}

#[test]
fn large_settings_file_keeps_conflict_checks() {
    use std::fs;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    let limit = 8 * 1024 * 1024;
    let original = "a".repeat(3 * 1024 * 1024);
    let new = "b".repeat(3 * 1024 * 1024);
    fs::write(&path, &original).unwrap();
    replace(&path, &original, &new, limit).unwrap();
    assert_eq!(fs::read(&path).unwrap(), new.as_bytes());
    fs::write(&path, "newer").unwrap();
    let error = replace(&path, &new, "third", limit).err().unwrap();
    assert_eq!(error.code, "conflict");
    assert_eq!(fs::read(&path).unwrap(), b"newer");
    assert_eq!(
        listing(dir.path()),
        vec![std::ffi::OsString::from("settings.json")]
    );
}

#[test]
fn replace_refuses_more_than_the_limit() {
    use std::fs;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    fs::write(&path, "original").unwrap();
    let modified = fs::metadata(&path).unwrap().modified().unwrap();
    let error = replace(&path, "original", "0123456789", 8).err().unwrap();
    assert_eq!(error.code, "limit");
    assert_eq!(fs::read(&path).unwrap(), b"original");
    assert_eq!(fs::metadata(&path).unwrap().modified().unwrap(), modified);
    assert_eq!(
        listing(dir.path()),
        vec![std::ffi::OsString::from("settings.json")]
    );
}

#[test]
fn replaceable_agrees_with_replace() {
    use std::fs;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();

    let normal = root.join("normal");
    fs::write(&normal, "original").unwrap();
    replaceable(&normal).unwrap();
    replace(&normal, "original", "updated", 8 * 1024 * 1024).unwrap();
    assert_eq!(fs::read(&normal).unwrap(), b"updated");

    let readonly = root.join("readonly");
    fs::write(&readonly, "original").unwrap();
    let writable = fs::metadata(&readonly).unwrap().permissions();
    let mut perms = writable.clone();
    perms.set_readonly(true);
    fs::set_permissions(&readonly, perms).unwrap();
    let before = listing(root);
    let why_not = replaceable(&readonly).err().unwrap();
    let why_not_replace = replace(&readonly, "original", "changed", 8 * 1024 * 1024)
        .err()
        .unwrap();
    assert_eq!(why_not.code, why_not_replace.code);
    assert_eq!(why_not.message, why_not_replace.message);
    assert_eq!(fs::read(&readonly).unwrap(), b"original");
    assert_eq!(listing(root), before);
    fs::set_permissions(&readonly, writable).unwrap();

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let linked = root.join("linked");
        fs::write(&linked, "original").unwrap();
        fs::hard_link(&linked, root.join("linked-other")).unwrap();
        let before = listing(root);
        let why_not = replaceable(&linked).err().unwrap();
        let why_not_replace = replace(&linked, "original", "changed", 8 * 1024 * 1024)
            .err()
            .unwrap();
        assert_eq!(why_not.code, why_not_replace.code);
        assert_eq!(why_not.message, why_not_replace.message);
        assert_eq!(fs::read(&linked).unwrap(), b"original");
        assert_eq!(listing(root), before);

        let special = root.join("special");
        fs::write(&special, "original").unwrap();
        fs::set_permissions(&special, fs::Permissions::from_mode(0o4755)).unwrap();
        let before = listing(root);
        let why_not = replaceable(&special).err().unwrap();
        let why_not_replace = replace(&special, "original", "changed", 8 * 1024 * 1024)
            .err()
            .unwrap();
        assert_eq!(why_not.code, why_not_replace.code);
        assert_eq!(why_not.message, why_not_replace.message);
        assert_eq!(fs::read(&special).unwrap(), b"original");
        assert_eq!(listing(root), before);
    }

    #[cfg(target_os = "linux")]
    {
        use std::ffi::CString;
        use std::os::unix::ffi::OsStrExt;
        let marked = root.join("marked");
        fs::write(&marked, "original").unwrap();
        let name = CString::new(marked.as_os_str().as_bytes()).unwrap();
        let set = unsafe {
            libc::setxattr(
                name.as_ptr(),
                c"user.bloody-tools".as_ptr(),
                b"1".as_ptr().cast(),
                1,
                0,
            )
        };
        if set != 0 {
            println!("skipped");
        } else {
            let before = listing(root);
            let why_not = replaceable(&marked).err().unwrap();
            let why_not_replace = replace(&marked, "original", "changed", 8 * 1024 * 1024)
                .err()
                .unwrap();
            assert_eq!(why_not.code, why_not_replace.code);
            assert_eq!(why_not.message, why_not_replace.message);
            assert_eq!(fs::read(&marked).unwrap(), b"original");
            assert_eq!(listing(root), before);
        }
    }
}

#[test]
fn replaceable_changes_nothing() {
    use std::fs;
    use std::time::{Duration, SystemTime};
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    fs::write(&path, "unchanged").unwrap();
    let stamp = SystemTime::UNIX_EPOCH + Duration::from_secs(1_600_000_000);
    fs::File::options()
        .write(true)
        .open(&path)
        .unwrap()
        .set_modified(stamp)
        .unwrap();
    let modified = fs::metadata(&path).unwrap().modified().unwrap();
    let before = listing(dir.path());
    replaceable(&path).unwrap();
    assert_eq!(fs::read(&path).unwrap(), b"unchanged");
    assert_eq!(fs::metadata(&path).unwrap().modified().unwrap(), modified);
    assert_eq!(listing(dir.path()), before);
}
