use crate::{Error, Result};
use same_file::Handle;
use std::fs::File;
use std::io;
use std::os::windows::{
    ffi::OsStrExt,
    io::{AsRawHandle, FromRawHandle, OwnedHandle},
};
use std::path::Path;
use tempfile::{NamedTempFile, TempPath};
use windows_sys::Win32::{
    Foundation::{
        ERROR_UNABLE_TO_MOVE_REPLACEMENT, ERROR_UNABLE_TO_MOVE_REPLACEMENT_2,
        ERROR_UNABLE_TO_REMOVE_REPLACED, GENERIC_WRITE, INVALID_HANDLE_VALUE, LocalFree,
    },
    Security::{
        Authorization::{
            ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
            SDDL_REVISION_1,
        },
        GetTokenInformation, SECURITY_ATTRIBUTES, SECURITY_MAX_SID_SIZE, TOKEN_QUERY, TOKEN_USER,
        TokenUser,
    },
    Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, CREATE_NEW, CreateDirectoryW, CreateFileW,
        FILE_ATTRIBUTE_NORMAL, FILE_SHARE_DELETE, FILE_SHARE_READ, GetFileInformationByHandle,
        ReplaceFileW,
    },
    System::Threading::{GetCurrentProcess, OpenProcessToken},
};

fn wide(path: &Path) -> Vec<u16> {
    path.as_os_str().encode_wide().chain([0]).collect()
}

fn private_name(path: &Path) -> io::Result<Vec<u16>> {
    use std::path::{Component, Prefix};

    let name = wide(path);
    // CreateDirectoryW needs an extended path at 248 UTF-16 units, excluding the NUL.
    if name.len() > 248 {
        // Verbatim paths skip Win32 normalization, so resolve separators and dots first.
        let absolute = std::path::absolute(path)?;
        if let Some(Component::Prefix(prefix)) = absolute.components().next()
            && matches!(prefix.kind(), Prefix::Disk(_))
        {
            return Ok(r"\\?\".encode_utf16().chain(wide(&absolute)).collect());
        }
    }
    Ok(name)
}

struct LocalAllocation(*mut std::ffi::c_void);

impl Drop for LocalAllocation {
    fn drop(&mut self) {
        // Both Windows conversion APIs transfer a LocalFree allocation on success.
        unsafe { LocalFree(self.0) };
    }
}

fn process_user_sid() -> io::Result<String> {
    // Keep TOKEN_USER aligned and leave room for the SID that follows it.
    #[repr(C)]
    struct UserBuffer {
        user: TOKEN_USER,
        sid: [u8; SECURITY_MAX_SID_SIZE as usize],
    }
    let mut buffer = UserBuffer {
        user: TOKEN_USER::default(),
        sid: [0; SECURITY_MAX_SID_SIZE as usize],
    };
    let mut token = std::ptr::null_mut();
    let mut used = 0;
    let mut text = std::ptr::null_mut();
    unsafe {
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
            return Err(io::Error::last_os_error());
        }
        // OwnedHandle calls CloseHandle on every exit.
        let token = OwnedHandle::from_raw_handle(token);
        if GetTokenInformation(
            token.as_raw_handle(),
            TokenUser,
            std::ptr::from_mut(&mut buffer).cast(),
            size_of::<UserBuffer>() as u32,
            &mut used,
        ) == 0
            || ConvertSidToStringSidW(buffer.user.User.Sid, &mut text) == 0
        {
            return Err(io::Error::last_os_error());
        }
        // ConvertSidToStringSidW returns a NUL-terminated string independent of buffer.
        let _allocation = LocalAllocation(text.cast());
        let mut len = 0;
        while *text.add(len) != 0 {
            len += 1;
        }
        String::from_utf16(std::slice::from_raw_parts(text, len))
            .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))
    }
}

fn with_owner_access<T>(
    inherit_to_children: bool,
    create: impl FnOnce(&SECURITY_ATTRIBUTES) -> io::Result<T>,
) -> io::Result<T> {
    // An elevated process may assign ownership to Administrators instead of its user.
    let sid = process_user_sid()?;
    let flags = if inherit_to_children { "OICI" } else { "" };
    let sddl: Vec<u16> = format!("D:P(A;{flags};FA;;;OW)(A;{flags};FA;;;{sid})")
        .encode_utf16()
        .chain([0])
        .collect();
    let mut attributes = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        ..Default::default()
    };
    // Keep the descriptor alive through creation and capture any OS error before LocalFree.
    unsafe {
        if ConvertStringSecurityDescriptorToSecurityDescriptorW(
            sddl.as_ptr(),
            SDDL_REVISION_1,
            &mut attributes.lpSecurityDescriptor,
            std::ptr::null_mut(),
        ) == 0
        {
            return Err(io::Error::last_os_error());
        }
    }
    let _descriptor = LocalAllocation(attributes.lpSecurityDescriptor);
    create(&attributes)
}

pub(crate) fn private_dir(path: &Path) -> io::Result<()> {
    let name = private_name(path)?;
    with_owner_access(true, |attributes| {
        // The name is NUL-terminated and both arguments live through the call.
        if unsafe { CreateDirectoryW(name.as_ptr(), attributes) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    })
}

// Keep staged contents private until ReplaceFileW merges the original ACL.
pub(crate) fn private_file(path: &Path) -> io::Result<File> {
    let name = private_name(path)?;
    // The name and descriptor stay alive until CreateFileW returns. File owns the new handle.
    with_owner_access(false, |attributes| unsafe {
        let handle = CreateFileW(
            name.as_ptr(),
            GENERIC_WRITE,
            // NamedTempFile can unlink the stage before the write handle closes.
            FILE_SHARE_READ | FILE_SHARE_DELETE,
            attributes,
            CREATE_NEW,
            FILE_ATTRIBUTE_NORMAL,
            std::ptr::null_mut(),
        );
        if handle == INVALID_HANDLE_VALUE {
            Err(io::Error::last_os_error())
        } else {
            Ok(File::from_raw_handle(handle))
        }
    })
}

fn owner_group(path: &Path) -> Result<Vec<u32>> {
    use windows_sys::Win32::Security::{
        GROUP_SECURITY_INFORMATION, GetFileSecurityW, OWNER_SECURITY_INFORMATION,
    };
    let name = wide(path);
    let mut data = vec![0u32; 256];
    let mut used = 0;
    // The security descriptor is self-relative and the output size is in bytes.
    let ok = unsafe {
        GetFileSecurityW(
            name.as_ptr(),
            OWNER_SECURITY_INFORMATION | GROUP_SECURITY_INFORMATION,
            data.as_mut_ptr().cast(),
            std::mem::size_of_val(data.as_slice()) as u32,
            &mut used,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error().into());
    }
    data.truncate((used as usize).div_ceil(4));
    Ok(data)
}

pub(super) fn check_preserved(path: &Path, current: &File, temp: &NamedTempFile) -> Result<()> {
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // The borrowed file remains open and info is writable for the full call.
    if unsafe { GetFileInformationByHandle(current.as_raw_handle(), &mut info) } == 0 {
        return Err(io::Error::last_os_error().into());
    }
    if info.nNumberOfLinks == 0 {
        return Err(super::conflict());
    }
    if info.nNumberOfLinks > 1 || owner_group(path)? != owner_group(temp.path())? {
        return Err(Error::denied(
            "Cannot preserve file owner, group or hard links",
        ));
    }
    Ok(())
}

pub(super) fn prepare(
    path: &Path,
    current: &File,
    temp: NamedTempFile,
) -> Result<impl FnOnce(&Path, Handle) -> Result<()> + use<>> {
    check_preserved(path, current, &temp)?;
    temp.as_file().sync_all()?;
    let staged = temp.into_temp_path();
    let backup = tempfile::Builder::new()
        .prefix(".bloody-tools-before-")
        .tempfile_in(path.parent().expect("staged in the destination directory"))?
        .into_temp_path();
    Ok(move |target: &Path, original| replace(target, staged, backup, original))
}

fn replace(path: &Path, mut staged: TempPath, backup: TempPath, original: Handle) -> Result<()> {
    let (target, source, previous) = (wide(path), wide(&staged), wide(&backup));
    // A backup keeps the original recoverable on a late rename failure (1176/1177).
    // These three NUL-terminated paths stay alive and zero flags require an ACL merge.
    let ok = unsafe {
        ReplaceFileW(
            target.as_ptr(),
            source.as_ptr(),
            previous.as_ptr(),
            0,
            std::ptr::null(),
            std::ptr::null(),
        )
    };
    if ok == 0 {
        return Err(replacement_error(
            io::Error::last_os_error(),
            staged,
            backup,
        ));
    }
    // The open original is now the backup. Release it before unlinking on strict shares.
    drop(original);
    staged.disable_cleanup(true);
    let name = basename(&backup);
    backup.close().map_err(|err| Error::new(
        "backup_retained",
        format!("Update applied. Could not remove the previous file {name} in the same directory: {err}"),
    ))
}

fn basename(path: &Path) -> String {
    path.file_name()
        .expect("generated file name")
        .to_string_lossy()
        .into_owned()
}

fn replacement_error(err: io::Error, mut staged: TempPath, mut backup: TempPath) -> Error {
    match err.raw_os_error().map(|code| code as u32) {
        Some(ERROR_UNABLE_TO_REMOVE_REPLACED) => Error::new("conflict", err.to_string()),
        Some(ERROR_UNABLE_TO_MOVE_REPLACEMENT | ERROR_UNABLE_TO_MOVE_REPLACEMENT_2) => {
            staged.disable_cleanup(true);
            backup.disable_cleanup(true);
            Error::new("recovery_required", format!(
                "Windows could not finish replacement ({err}). Inspect the destination and its siblings {} (proposed) and {} (backup).",
                basename(&staged), basename(&backup)
            )).uncertain()
        }
        _ => err.into(),
    }
}

#[cfg(test)]
#[test]
fn late_replacement_failures_keep_both_recovery_paths() {
    for code in [
        ERROR_UNABLE_TO_MOVE_REPLACEMENT,
        ERROR_UNABLE_TO_MOVE_REPLACEMENT_2,
    ] {
        let dir = tempfile::tempdir().unwrap();
        let file = |contents: &str| {
            let p = NamedTempFile::new_in(dir.path()).unwrap().into_temp_path();
            std::fs::write(&p, contents).unwrap();
            p
        };
        let (staged, backup) = (file("proposed"), file("original"));
        let (new, old) = (staged.to_owned(), backup.to_owned());
        let e = replacement_error(io::Error::from_raw_os_error(code as i32), staged, backup);
        assert!(e.outcome_unknown);
        assert_eq!(e.code, "recovery_required");
        assert!(e.message.contains(&basename(&new)));
        assert!(e.message.contains(&basename(&old)));
        assert_eq!(std::fs::read(new).unwrap(), b"proposed");
        assert_eq!(std::fs::read(old).unwrap(), b"original");
    }
}
