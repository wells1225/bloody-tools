use super::{Fixture, bin};
use serde_json::Value;
use std::{env, fs, io, path::Path, process::Command};

pub(super) const URL: &str = "https://example.org/sandbox-probe";

pub(super) fn check_scratch(cwd: &Path) {
    for name in ["HOME", "USERPROFILE", "TMPDIR"] {
        assert!(same_file::is_same_file(env::var_os(name).unwrap(), cwd).unwrap());
    }
    let tmp = std::path::PathBuf::from(env::var_os("TMP").unwrap());
    assert!(same_file::is_same_file(env::var_os("TEMP").unwrap(), &tmp).unwrap());
    #[cfg(windows)]
    if tmp.starts_with(cwd.join("Packages")) {
        // Windows redirects AppContainer TEMP and TMP under LOCALAPPDATA.
        let local = std::path::PathBuf::from(env::var_os("LOCALAPPDATA").unwrap());
        assert_eq!(
            local.parent().unwrap().parent().unwrap(),
            cwd.join("Packages")
        );
        assert_eq!(local.file_name().unwrap(), "AC");
        assert_eq!(tmp, local.join("Temp"));
        fs::write(tmp.join("temp-probe"), "inside").unwrap();
        return;
    }
    assert!(same_file::is_same_file(tmp, cwd).unwrap());
}

pub(super) fn probe() -> String {
    fs::write("inside", "scratch").unwrap();
    assert_eq!(fs::read_to_string("inside").unwrap(), "scratch");
    match fs::read_to_string("../outside") {
        Ok(text) => text,
        Err(e) if e.kind() == io::ErrorKind::PermissionDenied => {
            let write = fs::write("../outside", "changed").unwrap_err();
            assert_eq!(write.kind(), io::ErrorKind::PermissionDenied);
            "denied".into()
        }
        Err(e) => panic!("unexpected probe error: {e}"),
    }
}

pub(super) fn test() {
    let f = Fixture::new();
    for command in ["setup", "switch"] {
        let reply = f.value(&["--sandbox-web-tools", command]);
        assert_eq!(reply["error"]["code"], "invalid_argument", "{reply}");
    }
    f.file("outside", "readable");
    let exe = env::current_exe().unwrap();
    let path = exe.to_str().unwrap();
    #[cfg(target_os = "linux")]
    let supported = unsafe {
        libc::syscall(
            libc::SYS_landlock_create_ruleset,
            std::ptr::null::<u64>(),
            0usize,
            1u32,
        ) >= 3
    };
    #[cfg(windows)]
    let supported = true;
    #[cfg(not(any(target_os = "linux", windows)))]
    let supported = false;

    let command = || {
        let mut cmd = Command::new(bin());
        // Make the private scratch directory a sibling of the test file.
        cmd.current_dir(f.0.path())
            .env("TMPDIR", f.0.path())
            .env("TMP", f.0.path())
            .env("TEMP", f.0.path())
            .env("BRISK_PRIVATE_MARKER_TEST", "parent only")
            .arg("--json");
        cmd
    };
    for (args, field) in [
        (
            &["--browser", path, "browse", "--html", "sandbox-probe"][..],
            "content",
        ),
        (&["--firecrawl", path, "scrape", URL][..], "markdown"),
    ] {
        for sandbox in [false, true] {
            let mut cmd = command();
            if sandbox {
                cmd.arg("--sandbox-web-tools");
            }
            let output = cmd.args(args).output().unwrap();
            let reply: Value =
                serde_json::from_slice(&output.stdout).unwrap_or_else(|_| panic!("{output:?}"));
            if sandbox && !supported {
                assert!(!output.status.success());
                assert_eq!(reply["error"]["code"], "unsupported", "{reply}");
            } else {
                assert!(output.status.success(), "{reply}");
                assert_eq!(
                    reply["data"][field],
                    if sandbox { "denied" } else { "readable" }
                );
            }
        }
    }
    assert_eq!(
        fs::read_to_string(f.0.path().join("outside")).unwrap(),
        "readable"
    );
    if supported {
        let output = command()
            .args([
                "--sandbox-web-tools",
                "--browser",
                path,
                "browse",
                "--html",
                "hang",
                "--timeout-ms",
                "100",
            ])
            .output()
            .unwrap();
        let reply: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert!(!output.status.success());
        assert_eq!(reply["error"]["code"], "timeout", "{reply}");
        assert_eq!(
            fs::read_dir(f.0.path()).unwrap().count(),
            1,
            "scratch was not removed"
        );
        let engine = if cfg!(windows) {
            "Windows AppContainer"
        } else {
            "Landlock"
        };
        println!(
            "ok: {engine} denied browser and scraper access outside scratch and cleaned up after timeout"
        );
    } else {
        println!("ok: unsupported web sandbox refused before launch");
    }
}
