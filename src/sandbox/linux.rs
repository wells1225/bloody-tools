use std::fs::OpenOptions;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::Command;

// linux/landlock.h, ABI 3. Handle all rights through TRUNCATE, including
// rights we never grant (device creation, sockets, FIFOs and symlinks).
const EXECUTE: u64 = 1;
const WRITE_FILE: u64 = 1 << 1;
const READ_FILE: u64 = 1 << 2;
const READ_DIR: u64 = 1 << 3;
const REMOVE_DIR: u64 = 1 << 4;
const REMOVE_FILE: u64 = 1 << 5;
const MAKE_DIR: u64 = 1 << 7;
const MAKE_REG: u64 = 1 << 8;
const REFER: u64 = 1 << 13;
const TRUNCATE: u64 = 1 << 14;
const HANDLED: u64 = (TRUNCATE << 1) - 1;
const SCRATCH: u64 = READ_FILE
    | READ_DIR
    | WRITE_FILE
    | TRUNCATE
    | MAKE_REG
    | MAKE_DIR
    | REMOVE_FILE
    | REMOVE_DIR
    | REFER;

#[repr(C, packed)]
struct PathBeneath {
    allowed_access: u64,
    parent_fd: libc::c_int,
}

pub(super) fn supported() -> bool {
    const CREATE_RULESET_VERSION: libc::c_uint = 1;
    // The version query takes no attribute buffer.
    unsafe {
        libc::syscall(
            libc::SYS_landlock_create_ruleset,
            std::ptr::null::<u64>(),
            0usize,
            CREATE_RULESET_VERSION,
        ) >= 3
    }
}

fn ruleset() -> io::Result<OwnedFd> {
    // The first u64 of landlock_ruleset_attr is handled_access_fs. Supplying
    // just that field leaves network access unchanged on newer kernels.
    let fd = unsafe {
        libc::syscall(
            libc::SYS_landlock_create_ruleset,
            &HANDLED,
            size_of::<u64>(),
            0u32,
        )
    };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // The kernel returns a new close-on-exec descriptor on success.
    Ok(unsafe { OwnedFd::from_raw_fd(fd as libc::c_int) })
}

fn allow(rules: &OwnedFd, path: &Path, rights: u64) -> io::Result<()> {
    const RULE_PATH_BENEATH: libc::c_int = 1;
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_PATH)
        .open(path)?;
    let attr = PathBeneath {
        allowed_access: rights,
        parent_fd: file.as_raw_fd(),
    };
    // Both descriptors and the packed attribute live through add_rule.
    if unsafe {
        libc::syscall(
            libc::SYS_landlock_add_rule,
            rules.as_raw_fd(),
            RULE_PATH_BENEATH,
            &attr,
            0u32,
        )
    } < 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

pub(super) fn restrict(cmd: &mut Command, scratch: &Path) -> io::Result<()> {
    let rules = ruleset()?;
    allow(&rules, scratch, SCRATCH)?;
    allow(&rules, Path::new(cmd.get_program()), READ_FILE | EXECUTE)?;
    for (path, rights) in [
        ("/lib64/ld-linux-x86-64.so.2", READ_FILE | EXECUTE),
        ("/lib/ld-linux-aarch64.so.1", READ_FILE | EXECUTE),
        ("/lib/ld-musl-x86_64.so.1", READ_FILE | EXECUTE),
        ("/lib/ld-musl-aarch64.so.1", READ_FILE | EXECUTE),
        ("/lib", READ_FILE),
        ("/lib64", READ_FILE),
        ("/usr/lib", READ_FILE),
        ("/usr/lib64", READ_FILE),
        ("/etc/ld.so.cache", READ_FILE),
        ("/etc/resolv.conf", READ_FILE),
        ("/etc/nsswitch.conf", READ_FILE),
        ("/etc/hosts", READ_FILE),
        ("/etc/gai.conf", READ_FILE),
        ("/etc/localtime", READ_FILE),
        ("/etc/timezone", READ_FILE),
        ("/usr/share/zoneinfo", READ_FILE | READ_DIR),
        ("/etc/ssl/openssl.cnf", READ_FILE),
        ("/etc/ssl/certs", READ_FILE | READ_DIR),
        ("/etc/pki/tls/certs/ca-bundle.crt", READ_FILE),
        ("/usr/share/ca-certificates", READ_FILE | READ_DIR),
        ("/etc/fonts", READ_FILE | READ_DIR),
        ("/usr/share/fonts", READ_FILE | READ_DIR),
        ("/usr/local/share/fonts", READ_FILE | READ_DIR),
        ("/var/cache/fontconfig", READ_FILE | READ_DIR),
        ("/dev/null", READ_FILE | WRITE_FILE | TRUNCATE),
        ("/dev/zero", READ_FILE),
        ("/dev/urandom", READ_FILE),
    ] {
        if let Err(e) = allow(&rules, Path::new(path), rights)
            && e.kind() != io::ErrorKind::NotFound
        {
            return Err(e);
        }
    }

    // Only raw syscalls after fork. Keep stdio, but prevent inherited open
    // files (which Landlock cannot revoke) from surviving exec.
    unsafe {
        cmd.pre_exec(move || {
            if libc::syscall(
                libc::SYS_close_range,
                3u32,
                u32::MAX,
                libc::CLOSE_RANGE_CLOEXEC,
            ) < 0
                || libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) < 0
                || libc::syscall(libc::SYS_landlock_restrict_self, rules.as_raw_fd(), 0u32) < 0
            {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    Ok(())
}
