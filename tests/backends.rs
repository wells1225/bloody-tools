#[path = "support/blood.rs"]
mod blood;
#[path = "support/browser.rs"]
mod browser;
#[path = "support/gateway.rs"]
mod gateway;
mod support;
use serde_json::{Value, json};
use std::fs::{self, OpenOptions};
use std::io::{self, BufRead, BufReader, Write};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};
use support::{Fixture, bin};

#[cfg(windows)]
fn hidden_console_with(pid: u32) -> bool {
    use windows_sys::Win32::{
        System::Console::{GetConsoleProcessList, GetConsoleWindow},
        UI::WindowsAndMessaging::IsWindowVisible,
    };
    let mut ids = [0; 8];
    unsafe {
        let count = GetConsoleProcessList(ids.as_mut_ptr(), ids.len() as u32) as usize;
        let window = GetConsoleWindow();
        count <= ids.len()
            && ids[..count].contains(&pid)
            && (window.is_null() || IsWindowVisible(window) == 0)
    }
}

fn event(s: &str) {
    writeln!(
        OpenOptions::new()
            .create(true)
            .append(true)
            .open("events")
            .unwrap(),
        "{s}"
    )
    .unwrap();
}

fn peer() {
    event("start");
    let mode = fs::read_to_string("mode").unwrap_or_default();
    #[cfg(windows)]
    if let Some(pid) = mode.strip_prefix("share:") {
        assert!(hidden_console_with(pid.parse().unwrap()));
        event("shared");
    }
    let repo = if std::env::args().nth(1).as_deref() == Some("mcp") {
        let args = std::env::args().skip(2).collect::<Vec<_>>();
        assert_eq!(args.len(), 2);
        assert_eq!(args[0], "--repo");
        Some(args[1].clone())
    } else {
        None
    };
    for input in io::stdin().lock().lines() {
        let message: Value = serde_json::from_str(&input.unwrap()).unwrap();
        let id = &message["id"];
        let result = match message["method"].as_str().unwrap() {
            "initialize" => json!({"protocolVersion":"2024-11-05","capabilities":{"tools":{}},
                "serverInfo":{"name":if repo.is_some(){"repo-warden"}else if mode=="wrong"{"different"}else{"test-peer"},"version":"1.2"}}),
            "notifications/initialized" => continue,
            "tools/list" if mode == "heavy-pages" || mode == "large-pages" => {
                let page = message["params"]["cursor"]
                    .as_str()
                    .unwrap_or("1")
                    .parse::<usize>()
                    .unwrap();
                event(&format!("page {page}"));
                let mut schema = json!({"type":"object"});
                if mode == "heavy-pages" {
                    schema["examples"] = Value::Array(vec![json!({"n":1}); 4000]);
                } else {
                    schema["description"] = "x".repeat(280_000).into();
                }
                let name = ["echo", "deny", "hang"][page - 1];
                let mut reply = json!({"tools":[{"name":name,"inputSchema":schema}]});
                if page < 3 {
                    reply["nextCursor"] = (page + 1).to_string().into();
                }
                reply
            }
            "tools/list" if message["params"].get("cursor").is_none() => json!({"tools":[
                {"name":"echo","inputSchema":{"type":"object","properties":{"text":{"type":"string"}}},
                    "description":if mode=="changed"{"A new contract"}else{"Echo the input"}},
                {"name":"unlisted","inputSchema":{"type":"object"}}],"nextCursor":"2"}),
            "tools/list" => {
                assert_eq!(message["params"]["cursor"], "2");
                json!({"tools":[{"name":"deny","inputSchema":{"type":"object"}},
                    {"name":"hang","inputSchema":{"type":"object"}}]})
            }
            "tools/call" => {
                let name = message["params"]["name"].as_str().unwrap();
                event(name);
                match mode.as_str() {
                    "heavy-reply" => {
                        println!(
                            r#"{{"jsonrpc":"2.0","id":{id},"result":{{"content":[],"structuredContent":{{"items":[{}0]}}}}}}"#,
                            r#"{"n":1},"#.repeat(12_000)
                        );
                        continue;
                    }
                    "oversize" => {
                        println!("{}", "x".repeat(1024 * 1024 + 10));
                        continue;
                    }
                    "exit" => return,
                    "changed-after" => {
                        println!(
                            "{}",
                            json!({"jsonrpc":"2.0","method":"notifications/tools/list_changed"})
                        );
                        continue;
                    }
                    "wrong-id" => {
                        println!("{}", json!({"jsonrpc":"2.0","id":222,"result":{}}));
                        continue;
                    }
                    _ => {}
                }
                if name == "hang" {
                    let mut cmd = Command::new(std::env::current_exe().unwrap());
                    cmd.arg("--helper")
                        .stdin(Stdio::null())
                        .stdout(Stdio::null())
                        .stderr(Stdio::null());
                    #[cfg(windows)]
                    {
                        let pid = std::process::id();
                        if !hidden_console_with(pid) {
                            event("no hidden console to inherit");
                            return;
                        }
                        cmd.arg(pid.to_string());
                    }
                    let mut helper = cmd.spawn().unwrap();
                    let _ = helper.wait();
                }
                let value = if name == "deny" {
                    "approval required"
                } else {
                    message["params"]["arguments"]["text"]
                        .as_str()
                        .unwrap_or("ok")
                };
                json!({"content":[{"type":"text","text":value}],"isError":name=="deny",
                    "structuredContent":{"pid":std::process::id(),"repo":repo,
                    "nodeCache":std::env::var("NODE_COMPILE_CACHE").ok(),
                    "privateInherited":std::env::var_os("BRISK_PRIVATE_MARKER_TEST").is_some()}})
            }
            _ => panic!("Unexpected message"),
        };
        println!("{}", json!({"jsonrpc":"2.0","id":id,"result":result}));
    }
    if mode == "slow-exit" {
        event("closing");
        std::thread::sleep(Duration::from_secs(8));
    }
    if mode == "flush-cache"
        && let Some(path) = std::env::var_os("NODE_COMPILE_CACHE")
    {
        std::thread::sleep(Duration::from_millis(300));
        fs::write(std::path::Path::new(&path).join("marker"), "complete").unwrap();
    }
    event("stop");
}

fn trace(f: &Fixture) -> String {
    fs::read_to_string(f.0.path().join("events")).unwrap_or_default()
}

fn profile(f: &Fixture) {
    let source = json!({"version":1,"servers":{"demo":{
        "server_name":"test-peer","command":std::env::current_exe().unwrap(),
        "args":["--peer"],"idle_ms":180,"timeout_ms":1200,"allow":["echo","deny","hang"]
    }}});
    f.file("servers.json", source.to_string());
    let o = f.run(&["index", "servers.json", "catalog.json"], b"");
    assert!(o.status.success(), "{o:?}");
    assert_eq!(trace(f), "start\nstop\n");
    assert!(
        !f.run(&["index", "servers.json", "catalog.json"], b"")
            .status
            .success()
    );
    f.file("events", "");
}

fn frames(out: &[u8]) -> Vec<Value> {
    std::str::from_utf8(out)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

fn cached_discovery(f: &Fixture) {
    let summary = f.run(&["--catalog", "catalog.json", "tools", "echo"], b"");
    assert!(summary.status.success());
    let inline = f.run(&["tools", "echo", "--catalog=catalog.json"], b"");
    assert!(inline.status.success());
    assert_eq!(inline.stdout, summary.stdout);
    let summary = String::from_utf8(summary.stdout).unwrap();
    assert!(summary.contains("demo__echo"));
    assert!(!summary.contains("unlisted"));
    let init=br#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25"}}
{"jsonrpc":"2.0","method":"notifications/initialized"}
{"jsonrpc":"2.0","id":2,"method":"tools/list"}
{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"brisk_run","arguments":{"tool":"demo__echo"}}}
{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"demo__unlisted","arguments":{}}}
"#;
    let out = f.run(&["mcp", "--catalog", "catalog.json"], init);
    let rows = frames(&out.stdout);
    let tools = rows[1]["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 5);
    assert!(
        tools
            .iter()
            .any(|t| t["name"] == "demo__echo" && t["annotations"]["readOnlyHint"] == false)
    );
    assert!(rows[2].get("error").is_some());
    assert!(rows[3].get("error").is_some());
    assert!(trace(f).is_empty(), "Discovery launched the backend");
    let mut input = init.to_vec();
    input.extend_from_slice(br#"{"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"demo__deny","arguments":{}}}
"#);
    let rows = frames(&f.run(&["mcp", "--catalog", "catalog.json"], &input).stdout);
    assert_eq!(rows[4]["result"]["isError"], true);
    assert_eq!(rows[4]["result"]["content"][0]["text"], "approval required");
    assert_eq!(trace(f), "start\ndeny\nstop\n");
    let bom_reply = f.run(
        &["--catalog", "catalog.json", "demo__echo", "--stdin"],
        b"\xef\xbb\xbf{\"text\":\"accepted\"}",
    );
    assert!(bom_reply.status.success());
    assert_eq!(bom_reply.stdout, b"accepted\n");
    assert_eq!(
        f.value(&["rpc", "--allow-write", "--catalog", "catalog.json"])["error"]["code"],
        "denied"
    );
}

fn reuse_and_idle(f: &Fixture) {
    f.file("events", "");
    let mut child = Command::new(bin())
        .current_dir(f.0.path())
        .env("BRISK_PRIVATE_MARKER_TEST", "test")
        .args(["rpc", "--catalog", "catalog.json"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    let mut reader = BufReader::new(child.stdout.take().unwrap());
    let mut echo = |text: &str| {
        writeln!(
            input,
            "{}",
            json!({"tool":"demo__echo","args":{"text":text}})
        )
        .unwrap();
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        let obj: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(obj["ok"], true, "{obj}");
        assert_eq!(obj["data"]["content"][0]["text"], text);
        assert_eq!(obj["data"]["structuredContent"]["privateInherited"], false);
        obj["data"]["structuredContent"]["pid"].as_u64().unwrap()
    };
    let first = echo("a & b");
    assert_eq!(first, echo("another"));
    assert_eq!(trace(f), "start\necho\necho\n");
    let deadline = Instant::now() + Duration::from_secs(4);
    while !trace(f).ends_with("stop\n") {
        assert!(Instant::now() < deadline, "idle backend did not exit");
        std::thread::sleep(Duration::from_millis(20));
    }
    let _ = echo("fresh");
    drop(input);
    assert!(child.wait().unwrap().success());
    assert_eq!(trace(f), "start\necho\necho\nstop\nstart\necho\nstop\n");
}

fn failures(f: &Fixture) {
    for (mode, error, expected_calls) in [
        ("wrong", "backend_identity", 0),
        ("changed", "catalog_changed", 0),
        ("oversize", "limit", 1),
        ("heavy-reply", "limit", 1),
        ("exit", "backend", 1),
        ("wrong-id", "backend", 1),
        ("changed-after", "catalog_changed", 1),
    ] {
        f.file("events", "");
        f.file("mode", mode);
        let r = f.value(&["--catalog", "catalog.json", "demo__echo"]);
        assert_eq!(r["error"]["code"], error, "{mode}: {r}");
        assert_eq!(
            r["error"]["outcome_unknown"] == true,
            expected_calls > 0,
            "{r}"
        );
        assert_eq!(
            trace(f).lines().filter(|s| *s == "echo").count(),
            expected_calls
        );
    }
    f.file("mode", "");
    f.file("events", "");
    let start = Instant::now();
    let r = f.value(&["--catalog", "catalog.json", "demo__hang"]);
    assert_eq!(r["error"]["code"], "timeout", "{r} events: {}", trace(f));
    assert_eq!(r["error"]["outcome_unknown"], true);
    assert!(start.elapsed() < Duration::from_secs(5));
    assert_eq!(trace(f), "start\nhang\n");
    assert_helper_stopped(f);
    f.file(
        "bad.json",
        r#"{"version":1,"servers":{"a":{"server_name":"x","command":"relative","allow":["x"]}}}"#,
    );
    assert_eq!(
        f.value(&["index", "bad.json", "out.json"])["error"]["code"],
        "catalog"
    );
    assert!(!f.0.path().join("out.json").exists());
}

fn assert_helper_stopped(f: &Fixture) {
    let lock = fs::File::open(f.0.path().join("helper.lock")).unwrap();
    let deadline = Instant::now() + Duration::from_secs(2);
    while lock.try_lock().is_err() {
        assert!(
            Instant::now() < deadline,
            "Timed out backend left a helper alive"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn bounded_catalog() {
    let f = Fixture::new();
    profile(&f);
    for mode in ["heavy-pages", "large-pages"] {
        f.file("events", "");
        f.file("mode", mode);
        let reply = f.value(&["index", "servers.json", "other.json"]);
        assert_eq!(reply["error"]["code"], "limit", "{mode}: {reply}");
        assert_eq!(trace(&f), "start\npage 1\npage 2\nstop\n");
        assert!(!f.0.path().join("other.json").exists());
    }
    let mut catalog: Value =
        serde_json::from_slice(&fs::read(f.0.path().join("catalog.json")).unwrap()).unwrap();
    catalog["servers"]["demo"]["tools"]["echo"]["inputSchema"]["examples"] =
        Value::Array(vec![json!({"n":1}); 12_000]);
    f.file("dense.json", catalog.to_string());
    f.file("events", "");
    let reply = f.value(&["--catalog", "dense.json", "tools"]);
    assert_eq!(reply["error"]["code"], "limit", "{reply}");
    assert!(trace(&f).is_empty());
}

fn switching() {
    let f = Fixture::new();
    f.file("cache dir/marker", "");
    f.file("work/input", "");
    let cache = f.0.path().join("cache dir");
    let server = json!({
        "server_name":"test-peer","command":std::env::current_exe().unwrap(),
        "args":["--peer"],"allow":["echo"],"cwd":f.0.path()
    });
    let mut source = json!({"version":1,"servers":{"a":server,"b":server}});
    source["servers"]["a"]["node_compile_cache"] = json!(cache);
    f.file("source.json", source.to_string());
    f.file("mode", "flush-cache");
    assert_eq!(
        f.value(&["index", "source.json", "both.json"])["indexed"],
        2
    );
    assert_eq!(
        fs::read_to_string(cache.join("marker")).unwrap(),
        "complete"
    );
    f.file("mode", "");
    assert_eq!(trace(&f), "start\nstop\nstart\nstop\n");
    f.file("events", "");
    let command = [
        "rpc",
        "--root",
        "work",
        "--allow-write",
        "--catalog",
        "both.json",
    ];
    let calls = b"{\"tool\":\"a__echo\"}\n{\"tool\":\"b__echo\"}\n{\"tool\":\"a__echo\"}\n";
    let out = f.run(&command, calls);
    assert!(out.status.success(), "{out:?}");
    let replies = frames(&out.stdout);
    assert_eq!(replies.len(), 3);
    for (i, r) in replies.iter().enumerate() {
        assert_eq!(r["ok"], true, "{r}");
        let actual = &r["data"]["structuredContent"]["nodeCache"];
        if i == 1 {
            assert!(actual.is_null());
        } else {
            assert!(same_file::is_same_file(actual.as_str().unwrap(), &cache).unwrap());
        }
    }
    assert_eq!(trace(&f), "start\necho\nstop\n".repeat(3));
    f.file("events", "");
    f.file("mode", "slow-exit");
    let start = Instant::now();
    let out = f.run(&command, calls);
    assert!(
        start.elapsed() < Duration::from_secs(6),
        "waiting for uncooperative peer"
    );
    assert!(out.status.success(), "{out:?}");
    assert_eq!(trace(&f), "start\necho\nclosing\n".repeat(3));
    f.file("events", "");
    let mut saved: Value =
        serde_json::from_slice(&fs::read(f.0.path().join("both.json")).unwrap()).unwrap();
    saved["servers"]["a"]["node_compile_cache"] = json!(f.0.path().join("work"));
    f.file("both.json", saved.to_string());
    assert_eq!(f.value(&command)["error"]["code"], "denied");
    for path in [
        json!("relative"),
        json!(f.0.path().join("missing")),
        json!(cache.join("marker")),
    ] {
        source["servers"]["a"]["node_compile_cache"] = path;
        f.file("source.json", source.to_string());
        assert_eq!(
            f.value(&["index", "source.json", "bad.json"])["error"]["code"],
            "catalog"
        );
    }
    source["servers"]["a"]["node_compile_cache"] = json!(cache);
    source["servers"]["a"]["pass_env"] = json!(["NODE_COMPILE_CACHE"]);
    f.file("source.json", source.to_string());
    assert_eq!(
        f.value(&["index", "source.json", "bad.json"])["error"]["code"],
        "catalog"
    );
    assert!(trace(&f).is_empty());
}

fn warden_workspace() {
    let f = Fixture::new();
    f.file("work with spaces/data", "value");
    let mut source = json!({"version":1,"servers":{"wr":{
        "server_name":"repo-warden","command":std::env::current_exe().unwrap(),
        "args":["mcp"],"cwd":f.0.path(),"warden_workspace":true,"allow":["echo"]
    }}});
    f.file("warden.json", source.to_string());
    assert_eq!(
        f.value(&["index", "warden.json", "saved.json"])["indexed"],
        1
    );
    let reply = f.run(
        &[
            "rpc",
            "--allow-write",
            "--root",
            "work with spaces",
            "--catalog",
            "saved.json",
        ],
        br#"{"tool":"wr__echo"}"#,
    );
    assert!(reply.status.success(), "{reply:?}");
    let result: Value = serde_json::from_slice(&reply.stdout).unwrap();
    let repo = result["data"]["structuredContent"]["repo"]
        .as_str()
        .unwrap();
    assert!(!repo.starts_with(r"\\?\"));
    assert_eq!(
        fs::canonicalize(repo).unwrap(),
        f.0.path().join("work with spaces").canonicalize().unwrap()
    );
    for wrong in [
        json!(["mcp", "--allow-repo", "other"]),
        json!(["script.js", "mcp"]),
        json!([]),
    ] {
        source["servers"]["wr"]["args"] = wrong;
        f.file("bad.json", source.to_string());
        assert_eq!(
            f.value(&["index", "bad.json", "invalid.json"])["error"]["code"],
            "catalog"
        );
    }
}

#[cfg(windows)]
fn shared_console(f: &Fixture, mut server: Value) {
    use std::os::windows::process::CommandExt;
    use windows_sys::Win32::System::{
        LibraryLoader::{GetModuleHandleW, GetProcAddress},
        Threading::CREATE_NO_WINDOW,
    };
    let available = unsafe {
        let module = GetModuleHandleW(windows_sys::w!("kernel32.dll"));
        !module.is_null()
            && GetProcAddress(module, c"AllocConsoleWithOptions".as_ptr().cast()).is_some()
    };
    server["allow"] = json!(["echo", "hang"]);
    server["timeout_ms"] = 1200.into();
    f.file(
        "pair.json",
        json!({"version":1,"servers":{"a":server,"b":server}}).to_string(),
    );
    assert_eq!(
        f.value(&["index", "pair.json", "paired.json"])["indexed"],
        4
    );
    f.file("events", "");
    let mut child = Command::new(bin())
        .current_dir(f.0.path())
        .args(["rpc", "--catalog", "paired.json"])
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    if available {
        f.file("mode", format!("share:{}", child.id()));
    }
    let mut input = child.stdin.take().unwrap();
    let mut replies = BufReader::new(child.stdout.take().unwrap()).lines();
    for tool in ["a__echo", "b__echo", "b__hang", "a__echo"] {
        writeln!(input, "{}", json!({"tool":tool})).unwrap();
        let line = replies.next().unwrap().unwrap();
        let reply: Value = serde_json::from_str(&line).unwrap();
        if tool == "b__hang" {
            assert_eq!(reply["error"]["code"], "timeout", "{reply}");
            assert_eq!(reply["error"]["outcome_unknown"], true);
            assert_helper_stopped(f);
            assert!(child.try_wait().unwrap().is_none());
        } else {
            assert_eq!(reply["ok"], true, "{reply} events: {}", trace(f));
        }
    }
    drop(input);
    assert!(replies.next().is_none());
    let out = child.wait_with_output().unwrap();
    f.file("mode", "");
    assert!(out.status.success(), "{out:?}");
    let start = if available {
        "start\nshared\n"
    } else {
        "start\n"
    };
    assert_eq!(
        trace(f),
        format!("{start}echo\nstop\n{start}echo\nhang\n{start}echo\nstop\n")
    );
}

fn pinned_node_profile() {
    let f = Fixture::new();
    for (name, data) in [
        ("src/cli.ts", "main"),
        ("src/dep.ts", "data"),
        ("tsconfig.json", "{}"),
        ("package.json", "{}"),
        ("cli.cjs", "packed"),
    ] {
        f.file(name, data);
    }
    let mut server = json!({
        "server_name":"test-peer","command":std::env::current_exe().unwrap(),
        "args":[f.0.path().join("cli.cjs"),"mcp"],"cwd":f.0.path(),
        "node_bundle_sha256":"288f4b5abad4f9eb627a494f7f159d9bd8e6fceb31bd1f00ceff7e259c728091",
        "allow":["echo"]
    });
    let manifest = |s: &Value| {
        f.file(
            "servers.json",
            json!({"version":1,"servers":{"demo":s}}).to_string(),
        )
    };
    manifest(&server);
    assert_eq!(
        f.value(&["index", "servers.json", "catalog.json"])["indexed"],
        1
    );
    #[cfg(windows)]
    shared_console(&f, server.clone());
    f.file("events", "");
    let call = || f.value(&["--catalog", "catalog.json", "demo__echo"]);
    for (name, before, changed) in [
        ("src/dep.ts", "data", "edit"),
        ("cli.cjs", "packed", "edited"),
        ("package.json", "{}", "[]"),
        ("tsconfig.json", "{}", "[]"),
    ] {
        f.file(name, changed);
        assert_eq!(call()["error"]["code"], "catalog_changed");
        assert_eq!(
            f.value(&["index", "servers.json", "bad.json"])["error"]["code"],
            "catalog_changed"
        );
        assert!(!f.0.path().join("bad.json").exists());
        f.file(name, before);
    }
    assert!(trace(&f).is_empty());
    assert_eq!(call()["ok"], true);
    assert_eq!(trace(&f), "start\necho\nstop\n");
    f.file("src/new.ts", "new");
    assert_eq!(call()["error"]["code"], "catalog_changed");
    server["node_bundle_sha256"] = "invalid".into();
    manifest(&server);
    assert_eq!(
        f.value(&["index", "servers.json", "bad.json"])["error"]["code"],
        "catalog"
    );
}

fn main() {
    if std::env::args().nth(1).as_deref() == Some("--parallel=1") {
        return blood::peer();
    }
    if std::env::args()
        .nth(1)
        .is_some_and(|s| s.ends_with("cli.cjs"))
    {
        return peer();
    }
    if matches!(
        std::env::args().nth(1).as_deref(),
        Some("text" | "screenshot")
    ) {
        return browser::peer();
    }
    if std::env::args().nth(1).as_deref() == Some("--gateway") {
        return gateway::peer();
    }
    if std::env::args().nth(1).as_deref() == Some("--helper") {
        #[cfg(windows)]
        assert!(hidden_console_with(
            std::env::args().nth(2).unwrap().parse().unwrap()
        ));
        let lock = fs::File::create("helper.lock").unwrap();
        lock.try_lock().unwrap();
        std::thread::sleep(Duration::from_secs(8));
        return;
    }
    if matches!(std::env::args().nth(1).as_deref(), Some("--peer" | "mcp")) {
        return peer();
    }
    let f = Fixture::new();
    profile(&f);
    println!("ok: explicit tools, indexed pagination, no overwrite");
    cached_discovery(&f);
    println!("ok: zero-launch discovery, no hidden route, denial preservation");
    reuse_and_idle(&f);
    println!("ok: reuse, idle shutdown, environment and EOF");
    failures(&f);
    println!("ok: identity, contract drift, frame limit, timeout, no replay");
    bounded_catalog();
    println!("ok: aggregate size and complexity limits across discovery pages and saved catalogs");
    gateway::test();
    println!("ok: cached gateway, categorized discovery, live checks, session isolation");
    warden_workspace();
    println!("ok: explicit Repo Warden workspace and separate launch directory");
    switching();
    println!("ok: serial switches, slow shutdown and isolated Node cache paths");
    browser::test();
    println!("ok: isolated browser, startup flags, budget, timeout and specialist switching");
    pinned_node_profile();
    println!("ok: prepared program and source changes block launch and indexing");
    blood::test();
    println!("ok: Blood input pipes, deadlines, cleanup and specialist switching");
}
