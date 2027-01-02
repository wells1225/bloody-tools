use std::{io, path::Path, thread, time::Duration};
use tempfile::NamedTempFile;

#[cfg(windows)]
fn transient(error: &io::Error) -> bool {
    use windows_sys::Win32::Foundation::{ERROR_LOCK_VIOLATION, ERROR_SHARING_VIOLATION};
    error.kind() == io::ErrorKind::PermissionDenied
        || matches!(
            error.raw_os_error().map(|code| code as u32),
            Some(ERROR_SHARING_VIOLATION | ERROR_LOCK_VIOLATION)
        )
}

#[cfg(not(windows))]
fn transient(_: &io::Error) -> bool {
    false
}

pub fn persist(mut temp: NamedTempFile, dest: &Path) -> io::Result<usize> {
    let mut retries = 0;
    loop {
        match temp.persist(dest) {
            Ok(_) => return Ok(retries),
            Err(e) if retries < 20 && transient(&e.error) => {
                retries += 1;
                temp = e.file;
                thread::sleep(Duration::from_millis(10));
            }
            Err(e) => return Err(e.error),
        }
    }
}
