#[path = "support/peer.rs"]
mod fixture;
#[path = "../examples/hot_swap/publish.rs"]
mod publication;
mod support;

use serde_json::{Value, json};
use std::{
    fs,
    io::{BufRead, BufReader, Write},
    process::{Child, Command, ExitStatus, Stdio},
    sync::mpsc::{self, Receiver},
    thread,
    time::{Duration, Instant},
};
use support::{Fixture, bin};

const TIMEOUT: Duration = Duration::from_secs(8);
const CATALOG: &str = "catalog.json";

fn tool(name: &str, description: &str) -> Value {
    json!({"name":name,"description":description,"inputSchema":{"type":"object"}})
}

fn server(f: &Fixture, alias: &str, tools: &[Value]) -> Value {
    let mut server = json!({
        "server_name":"test-peer", "command":std::env::current_exe().unwrap(),
        "args":["--peer",alias], "cwd":f.0.path(), "idle_ms":30000, "timeout_ms":8000,
        "tools":{}, "allow":[]
    });
    for tool in tools {
        let name = tool["name"].as_str().unwrap();
        server["allow"].as_array_mut().unwrap().push(json!(name));
        server["tools"][name] = tool.clone();
    }
    server
}

fn catalog(f: &Fixture, tools: &[Value]) -> Value {
    json!({"version":1,"servers":{"a":server(f,"a",tools)}})
}

fn initial(f: &Fixture) -> Value {
    catalog(f, &[tool("echo", "original")])
}

fn replace(f: &Fixture, bytes: impl AsRef<[u8]>) {
    let mut temp = tempfile::NamedTempFile::new_in(f.0.path()).unwrap();
    temp.write_all(bytes.as_ref()).unwrap();
    publication::persist(temp, &f.0.path().join(CATALOG)).unwrap();
}

fn publish(f: &Fixture, catalog: &Value) {
    for (alias, server) in catalog["servers"].as_object().unwrap() {
        let tools: Vec<_> = server["tools"].as_object().unwrap().values().collect();
        f.file(&format!("{alias}.json"), json!({"tools":tools}).to_string());
    }
    replace(f, catalog.to_string());
}

fn trace(f: &Fixture) -> String {
    fs::read_to_string(f.0.path().join("events")).unwrap_or_default()
}

fn wait_stops(f: &Fixture, expected: usize) {
    let deadline = Instant::now() + TIMEOUT;
    while trace(f).matches("stop").count() < expected {
        assert!(
            Instant::now() < deadline,
            "waiting for {expected} stops: {}",
            trace(f)
        );
        thread::sleep(Duration::from_millis(10));
    }
}

fn spawn(f: &Fixture, catalog: &Value, flags: &[&str]) -> Child {
    f.file("workspace/file", "");
    f.file("mode", "hot-swap");
    publish(f, catalog);
    Command::new(bin())
        .current_dir(f.0.path())
        .args(["mcp", "--root", "workspace", "--catalog", CATALOG])
        .args(flags)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(fs::File::create(f.0.path().join("stderr")).unwrap())
        .spawn()
        .unwrap()
}

fn wait(child: &mut Child) -> ExitStatus {
    let deadline = Instant::now() + TIMEOUT;
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            return status;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("MCP server hung during shutdown");
        }
        thread::sleep(Duration::from_millis(10));
    }
}

struct Session {
    child: Child,
    frames: Receiver<String>,
    id: u32,
}

impl Session {
    fn open(f: &Fixture, catalog: &Value, flags: &[&str]) -> Self {
        let mut s = Self::connect(spawn(f, catalog, flags));
        s.initialize(flags.contains(&"--hot-swap"));
        s
    }

    fn connect(mut child: Child) -> Self {
        let stdout = child.stdout.take().unwrap();
        let (tx, frames) = mpsc::channel();
        thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                if tx.send(line.unwrap()).is_err() {
                    return;
                }
            }
        });
        Self {
            child,
            frames,
            id: 0,
        }
    }

    fn initialize(&mut self, hot_swap: bool) {
        let init = self.request("initialize", json!({"protocolVersion":"2025-11-25"}));
        assert_eq!(
            init["result"]["capabilities"]["tools"]["listChanged"], hot_swap,
            "{init}"
        );
        for name in ["prompts", "resources"] {
            if let Some(cap) = init["result"]["capabilities"].get(name) {
                assert_eq!(cap["listChanged"], false);
            }
        }
    }

    fn start(f: &Fixture, catalog: &Value) -> Self {
        let mut s = Self::open(f, catalog, &["--hot-swap"]);
        s.ready();
        s
    }

    fn send(&mut self, frame: Value) {
        writeln!(self.child.stdin.as_mut().unwrap(), "{frame}").unwrap();
    }

    fn ready(&mut self) {
        self.send(json!({"jsonrpc":"2.0","method":"notifications/initialized"}));
    }

    fn frame(&self) -> Value {
        let line = self.frames.recv_timeout(TIMEOUT).expect("MCP frame");
        serde_json::from_str(&line).expect("one complete JSON object per line")
    }

    fn changed(&self) {
        assert_eq!(
            self.frame(),
            json!({"jsonrpc":"2.0","method":"notifications/tools/list_changed"})
        );
    }

    fn begin(&mut self, method: &str, params: Value) -> u32 {
        self.id += 1;
        self.send(json!({"jsonrpc":"2.0","id":self.id,"method":method,"params":params}));
        self.id
    }

    fn request(&mut self, method: &str, params: Value) -> Value {
        let id = self.begin(method, params);
        let reply = self.frame();
        assert_eq!(reply["id"], id, "{reply}");
        reply
    }

    fn list(&mut self) -> Value {
        let mut response = self.request("tools/list", json!({}));
        assert!(response["result"]["tools"].is_array(), "{response}");
        response["result"]["tools"].take()
    }

    fn call(&mut self, name: &str, args: Value) -> Value {
        let mut response = self.request("tools/call", json!({"name":name,"arguments":args}));
        assert!(response["result"]["content"].is_array(), "{response}");
        response["result"].take()
    }

    fn pid(&mut self, name: &str) -> u64 {
        let result = self.call(name, json!({}));
        result["structuredContent"]["pid"]
            .as_u64()
            .unwrap_or_else(|| panic!("{result}"))
    }

    fn help(&mut self, query: Value) -> Value {
        let result = self.call("bloody_tools_help", query);
        assert_eq!(result["isError"], false, "{result}");
        content(&result)
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.child.stdin.take();
        let status = wait(&mut self.child);
        if !thread::panicking() {
            assert!(status.success(), "{status}");
            assert!(
                self.frames.recv_timeout(TIMEOUT).is_err(),
                "unexpected trailing frame"
            );
        }
    }
}

fn content(result: &Value) -> Value {
    serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap()
}

fn flag_off() {
    let f = Fixture::new();
    let mut s = Session::open(&f, &initial(&f), &[]);
    s.ready();
    let before = s.list();
    replace(&f, catalog(&f, &[tool("other", "changed")]).to_string());
    thread::sleep(Duration::from_millis(350));
    assert_eq!(s.list(), before);
    assert!(s.pid("a__echo") > 0);
}

fn cli_validation() {
    let f = Fixture::new();
    let help = f.run(&["mcp", "--hot-swap", "--help"], b"");
    assert!(help.status.success(), "{help:?}");
    assert!(String::from_utf8_lossy(&help.stdout).contains("--hot-swap"));
    for cmd in [
        "rpc", "call", "tools", "setup", "switch", "index", "read", "help", "version",
    ] {
        let error = f.value(&[cmd, "--hot-swap", "--catalog", "missing.json"]);
        assert_eq!(error["error"]["code"], "invalid_argument", "{cmd}: {error}");
        assert!(
            error["error"]["message"]
                .as_str()
                .unwrap()
                .contains("--hot-swap")
        );
    }
    assert_eq!(
        f.value(&["mcp", "--hot-swap"])["error"]["code"],
        "invalid_argument"
    );
}

fn live_changes() {
    let f = Fixture::new();
    let mut s = Session::start(&f, &initial(&f));
    assert!(s.help(json!({})).to_string().contains("original"));
    let updated = catalog(&f, &[tool("echo", "revised"), tool("extra", "another")]);
    publish(&f, &updated);
    s.changed();
    let list = s.list();
    assert!(list.to_string().contains("a__extra"));
    assert!(!list.to_string().contains("original"));
    assert_eq!(s.help(json!({"name":"a__echo"}))["description"], "revised");
    assert!(s.help(json!({})).to_string().contains("another"));
    assert_eq!(trace(&f), "");
    assert_eq!(s.pid("a__extra"), s.pid("a__echo"));
    publish(&f, &initial(&f));
    s.changed();
    assert!(!s.list().to_string().contains("a__extra"));
    assert!(!s.help(json!({})).to_string().contains("a__extra"));
    let error = s.request("tools/call", json!({"name":"a__extra"}));
    assert_eq!(error["error"]["code"], -32602);
    let message = error["error"]["message"].as_str().unwrap();
    assert!(message.contains("generation 3") && message.contains("tools/list"));
    publish(&f, &updated);
    s.changed();
    assert!(s.pid("a__extra") > 0);
}

fn same_stamp_edit() {
    let f = Fixture::new();
    let mut s = Session::start(&f, &initial(&f));
    s.list();
    let path = f.0.path().join(CATALOG);
    let original = path.metadata().unwrap();
    let rewrite = |description| {
        let bytes = catalog(&f, &[tool("echo", description)]).to_string();
        assert_eq!(bytes.len() as u64, original.len());
        let mut file = fs::OpenOptions::new().write(true).open(&path).unwrap();
        file.write_all(bytes.as_bytes()).unwrap();
        file.set_modified(original.modified().unwrap()).unwrap();
    };
    rewrite("explicit");
    let id = s.begin("tools/list", json!({}));
    s.changed();
    let reply = s.frame();
    assert_eq!(reply["id"], id);
    assert!(reply["result"]["tools"].to_string().contains("explicit"));
    rewrite("periodic");
    s.changed();
    assert!(s.list().to_string().contains("periodic"));
    assert_eq!(trace(&f), "");
}

fn pre_initialize_edit() {
    let f = Fixture::new();
    let mut s = Session::connect(spawn(&f, &initial(&f), &["--hot-swap"]));
    // A ping proves startup completed before the edit.
    assert_eq!(s.request("ping", json!({}))["result"], json!({}));
    publish(&f, &catalog(&f, &[tool("first", "pre-initialize")]));
    s.initialize(true);
    s.ready();
    assert!(s.list().to_string().contains("a__first"));
    assert_eq!(trace(&f), "");
}

fn link_catalog(f: &Fixture, name: &str) -> bool {
    let target = f.0.path().join("target.json");
    let path = f.0.path().join(name);
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(target, path).unwrap();
        true
    }
    #[cfg(windows)]
    match std::os::windows::fs::symlink_file(target, path) {
        Ok(()) => true,
        Err(e)
            if e.raw_os_error() == Some(1314)
                || e.kind() == std::io::ErrorKind::PermissionDenied =>
        {
            false
        }
        Err(e) => panic!("creating symlink: {e}"),
    }
}

fn index_preserves_manifest() {
    let f = Fixture::new();
    let mut manifest = initial(&f);
    manifest["servers"]["a"]
        .as_object_mut()
        .unwrap()
        .remove("tools");
    let bytes = manifest.to_string();
    f.file("servers.json", &bytes);
    f.file("mode", "hot-swap");
    f.file(
        "a.json",
        json!({"tools":[tool("echo","original")]}).to_string(),
    );
    for (dest, contents) in [
        ("notes.txt", "keep these notes"),
        ("unrelated.json", r#"{"version":1}"#),
        ("source.json", bytes.as_str()),
    ] {
        f.file(dest, contents);
        let error = f.value(&["index", "--replace", "servers.json", dest]);
        assert_eq!(error["error"]["code"], "denied", "{error}");
        assert_eq!(
            fs::read(f.0.path().join(dest)).unwrap(),
            contents.as_bytes()
        );
        assert_eq!(trace(&f), "");
    }
    for dest in ["servers.json", "./servers.json"] {
        let error = f.value(&["index", "--replace", "servers.json", dest]);
        assert_eq!(error["error"]["code"], "conflict", "{error}");
        assert_eq!(
            fs::read(f.0.path().join("servers.json")).unwrap(),
            bytes.as_bytes()
        );
        assert_eq!(trace(&f), "");
    }
}

fn index_preserves_permissions() {
    let f = Fixture::new();
    let mut manifest = initial(&f);
    manifest["servers"]["a"]
        .as_object_mut()
        .unwrap()
        .remove("tools");
    f.file("manifest.json", manifest.to_string());
    f.file("mode", "hot-swap");
    f.file(
        "a.json",
        json!({"tools":[tool("echo", "original")]}).to_string(),
    );
    let args = ["index", "--replace", "manifest.json", CATALOG];
    assert_eq!(f.value(&args)["indexed"], 1);
    let path = f.0.path().join(CATALOG);
    let original = fs::read(&path).unwrap();
    f.file(
        "a.json",
        json!({"tools":[tool("echo", "revised")]}).to_string(),
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o640)).unwrap();
        assert_eq!(f.value(&args)["indexed"], 1);
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o640
        );
    }
    #[cfg(windows)]
    {
        let acl = |args: &[&str]| {
            let output = Command::new("icacls.exe")
                .arg(&path)
                .args(args)
                .output()
                .unwrap();
            assert!(output.status.success(), "{output:?}");
            output.stdout
        };
        let inherited = acl(&[]);
        // Deny execute to Anonymous Logon without depending on the test user's elevation.
        acl(&["/deny", "*S-1-5-7:(X)"]);
        let explicit = acl(&[]);
        assert_ne!(explicit, inherited);
        assert_eq!(f.value(&args)["indexed"], 1);
        assert!(acl(&[]) == explicit, "catalog DACL changed");

        let writable = fs::metadata(&path).unwrap().permissions();
        let mut readonly = writable.clone();
        readonly.set_readonly(true);
        fs::set_permissions(&path, readonly).unwrap();
        let before = fs::read(&path).unwrap();
        let error = f.value(&args);
        fs::set_permissions(&path, writable).unwrap();
        assert_eq!(error["error"]["code"], "denied", "{error}");
        assert_eq!(fs::read(&path).unwrap(), before);
    }
    assert_ne!(fs::read(path).unwrap(), original);
}

fn atomic_index_replace() {
    let f = Fixture::new();
    let mut s = Session::start(&f, &initial(&f));
    let before = s.list();
    let mut manifest = catalog(&f, &[tool("next", "updated")]);
    manifest["servers"]["a"]
        .as_object_mut()
        .unwrap()
        .remove("tools");
    f.file("manifest.json", manifest.to_string());
    let args = ["index", "--replace", "manifest.json", CATALOG];
    assert_eq!(
        f.value(&["index", "manifest.json", CATALOG])["error"]["code"],
        "conflict"
    );
    for cmd in [
        "switch", "setup", "mcp", "rpc", "call", "read", "help", "version",
    ] {
        let err = f.value(&[cmd, "--replace"]);
        assert_eq!(err["error"]["code"], "invalid_argument", "{cmd}");
        assert_eq!(err["error"]["message"], "--replace is for index only");
    }
    f.file("target.json", "untouched");
    let mut denied = vec!["workspace"];
    if link_catalog(&f, "link.json") {
        denied.push("link.json");
    }
    for path in denied {
        let err = f.value(&["index", "manifest.json", path, "--replace"]);
        assert_eq!(err["error"]["code"], "denied");
        assert_eq!(
            err["error"]["message"],
            "Refusing to replace a non-regular file or link"
        );
    }
    assert_eq!(
        fs::read_to_string(f.0.path().join("target.json")).unwrap(),
        "untouched"
    );
    assert_eq!(trace(&f), "");
    let original = fs::read(f.0.path().join(CATALOG)).unwrap();
    // Peer still advertises only echo. Failed indexing must leave the file intact.
    assert_eq!(f.value(&args)["ok"], false);
    assert_eq!(fs::read(f.0.path().join(CATALOG)).unwrap(), original);
    assert_eq!(s.list(), before);
    f.file(
        "a.json",
        json!({"tools":[tool("next","updated")]}).to_string(),
    );
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::{FILE_SHARE_READ, FILE_SHARE_WRITE};
        // Readers can still poll, but this handle denies replacement until dropped.
        let guard = fs::OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .open(f.0.path().join(CATALOG))
            .unwrap();
        let error = f.value(&args);
        assert!(
            matches!(error["error"]["code"].as_str(), Some("denied" | "conflict")),
            "{error}"
        );
        assert_eq!(fs::read(f.0.path().join(CATALOG)).unwrap(), original);
        assert_eq!(s.list(), before);
        drop(guard);
    }
    assert_eq!(f.value(&args)["indexed"], 1);
    s.changed();
    assert!(s.list().to_string().contains("a__next"));
    assert!(s.pid("a__next") > 0);
    assert_eq!(
        f.value(&["index", "manifest.json", CATALOG, "--replace"])["indexed"],
        1
    );
    assert!(s.list().to_string().contains("a__next"));
}

fn rejection_diagnostics_and_recovery() {
    let f = Fixture::new();
    let mut active = initial(&f);
    f.file("bundle.cjs", "");
    active["servers"]["a"]["args"] = json!([f.0.path().join("bundle.cjs"), "mcp"]);
    active["servers"]["a"]["node_bundle_sha256"] = json!("a".repeat(64));
    let mut s = Session::start(&f, &active);
    let before = s.list();
    let mut added = active.clone();
    added["servers"]["b"] = server(&f, "b", &[tool("other", "added")]);
    let mut removed = active.clone();
    removed["servers"] = json!({});
    let mut changed = active.clone();
    changed["servers"]["a"]["command"] = json!(bin());
    let mut stripped = active.clone();
    stripped["servers"]["a"]
        .as_object_mut()
        .unwrap()
        .remove("node_bundle_sha256");
    let mut extras = active.clone();
    extras["servers"]["a"]["extras"] = json!(true);
    let log = || fs::read_to_string(f.0.path().join("stderr")).unwrap();
    for (bad, reason) in [
        (
            &added,
            "Server b was added. Restart the session to add or remove servers",
        ),
        (
            &removed,
            "Server a was removed. Restart the session to add or remove servers",
        ),
        (
            &changed,
            "Server a changed pinned command. Restart the session",
        ),
        (
            &stripped,
            "Server a removed pinned node_bundle_sha256. Restart the session",
        ),
        (
            &extras,
            "Server a changed offered prompts or resources. Restart the session",
        ),
    ] {
        replace(&f, bad.to_string());
        for _ in 0..3 {
            assert_eq!(s.list(), before);
        }
        assert_eq!(log().matches(reason).count(), 1, "{}", log());
    }
    replace(&f, active.to_string());
    assert_eq!(s.list(), before);
    assert_eq!(log().matches("changed offered").count(), 1);
    replace(&f, extras.to_string());
    assert_eq!(s.list(), before);
    assert_eq!(log().matches("changed offered").count(), 2);
    active["servers"]["a"]["tools"]["echo"]["description"] = json!("recovered");
    publish(&f, &active);
    s.changed();
    assert!(s.list().to_string().contains("recovered"));
    assert_eq!(trace(&f), "");
}

fn timing_only_update() {
    let f = Fixture::new();
    let mut config = initial(&f);
    config["servers"]["a"]["tools"]["echo"]["inputSchema"]["properties"] =
        json!({"x":{"type":"string"}});
    let mut s = Session::start(&f, &config);
    let before = s.list();
    let mut pid = s.pid("a__echo");
    for field in ["idle_ms", "timeout_ms"] {
        config["servers"]["a"][field] = json!(5000);
        publish(&f, &config);
        assert_eq!(s.list(), before);
        assert_eq!(s.call("a__echo", json!({"x":1}))["isError"], false);
        let next = s.pid("a__echo");
        assert_ne!(pid, next);
        pid = next;
    }
    wait_stops(&f, 2);
    assert_eq!(trace(&f).matches("stop").count(), 2);
}

fn refresh_guidance() {
    for full in [false, true] {
        let f = Fixture::new();
        let mut flags = vec!["--hot-swap"];
        let guidance = if full {
            flags.push("--full");
            "Refresh with tools/list."
        } else {
            "Refresh with tools/list or bloody_tools_help."
        };
        let mut s = Session::open(&f, &initial(&f), &flags);
        s.ready();
        let mut next = tool("next", "updated");
        next["inputSchema"]["required"] = json!(["x"]);
        publish(&f, &catalog(&f, &[next]));
        s.changed();
        let err = mismatch(s.call("a__next", json!({})), "a__next", 2);
        let removed = s.request("tools/call", json!({"name":"a__echo"}));
        assert_eq!(removed["error"]["code"], -32602);
        for message in [&err["message"], &removed["error"]["message"]] {
            let message = message.as_str().unwrap();
            assert!(message.ends_with(guidance), "{message}");
            assert_eq!(message.contains("bloody_tools_help"), !full);
        }
        assert_eq!(trace(&f), "");
    }
}

fn schema_mismatch_details() {
    let f = Fixture::new();
    let mut echo = tool("echo", "details");
    echo["inputSchema"] = json!({"type":"object","additionalProperties":false,
        "properties":{"x":{"type":["string","null"]},"mode":{"const":"safe"},"n":{"enum":[1,2]}}});
    let mut s = Session::start(&f, &initial(&f));
    publish(&f, &catalog(&f, &[echo]));
    s.changed();
    for (args, message) in [
        (
            json!({"old":true}),
            "Unexpected argument old in closed object",
        ),
        (
            json!({"x":42}),
            "Argument x expects string | null, got integer",
        ),
        (
            json!({"mode":"other"}),
            "Argument mode does not match the required const value",
        ),
        (
            json!({"n":3}),
            "Argument n is not one of the allowed enum values",
        ),
    ] {
        let err = mismatch(s.call("a__echo", args), "a__echo", 2);
        assert!(
            err["message"].as_str().unwrap().starts_with(message),
            "{err}"
        );
    }
    assert_eq!(trace(&f), "");
}

fn non_regular_catalog_recovery() {
    let f = Fixture::new();
    let mut s = Session::start(&f, &initial(&f));
    let path = f.0.path().join(CATALOG);
    let before = s.list();
    fs::rename(&path, f.0.path().join("old.json")).unwrap();
    fs::create_dir(&path).unwrap();
    assert_eq!(s.list(), before);
    fs::remove_dir(&path).unwrap();
    publish(&f, &catalog(&f, &[tool("second", "after directory")]));
    s.changed();
    let second = s.list();
    assert!(second.to_string().contains("a__second"));
    fs::rename(&path, f.0.path().join("held.json")).unwrap();
    f.file("target.json", initial(&f).to_string());
    if link_catalog(&f, CATALOG) {
        assert_eq!(s.list(), second);
        fs::remove_file(&path).unwrap();
    }
    publish(&f, &catalog(&f, &[tool("third", "after link")]));
    s.changed();
    assert!(s.list().to_string().contains("a__third"));
    assert_eq!(trace(&f), "");
}

fn coalesced_until_ready() {
    let f = Fixture::new();
    let a = initial(&f);
    let b = catalog(&f, &[tool("echo", "revised")]);
    let mut s = Session::open(&f, &a, &["--hot-swap"]);
    let final_catalog = catalog(&f, &[tool("echo", "final")]);
    for next in [&b, &a] {
        publish(&f, next);
        // Force a poll during initialization. The request must still fail
        // with "initialize first", without a notification ahead of it.
        assert_eq!(s.request("tools/list", json!({}))["error"]["code"], -32002);
    }
    publish(&f, &final_catalog);
    s.ready();
    s.changed();
    assert!(s.list().to_string().contains("final"));
    for next in [&b, &a] {
        publish(&f, next);
        s.changed();
    }
    for _ in 0..24 {
        s.begin("ping", json!({}));
    }
    for id in s.id - 23..=s.id {
        assert_eq!(s.frame()["id"], id);
    }
}

fn in_flight_call() {
    let f = Fixture::new();
    let mut s = Session::start(&f, &catalog(&f, &[tool("slow", "wait")]));
    let id = s.begin(
        "tools/call",
        json!({"name":"a__slow","arguments":{"text":"pinned"}}),
    );
    let deadline = Instant::now() + TIMEOUT;
    while !trace(&f).contains("slow\n") {
        assert!(Instant::now() < deadline, "peer did not receive the call");
        thread::sleep(Duration::from_millis(10));
    }
    publish(&f, &initial(&f));
    let queued = s.begin("tools/list", json!({}));
    assert!(matches!(
        s.frames.recv_timeout(Duration::from_millis(250)),
        Err(mpsc::RecvTimeoutError::Timeout)
    ));
    f.file("release", "");
    let reply = s.frame();
    assert_eq!(reply["id"], id);
    assert_eq!(reply["result"]["content"][0]["text"], "pinned");
    s.changed();
    let reply = s.frame();
    assert_eq!(reply["id"], queued);
    assert!(reply["result"]["tools"].to_string().contains("a__echo"));
    wait_stops(&f, 1);
    assert_eq!(trace(&f), "start\nslow\nstop\n");
}

fn mismatch(result: Value, name: &str, generation: u64) -> Value {
    assert_eq!(result["isError"], true, "{result}");
    let error = content(&result);
    assert_eq!(error["code"], "schema_mismatch", "{error}");
    assert_eq!(error["tool"], name);
    assert_eq!(error["generation"], generation);
    error
}

fn startup_argument_coercion() {
    let f = Fixture::new();
    let mut echo = tool("echo", "original");
    echo["inputSchema"]["properties"] = json!({"n":{"type":"integer"}});
    let mut config = catalog(&f, &[echo]);
    let mut s = Session::start(&f, &config);
    let args = json!({"n":"5"});
    assert_eq!(s.call("a__echo", args.clone())["isError"], false);
    assert_eq!(trace(&f), "start\necho\n");

    config["servers"]["a"]["tools"]["echo"]["inputSchema"]["required"] = json!(["n"]);
    publish(&f, &config);
    s.changed();
    wait_stops(&f, 1);
    mismatch(s.call("a__echo", args.clone()), "a__echo", 2);
    config["max_live"] = json!(2);
    publish(&f, &config);
    s.list();
    mismatch(s.call("a__echo", args), "a__echo", 3);
    assert_eq!(trace(&f), "start\necho\nstop\n");
}

fn schema_preflight() {
    let f = Fixture::new();
    let mut s = Session::start(&f, &initial(&f));
    let mut updated = tool("echo", "revised");
    let schema = json!({"type":"object","required":["payload"],"additionalProperties":false,
        "properties":{
            "payload":{"type":["string","null"]},
            "n":{"type":"integer"},
            "x":{"anyOf":[{"type":"boolean"},{"type":"array"}]},
            "ref":{"$ref":"#/$defs/value"}
        },"$defs":{"value":{"type":"string"}}});
    updated["inputSchema"] = schema.clone();
    let mut big = tool("large", "large");
    let mut input = json!({"type":"object","required":["x"],"description":""});
    let padding = 16 * 1024 - input.to_string().len();
    input["description"] = "x".repeat(padding).into();
    big["inputSchema"] = input;
    let mut larger = big.clone();
    larger["name"] = "larger".into();
    larger["inputSchema"]["description"] = "x".repeat(padding + 1).into();
    publish(&f, &catalog(&f, &[updated, big, larger]));
    s.changed();
    for args in [
        json!({"text":"old"}),
        json!({"payload":1}),
        json!({"payload":null,"other":1}),
    ] {
        let err = mismatch(s.call("a__echo", args), "a__echo", 2);
        assert_eq!(err["current_schema"], schema);
    }
    let err = mismatch(s.call("a__large", json!({})), "a__large", 2);
    assert_eq!(err["current_schema"].to_string().len(), 16 * 1024);
    let err = mismatch(s.call("a__larger", json!({})), "a__larger", 2);
    assert!(err.get("current_schema").is_none());
    assert!(
        err["message"]
            .as_str()
            .unwrap()
            .contains("bloody_tools_help")
    );
    assert_eq!(trace(&f), "");
    let result = s.call(
        "a__echo",
        json!({"payload":null,"n":1.0,"x":false,"ref":"ok"}),
    );
    assert_eq!(result["isError"], false, "{result}");
    mismatch(s.call("a__echo", json!({})), "a__echo", 2);
    assert_eq!(trace(&f), "start\necho\n");

    // Three disjoint sets let the oldest removals age out of the 256-name history.
    for group in 0..3 {
        let tools: Vec<_> = (0..128)
            .map(|i| tool(&format!("g{group}_{i}"), "temp"))
            .collect();
        publish(&f, &catalog(&f, &tools));
        s.changed();
    }
    for (name, tracked) in [("a__echo", false), ("a__g0_0", true), ("a__g1_127", true)] {
        let reply = s.request("tools/call", json!({"name":name}));
        assert_eq!(reply["error"]["code"], -32602);
        assert_eq!(
            reply["error"]["message"]
                .as_str()
                .unwrap()
                .contains("generation"),
            tracked
        );
    }
    assert_eq!(trace(&f).matches("start").count(), 1);
}

fn rejected_edits() {
    let f = Fixture::new();
    let mut a = initial(&f);
    f.file("workspace/file", "");
    f.file("workspace/catalog.json", a.to_string());
    let denied = f.value(&[
        "mcp",
        "--hot-swap",
        "--catalog",
        "workspace/catalog.json",
        "--root",
        "workspace",
    ]);
    assert_eq!(denied["error"]["code"], "denied");
    let mut unsafe_start = a.clone();
    unsafe_start["servers"]["a"]["cwd"] = json!(f.0.path().join("workspace"));
    publish(&f, &unsafe_start);
    let denied = f.value(&[
        "mcp",
        "--hot-swap",
        "--catalog",
        CATALOG,
        "--root",
        "workspace",
    ]);
    assert_eq!(denied["error"]["code"], "denied");
    assert!(
        f.run(&["mcp", "--catalog", CATALOG, "--root", "workspace"], b"")
            .status
            .success()
    );
    a["servers"]["a"]["extras"] = true.into();
    a["servers"]["a"]["offered"] = json!({"prompts":{"p":{"name":"p","description":"v1"}},
        "resources":{"docs://r":{"uri":"docs://r","name":"r"}}});
    let mut s = Session::start(&f, &a);
    let before = s.list();
    replace(&f, b"{");
    assert_eq!(s.list(), before);
    assert_eq!(s.list(), before);
    replace(&f, vec![b' '; 512 * 1024 + 1]);
    assert_eq!(s.list(), before);
    let log = || fs::read_to_string(f.0.path().join("stderr")).unwrap();
    assert_eq!(log().matches("Invalid manifest").count(), 1);
    assert_eq!(log().matches("Input exceeds 524288 bytes").count(), 1);
    let path = f.0.path().join(CATALOG);
    fs::rename(&path, f.0.path().join("held.json")).unwrap();
    let missing = fs::File::open(&path).unwrap_err().to_string();
    assert_eq!(s.list(), before);
    assert!(!log().contains(&missing), "{}", log());
    assert_eq!(s.list(), before);
    assert_eq!(log().matches(&missing).count(), 1, "{}", log());
    assert_eq!(s.list(), before);
    assert_eq!(log().matches(&missing).count(), 1, "{}", log());
    fs::rename(f.0.path().join("held.json"), f.0.path().join(CATALOG)).unwrap();
    assert_eq!(s.list(), before);
    let mut b = a.clone();
    b["servers"]["a"]["tools"]["echo"]["description"] = "revised".into();
    let excess: Vec<_> = (0..129).map(|i| tool(&format!("t{i}"), "temp")).collect();
    let mut oversized = b.clone();
    let server_with_excess = server(&f, "a", &excess);
    for key in ["tools", "allow"] {
        oversized["servers"]["a"][key] = server_with_excess[key].clone();
    }
    replace(&f, oversized.to_string());
    assert_eq!(s.list(), before);
    for (field, value) in [
        ("command", json!(f.0.path().join("workspace/tool.exe"))),
        ("command", json!(bin())),
        ("args", json!(["--peer", "b"])),
        ("pass_env", json!(["EXTRA"])),
        ("cwd", json!(f.0.path().join("workspace"))),
        ("cwd", json!(null)),
        ("node_compile_cache", json!(f.0.path())),
        ("server_name", json!("another-peer")),
        ("offered", json!({})),
        ("allow", json!(["wrong"])),
    ] {
        let mut rejected = b.clone();
        rejected["servers"]["a"][field] = value;
        replace(&f, rejected.to_string());
        assert_eq!(s.list(), before, "{field}");
    }
    let mut extra = b.clone();
    extra["servers"]["a"]["offered"]["prompts"]["p"]["description"] = "v2".into();
    replace(&f, extra.to_string());
    assert_eq!(s.list(), before);
    let mut added = b.clone();
    added["servers"]["new"] = server(&f, "new", &[tool("echo", "new")]);
    replace(&f, added.to_string());
    assert_eq!(s.list(), before);
    let mut renamed = b.clone();
    renamed["servers"]["new"] = renamed["servers"]
        .as_object_mut()
        .unwrap()
        .remove("a")
        .unwrap();
    replace(&f, renamed.to_string());
    assert_eq!(s.list(), before);
    assert_eq!(trace(&f), "");
    publish(&f, &b);
    s.changed();
    assert!(s.list().to_string().contains("revised"));
    assert!(s.pid("a__echo") > 0);
    drop(s);

    // The pinned paths can become invalid independently of the catalog.
    let f = Fixture::new();
    let mut config = initial(&f);
    let cwd = f.0.path().join("backend");
    let held = f.0.path().join("unavailable");
    fs::create_dir(&cwd).unwrap();
    config["servers"]["a"]["cwd"] = json!(cwd);
    let mut s = Session::start(&f, &config);
    let before = s.list();
    fs::rename(&cwd, &held).unwrap();
    config["servers"]["a"]["tools"]["echo"]["description"] = "recovered".into();
    publish(&f, &config);
    assert_eq!(s.list(), before);
    fs::rename(&held, &cwd).unwrap();
    s.changed();
    assert!(s.list().to_string().contains("recovered"));
    drop(s);

    // A missing compile cache is a recoverable catalog error, even at the same digest.
    let f = Fixture::new();
    let cache = f.0.path().join("node-cache");
    fs::create_dir(&cache).unwrap();
    let mut config = initial(&f);
    config["servers"]["a"]["node_compile_cache"] = json!(cache);
    let mut s = Session::start(&f, &config);
    let before = s.list();
    fs::remove_dir(&cache).unwrap();
    config["servers"]["a"]["tools"]["echo"]["description"] = json!("cache recovered");
    publish(&f, &config);
    for _ in 0..3 {
        assert_eq!(s.list(), before);
    }
    let log = fs::read_to_string(f.0.path().join("stderr")).unwrap();
    assert_eq!(log.matches("node_compile_cache").count(), 1, "{log}");
    fs::create_dir(&cache).unwrap();
    s.changed();
    assert!(s.list().to_string().contains("cache recovered"));
    drop(s);

    // Pinning prevents removing node_bundle_sha256 while allowing digest rotation.
    let f = Fixture::new();
    let script = f.0.path().join("bundle.cjs");
    f.file("bundle.cjs", "");
    let mut bundled = initial(&f);
    bundled["servers"]["a"]["args"] = json!([script, "mcp"]);
    bundled["servers"]["a"]["node_bundle_sha256"] = json!("a".repeat(64));
    let mut s = Session::start(&f, &bundled);
    let before = s.list();
    let mut stripped = bundled.clone();
    stripped["servers"]["a"]
        .as_object_mut()
        .unwrap()
        .remove("node_bundle_sha256");
    stripped["servers"]["a"]["tools"]["echo"]["description"] = "unverified".into();
    replace(&f, stripped.to_string());
    assert_eq!(s.list(), before);
    let mut rotated = bundled.clone();
    rotated["servers"]["a"]["node_bundle_sha256"] = json!("b".repeat(64));
    rotated["servers"]["a"]["tools"]["echo"]["description"] = "rotated".into();
    replace(&f, rotated.to_string());
    s.changed();
    assert!(s.list().to_string().contains("rotated"));
    drop(s);

    // Closed stderr must not abort a session when a reload is rejected.
    let f = Fixture::new();
    f.file("workspace/file", "");
    f.file("mode", "hot-swap");
    publish(&f, &initial(&f));
    let mut child = Command::new(bin())
        .current_dir(f.0.path())
        .args([
            "mcp",
            "--root",
            "workspace",
            "--catalog",
            CATALOG,
            "--hot-swap",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    drop(child.stderr.take());
    let stdout = child.stdout.take().unwrap();
    let (tx, frames) = mpsc::channel();
    thread::spawn(move || {
        for line in BufReader::new(stdout).lines() {
            if tx.send(line.unwrap()).is_err() {
                return;
            }
        }
    });
    let mut s = Session {
        child,
        frames,
        id: 0,
    };
    let _ = s.request("initialize", json!({"protocolVersion":"2025-11-25"}));
    s.ready();
    let before = s.list();
    replace(&f, b"{");
    assert_eq!(s.list(), before);
    drop(s);

    // Windows sharing violations on catalog.json keep last-known-good and recover.
    #[cfg(windows)]
    {
        use std::io::Seek;
        use std::os::windows::fs::OpenOptionsExt;
        let f = Fixture::new();
        let mut s = Session::start(&f, &initial(&f));
        let before = s.list();
        let locked = catalog(&f, &[tool("echo", "locked-edit")]);
        let path = f.0.path().join(CATALOG);
        let mut guard = (0..20)
            .find_map(|_| {
                match fs::OpenOptions::new()
                    .read(true)
                    .write(true)
                    .share_mode(0)
                    .open(&path)
                {
                    Ok(file) => Some(file),
                    Err(_) => {
                        thread::sleep(Duration::from_millis(10));
                        None
                    }
                }
            })
            .expect("open catalog exclusively");
        guard.set_len(0).unwrap();
        guard.rewind().unwrap();
        guard.write_all(locked.to_string().as_bytes()).unwrap();
        guard.flush().unwrap();
        assert_eq!(s.list(), before);
        assert_eq!(s.list(), before);
        drop(guard);
        s.changed();
        assert!(s.list().to_string().contains("locked-edit"));
    }
}

fn retention() {
    let f = Fixture::new();
    let mut config = initial(&f);
    config["max_live"] = 2.into();
    config["servers"]["b"] = server(&f, "b", &[tool("echo", "second")]);
    let mut s = Session::start(&f, &config);
    let a = s.pid("a__echo");
    let b = s.pid("b__echo");
    config["servers"]["b"]["tools"]["echo"]["description"] = "changed".into();
    publish(&f, &config);
    s.changed();
    wait_stops(&f, 1);
    assert_eq!(trace(&f).matches("stop").count(), 1);
    assert_eq!(s.pid("a__echo"), a);
    let new_b = s.pid("b__echo");
    assert_ne!(new_b, b);
    let before = s.list();
    config["max_live"] = 1.into();
    publish(&f, &config);
    assert_eq!(s.list(), before);
    assert_eq!(s.pid("b__echo"), new_b);
    wait_stops(&f, 2);
    assert_eq!(trace(&f).matches("stop").count(), 2);
    assert_ne!(s.pid("a__echo"), a);
    drop(s);

    // When the most recently used peer has already idled out, keep the older live one.
    let f = Fixture::new();
    let mut config = initial(&f);
    config["max_live"] = json!(2);
    config["servers"]["b"] = server(&f, "b", &[tool("echo", "second")]);
    config["servers"]["b"]["idle_ms"] = json!(50);
    let mut s = Session::start(&f, &config);
    let before = s.list();
    let warm = s.pid("a__echo");
    s.pid("b__echo");
    wait_stops(&f, 1);
    config["max_live"] = json!(1);
    publish(&f, &config);
    assert_eq!(s.list(), before);
    assert_eq!(s.pid("a__echo"), warm);
}

fn gateway_discovery() {
    let f = Fixture::new();
    let mut config = catalog(
        &f,
        &[
            tool("tool_search", "search"),
            tool("tool_describe", "describe"),
            tool("tool_call", "call"),
        ],
    );
    let gateway = &mut config["servers"]["a"];
    gateway["server_name"] = "t3-tool-gateway".into();
    gateway["cache_gateway"] = true.into();
    gateway["actions"] = json!({"probe":{"id":"probe","risk":"read-only","summary":"oldsummary",
        "inputSchema":{"type":"object","required":["text"],"properties":{"text":{"type":"string"}}}}});
    let mut s = Session::start(&f, &config);
    let before = s.list();
    assert!(s.help(json!({})).to_string().contains("oldsummary"));
    config["servers"]["a"]["actions"]["probe"]["summary"] = "newsummary".into();
    publish(&f, &config);
    assert_eq!(s.list(), before);
    let results = s.help(json!({"query":"newsummary"}));
    assert!(results.to_string().contains("a__probe"), "{results}");
    assert!(
        !s.help(json!({"query":"oldsummary"}))
            .to_string()
            .contains("a__probe")
    );
    assert_eq!(
        s.request("tools/call", json!({"name":"a__probe"}))["error"]["code"],
        -32602
    );
    drop(s);
    let mut s = Session::open(&f, &config, &["--hot-swap", "--full"]);
    s.ready();
    assert!(s.list().to_string().contains("a__probe"));
    config["servers"]["a"]["actions"]["probe"]["summary"] = "changed".into();
    publish(&f, &config);
    s.changed();
    for args in [json!({}), json!({"reason":"test","args":{"text":false}})] {
        let err = mismatch(s.call("a__probe", args), "a__probe", 2);
        assert_eq!(
            err["current_schema"]["properties"]["args"]["required"],
            json!(["text"])
        );
    }
    config["servers"]["a"]["actions"]["probe"]["inputSchema"]["allOf"] = json!([{}]);
    publish(&f, &config);
    s.changed();
    mismatch(
        s.call("a__probe", json!({"reason":"test","args":false})),
        "a__probe",
        3,
    );
    assert_eq!(trace(&f), "");
}

fn broken_pipe() {
    let f = Fixture::new();
    let mut child = spawn(&f, &initial(&f), &["--hot-swap"]);
    drop(child.stdout.take());
    let mut input = child.stdin.take().unwrap();
    writeln!(input, "{}", json!({"jsonrpc":"2.0","id":1,"method":"ping"})).unwrap();
    let status = wait(&mut child);
    assert!(matches!(status.code(), Some(0 | 2)), "{status}");
    drop(input);
}

fn main() {
    if std::env::args().nth(1).as_deref() == Some("--peer") {
        return fixture::peer();
    }
    for test in [
        flag_off,
        same_stamp_edit,
        pre_initialize_edit,
        index_preserves_manifest,
        index_preserves_permissions,
        atomic_index_replace,
        rejection_diagnostics_and_recovery,
        timing_only_update,
        refresh_guidance,
        schema_mismatch_details,
        non_regular_catalog_recovery,
        cli_validation,
        live_changes,
        coalesced_until_ready,
        in_flight_call,
        startup_argument_coercion,
        schema_preflight,
        rejected_edits,
        retention,
        gateway_discovery,
        broken_pipe,
    ] {
        test();
    }
    println!("hot_swap: 21 scenarios passed");
}
