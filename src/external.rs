use crate::{Error, Result};
use std::path::{Path, PathBuf};
use std::process::Command;

pub(crate) fn resolve(path: &Path, root: &Path, writable: bool) -> Result<PathBuf> {
    if !path.is_absolute() {
        return Err(Error::invalid(
            "Use an absolute external tool executable path",
        ));
    }
    let program = path.canonicalize()?;
    if writable && program.starts_with(root) {
        return Err(Error::denied(
            "Keep external tool outside the writable workspace",
        ));
    }
    #[cfg(windows)]
    if !program
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("exe"))
    {
        return Err(Error::invalid("Use an external tool .exe file"));
    }
    if !program.is_file() || same_file::is_same_file(std::env::current_exe()?, &program)? {
        return Err(Error::invalid(
            "Expected a separate external tool executable",
        ));
    }
    Ok(program)
}

pub(crate) fn isolate(cmd: &mut Command, prefix: &str) -> Result<tempfile::TempDir> {
    cmd.env_clear();
    let mut temp = tempfile::Builder::new();
    temp.prefix(prefix);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        temp.permissions(std::fs::Permissions::from_mode(0o700));
    }
    let scratch = temp.tempdir()?;
    cmd.current_dir(scratch.path());
    for key in [
        "HOME",
        "TMPDIR",
        "TEMP",
        "TMP",
        "USERPROFILE",
        "APPDATA",
        "LOCALAPPDATA",
    ] {
        cmd.env(key, scratch.path());
    }
    #[cfg(windows)]
    for key in ["SystemRoot", "WINDIR"] {
        if let Some(value) = std::env::var_os(key) {
            cmd.env(key, value);
        }
    }
    Ok(scratch)
}
