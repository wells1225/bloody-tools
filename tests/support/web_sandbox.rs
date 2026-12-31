use super::{Fixture, bin};
use serde_json::Value;
use std::{env, fs, io, process::Command};

pub(super) const URL: &str = "https://example.org/sandbox-probe";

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
    #[cfg(not(target_os = "linux"))]
    let supported = false;

    for (args, field) in [
        (
            &["--browser", path, "browse", "--html", "sandbox-probe"][..],
            "content",
        ),
        (&["--firecrawl", path, "scrape", URL][..], "markdown"),
    ] {
        for sandbox in [false, true] {
            let mut cmd = Command::new(bin());
            // Make the private scratch directory a sibling of the test file.
            cmd.current_dir(f.0.path())
                .env("TMPDIR", f.0.path())
                .env("TMP", f.0.path())
                .arg("--json");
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
        println!("ok: Landlock denied browser and scraper access outside scratch");
    } else {
        println!("ok: unsupported web sandbox refused before launch (Landlock denial untested)");
    }
}
