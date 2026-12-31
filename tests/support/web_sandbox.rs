use super::{Fixture, bin, frames};
use serde_json::{Value, json};
use std::{
    env, fs,
    io::{self, Write},
    path::Path,
    process::{Command, Stdio},
};

pub(super) const URL: &str = "https://example.org/sandbox-probe";

#[cfg(windows)]
fn check_detached_tool() {
    use windows_sys::Win32::{
        Storage::FileSystem::{FILE_TYPE_CHAR, FILE_TYPE_PIPE, GetFileType},
        System::{
            Console::{
                GetConsoleWindow, GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE,
                STD_OUTPUT_HANDLE,
            },
            Threading::{
                GetCurrentProcess, GetProcessMitigationPolicy, GetStartupInfoW,
                ProcessChildProcessPolicy, STARTF_USESHOWWINDOW, STARTF_USESTDHANDLES,
                STARTUPINFOW,
            },
        },
        UI::WindowsAndMessaging::SW_HIDE,
    };
    let mut start = STARTUPINFOW::default();
    let mut policy = 0u32;
    unsafe {
        assert!(GetConsoleWindow().is_null());
        GetStartupInfoW(&mut start);
        assert_ne!(start.dwFlags & STARTF_USESHOWWINDOW, 0);
        assert_eq!(start.wShowWindow, SW_HIDE as u16);
        assert_ne!(start.dwFlags & STARTF_USESTDHANDLES, 0);
        assert_eq!(GetFileType(GetStdHandle(STD_INPUT_HANDLE)), FILE_TYPE_CHAR);
        assert_eq!(GetFileType(GetStdHandle(STD_OUTPUT_HANDLE)), FILE_TYPE_PIPE);
        assert_eq!(GetFileType(GetStdHandle(STD_ERROR_HANDLE)), FILE_TYPE_CHAR);
        let ok = GetProcessMitigationPolicy(
            GetCurrentProcess(),
            ProcessChildProcessPolicy,
            std::ptr::from_mut(&mut policy).cast(),
            size_of_val(&policy),
        );
        assert_ne!(ok, 0, "{}", io::Error::last_os_error());
    }
    assert_ne!(policy & 1, 0, "child process creation was not restricted");
}

pub(super) fn check_scratch(cwd: &Path) {
    for name in ["HOME", "USERPROFILE", "TMPDIR"] {
        assert!(same_file::is_same_file(env::var_os(name).unwrap(), cwd).unwrap());
    }
    let tmp = std::path::PathBuf::from(env::var_os("TMP").unwrap());
    assert!(same_file::is_same_file(env::var_os("TEMP").unwrap(), &tmp).unwrap());
    #[cfg(windows)]
    if tmp.starts_with(cwd.join("Packages")) {
        check_detached_tool();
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
    #[cfg(windows)]
    assert!(super::hidden_console_with(std::process::id()));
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

#[cfg(windows)]
pub(super) fn identity() -> String {
    use std::ptr::null_mut;
    use windows_sys::Win32::Security::Isolation::GetAppContainerNamedObjectPath;

    assert_eq!(probe(), "denied");
    let mut path = [0u16; 512];
    let mut length = 0;
    // Null inputs ask Windows for this process's AppContainer namespace.
    let ok = unsafe {
        GetAppContainerNamedObjectPath(
            null_mut(),
            null_mut(),
            path.len() as u32,
            path.as_mut_ptr(),
            &mut length,
        )
    };
    assert_ne!(ok, 0, "{}", io::Error::last_os_error());
    let end = path.iter().position(|&c| c == 0).unwrap();
    assert!(end > 0);
    String::from_utf16(&path[..end]).unwrap()
}

#[cfg(windows)]
fn check_profile_cleanup(mut command: Command, browser: &str) {
    use std::collections::HashSet;
    use std::io::{BufRead, BufReader};
    use std::time::{Duration, Instant};

    let mut child = command
        .args(["--sandbox-web-tools", "--browser", browser, "rpc"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    let mut output = BufReader::new(child.stdout.take().unwrap());
    let packages = Path::new(&env::var_os("LOCALAPPDATA").unwrap()).join("Packages");
    let prefix = format!("brisk.{}.", child.id());
    let profiles = || {
        fs::read_dir(&packages)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .filter(|name| name.to_string_lossy().starts_with(&prefix))
            .collect::<HashSet<_>>()
    };
    // A previous process with the same PID may have exited abruptly.
    let initial = profiles();
    let mut browse = || {
        let page = json!({"tool":"browse","args":{"html":"sandbox-probe"}});
        writeln!(input, "{page}").unwrap();
        let mut line = String::new();
        output.read_line(&mut line).unwrap();
        let reply: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(reply["data"]["content"], "denied", "{reply}");
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let current = profiles();
            let mut new = current.difference(&initial);
            if let Some(name) = new.next() {
                assert!(new.next().is_none(), "more than one unused profile");
                return packages.join(name);
            }
            assert!(Instant::now() < deadline, "no unused profile appeared");
            std::thread::sleep(Duration::from_millis(20));
        }
    };
    let idle = browse();
    let deadline = Instant::now() + Duration::from_secs(5);
    while idle.try_exists().unwrap() {
        assert!(Instant::now() < deadline, "unused profile did not expire");
        std::thread::sleep(Duration::from_millis(20));
    }
    let claimed = browse();
    assert_ne!(idle, claimed);
    let pending = browse();
    assert_ne!(claimed, pending);
    assert!(!claimed.try_exists().unwrap(), "claimed profile remained");
    drop(input);
    assert!(child.wait().unwrap().success());
    assert!(!pending.try_exists().unwrap(), "profile remained after EOF");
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

        let session = |mode: &str, requests: &[Value]| {
            let mut child = command()
                .args([
                    "--sandbox-web-tools",
                    "--browser",
                    path,
                    "--firecrawl",
                    path,
                    mode,
                ])
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
                .unwrap();
            let mut input = child.stdin.take().unwrap();
            for request in requests {
                writeln!(input, "{request}").unwrap();
            }
            drop(input);
            let output = child.wait_with_output().unwrap();
            assert!(output.status.success(), "{output:?}");
            frames(&output.stdout)
        };
        let scrape = json!({"tool":"scrape","args":{"url":URL}});
        let reply = session("call", std::slice::from_ref(&scrape));
        assert_eq!(reply[0]["data"]["markdown"], "denied", "{reply:?}");
        let replies = session(
            "rpc",
            &[
                json!({"tool":"browse","args":{"html":"sandbox-probe"}}),
                json!({"tool":"read","args":{"path":"outside"}}),
                scrape,
            ],
        );
        assert_eq!(replies.len(), 3);
        assert_eq!(replies[0]["data"]["content"], "denied", "{replies:?}");
        assert_eq!(replies[1]["data"]["text"], "readable", "{replies:?}");
        assert_eq!(replies[2]["data"]["markdown"], "denied", "{replies:?}");
        let page_dir = replies[0]["data"]["title"].as_str().unwrap();
        let scrape_dir = replies[2]["data"]["metadata"]["title"].as_str().unwrap();
        assert_ne!(page_dir, scrape_dir);
        let mcp = |calls: &[(&str, Value)]| {
            let mut requests = vec![
                json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25"}}),
                json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
            ];
            for (i, (name, args)) in calls.iter().enumerate() {
                requests.push(json!({"jsonrpc":"2.0","id":i + 2,"method":"tools/call",
                    "params":{"name":name,"arguments":args}}));
            }
            let replies = session("mcp", &requests);
            assert_eq!(replies.len(), calls.len() + 1);
            replies[1..]
                .iter()
                .map(|reply| {
                    let result = &reply["result"];
                    assert_eq!(result["isError"], false, "{reply}");
                    serde_json::from_str::<Value>(result["content"][0]["text"].as_str().unwrap())
                        .unwrap()
                })
                .collect::<Vec<_>>()
        };
        let replies = mcp(&[
            ("brisk_scrape", json!({"url":URL})),
            ("brisk_browse", json!({"html":"sandbox-probe"})),
        ]);
        assert_eq!(replies[0]["data"]["markdown"], "denied", "{replies:?}");
        assert_eq!(replies[1]["data"]["content"], "denied", "{replies:?}");
        #[cfg(windows)]
        {
            let args = json!({"html":"sandbox-identity"});
            let rpc_pages = session("rpc", &vec![json!({"tool":"browse","args":args}); 3]);
            let mcp_pages = mcp(&vec![("brisk_browse", args); 3]);
            assert_eq!(rpc_pages.len(), 3);
            let mut identities = std::collections::HashSet::new();
            for reply in rpc_pages.iter().chain(&mcp_pages) {
                let id = reply["data"]["content"]
                    .as_str()
                    .expect("missing AppContainer");
                assert!(identities.insert(id), "AppContainer identity reused");
            }
            check_profile_cleanup(command(), path);
        }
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
            "ok: {engine} denied browser and scraper access outside scratch and removed scratch after timeout"
        );
    } else {
        println!("ok: unsupported web sandbox refused before launch");
    }
}
