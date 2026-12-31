use super::{Fixture, bin, frames};
use serde_json::{Value, json};
use std::{
    env, fs,
    io::{self, Write},
    path::Path,
    process::{Command, Stdio},
};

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

    let scratch_parent = f.0.path();
    let command = || {
        let mut cmd = Command::new(bin());
        cmd.current_dir(scratch_parent)
            .env("TMPDIR", scratch_parent)
            .env("TMP", scratch_parent)
            .env("TEMP", scratch_parent)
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

        let mut session = command()
            .args([
                "--sandbox-web-tools",
                "--browser",
                path,
                "--firecrawl",
                path,
                "rpc",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut input = session.stdin.take().unwrap();
        for request in [
            json!({"tool":"browse","args":{"html":"sandbox-probe"}}),
            json!({"tool":"read","args":{"path":"outside"}}),
            json!({"tool":"scrape","args":{"url":URL}}),
        ] {
            writeln!(input, "{request}").unwrap();
        }
        drop(input);
        let output = session.wait_with_output().unwrap();
        assert!(output.status.success(), "{output:?}");
        let replies = frames(&output.stdout);
        assert_eq!(replies.len(), 3);
        assert_eq!(replies[0]["data"]["content"], "denied", "{replies:?}");
        assert_eq!(replies[1]["data"]["text"], "readable", "{replies:?}");
        assert_eq!(replies[2]["data"]["markdown"], "denied", "{replies:?}");
        let page_dir = replies[0]["data"]["title"].as_str().unwrap();
        let scrape_dir = replies[2]["data"]["metadata"]["title"].as_str().unwrap();
        assert_ne!(page_dir, scrape_dir);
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
