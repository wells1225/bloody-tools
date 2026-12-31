#[path = "support/blood.rs"]
mod blood;
#[path = "support/browser.rs"]
mod browser;
#[path = "support/firecrawl.rs"]
mod firecrawl;
#[path = "support/peer.rs"]
mod fixture;
#[path = "support/gateway.rs"]
mod gateway;
#[path = "support/live.rs"]
mod live;
#[path = "support/prewarm.rs"]
mod prewarm;
mod support;
#[cfg(windows)]
use fixture::hidden_console_with;
use fixture::{event, peer};
use serde_json::{Value, json};
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};
use support::{Fixture, bin};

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
{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"bloody_tools_run","arguments":{"tool":"demo__echo"}}}
{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"demo__unlisted","arguments":{}}}
"#;
    let out = f.run(
        &[
            "mcp",
            "--catalog",
            "catalog.json",
            "--trust-workspace-programs",
        ],
        init,
    );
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
    let rows = frames(
        &f.run(
            &[
                "mcp",
                "--catalog",
                "catalog.json",
                "--trust-workspace-programs",
            ],
            &input,
        )
        .stdout,
    );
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
        .env("BLOODY_TOOLS_TEST_SECRET", "test")
        .env(
            if cfg!(windows) {
                "ProgramFiles"
            } else {
                "LOGNAME"
            },
            "fixture",
        )
        .args([
            "rpc",
            "--catalog",
            "catalog.json",
            "--trust-workspace-programs",
        ])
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
        assert_eq!(obj["data"]["structuredContent"]["systemInherited"], true);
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

fn tool_notices(f: &Fixture) {
    for mode in [
        "notice-same",
        "notice-changed",
        "notice-glued",
        "notice-idle",
        "unstable",
    ] {
        f.file("mode", mode);
        f.file("events", "");
        let mut child = Command::new(bin())
            .current_dir(f.0.path())
            .args([
                "rpc",
                "--catalog",
                "catalog.json",
                "--trust-workspace-programs",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut input = child.stdin.take().unwrap();
        let mut reader = BufReader::new(child.stdout.take().unwrap());
        let mut call = || {
            writeln!(input, "{}", json!({"tool":"demo__echo"})).unwrap();
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            serde_json::from_str::<Value>(&line).unwrap()
        };
        let first = call();
        assert_eq!(first["data"]["content"][0]["text"], "ok", "{mode}: {first}");
        // Long enough for an idle notice to arrive, inside the 180 ms idle limit.
        std::thread::sleep(Duration::from_millis(60));
        let second = call();
        drop(input);
        assert!(child.wait().unwrap().success());
        let events = trace(f);
        assert!(events.contains("relist"), "{mode}: {events}");
        if mode == "notice-same" {
            assert_eq!(second["ok"], true, "{second}");
            assert_eq!(events, "start\necho\nrelist\necho\nstop\n");
        } else {
            assert_eq!(
                second["error"]["code"], "catalog_changed",
                "{mode}: {second}"
            );
            assert_ne!(second["error"]["outcome_unknown"], true);
            assert_eq!(events.matches("echo").count(), 1, "{events}");
        }
    }
    f.file("mode", "");
    f.file("events", "");
}

fn failures(f: &Fixture) {
    for (mode, error, expected_calls) in [
        ("wrong", "backend_identity", 0),
        ("changed", "catalog_changed", 0),
        ("oversize", "limit", 1),
        ("heavy-reply", "limit", 1),
        ("exit", "backend", 1),
        ("wrong-id", "backend", 1),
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
    f.file("mode", "exit-with-helper");
    f.file("events", "");
    let r = f.value(&["--catalog", "catalog.json", "demo__echo"]);
    assert_eq!(r["ok"], true, "{r} events: {}", trace(f));
    assert_eq!(r["data"]["content"][0]["text"], "leaving");
    assert_eq!(trace(f), "start\necho\nparent exit\n");
    assert_helper_stopped(f);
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
        assert!(Instant::now() < deadline, "Backend left a helper alive");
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

fn manifest_live_limit() {
    let f = Fixture::new();
    profile(&f);
    let read = |name: &str| fs::read(f.0.path().join(name)).unwrap();
    let mut source: Value = serde_json::from_slice(&read("servers.json")).unwrap();
    let original = read("catalog.json");
    let mut catalog: Value = serde_json::from_slice(&original).unwrap();
    assert!(catalog.get("max_live").is_none());
    for invalid in [
        json!(0),
        json!(9),
        json!(-1),
        json!(1.5),
        json!("2"),
        Value::Null,
    ] {
        source["max_live"] = invalid.clone();
        catalog["max_live"] = invalid;
        f.file("invalid.json", source.to_string());
        f.file("invalid-catalog.json", catalog.to_string());
        for args in [
            ["index", "invalid.json", "out.json"],
            ["--catalog", "invalid-catalog.json", "tools"],
        ] {
            let reply = f.value(&args);
            assert_eq!(reply["error"]["code"], "catalog", "{reply}");
            assert!(
                reply["error"]["message"]
                    .as_str()
                    .unwrap()
                    .contains("max_live")
            );
        }
    }
    for n in [1, 2, 8] {
        source["max_live"] = n.into();
        f.file("valid.json", source.to_string());
        let dest = format!("out-{n}.json");
        assert_eq!(f.value(&["index", "valid.json", &dest])["indexed"], 3);
        let bytes = read(&dest);
        if n == 1 {
            assert_eq!(bytes, original);
        } else {
            assert_eq!(
                serde_json::from_slice::<Value>(&bytes).unwrap()["max_live"],
                n
            );
        }
    }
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
        .args([
            "rpc",
            "--catalog",
            "paired.json",
            "--trust-workspace-programs",
        ])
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

fn extras_source(tag: Option<&str>, extras: bool) -> Value {
    let args = match tag {
        Some(tag) => json!(["--peer", tag]),
        None => json!(["--peer"]),
    };
    json!({"version":1,"servers":{"demo":{
        "server_name":"test-peer","command":std::env::current_exe().unwrap(),
        "args":args,"idle_ms":180,"timeout_ms":1200,"allow":["echo"],
        "extras":extras
    }}})
}

fn extras_pair_source(extras: bool) -> Value {
    let server = |tag: &str| {
        json!({
            "server_name":"test-peer","command":std::env::current_exe().unwrap(),
            "args":["--peer", tag],"idle_ms":180,"timeout_ms":1200,
            "allow":["echo"],"extras":extras
        })
    };
    json!({"version":1,"servers":{"a":server("a"),"b":server("b")}})
}

fn req(id: i64, method: &str, params: Value) -> Value {
    json!({"jsonrpc":"2.0","id":id,"method":method,"params":params})
}

fn mcp_catalog(f: &Fixture, catalog: &str, requests: &[Value]) -> Vec<Value> {
    let mut input = format!(
        "{}\n{}\n",
        json!({"jsonrpc":"2.0","id":0,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"test","version":"1"}}}),
        json!({"jsonrpc":"2.0","method":"notifications/initialized"})
    );
    for request in requests {
        input.push_str(&format!("{request}\n"));
    }
    let out = f.run(
        &["mcp", "--catalog", catalog, "--trust-workspace-programs"],
        input.as_bytes(),
    );
    assert!(out.status.success(), "{out:?}");
    frames(&out.stdout)
}

fn extras_off_changes_nothing(_: &Fixture) {
    let f = Fixture::new();
    f.file("mode", "extras");
    let source = json!({"version":1,"servers":{"demo":{
        "server_name":"test-peer","command":std::env::current_exe().unwrap(),
        "args":["--peer"],"idle_ms":180,"timeout_ms":1200,"allow":["echo"]
    }}});
    f.file("servers.json", source.to_string());
    assert_eq!(
        f.value(&["index", "servers.json", "plain.json"])["indexed"],
        1
    );
    let with_offers = fs::read(f.0.path().join("plain.json")).unwrap();
    let text = String::from_utf8_lossy(&with_offers);
    assert!(!text.contains("\"extras\""), "{text}");
    assert!(!text.contains("\"offered\""), "{text}");
    f.file("mode", "");
    assert_eq!(
        f.value(&["index", "servers.json", "bare.json"])["indexed"],
        1
    );
    assert_eq!(with_offers, fs::read(f.0.path().join("bare.json")).unwrap());
    let rows = mcp_catalog(
        &f,
        "plain.json",
        &[
            req(1, "prompts/list", json!({})),
            req(2, "resources/list", json!({})),
            req(3, "resources/templates/list", json!({})),
        ],
    );
    let capabilities = &rows[0]["result"]["capabilities"];
    assert!(capabilities.get("prompts").is_none(), "{capabilities}");
    assert!(capabilities.get("resources").is_none(), "{capabilities}");
    for row in &rows[1..] {
        assert_eq!(row["error"]["code"], -32601, "{row}");
    }
}

fn lists_start_no_server(_: &Fixture) {
    let f = Fixture::new();
    f.file("mode", "extras");
    f.file("servers.json", extras_source(None, true).to_string());
    assert_eq!(
        f.value(&["index", "servers.json", "catalog.json"])["indexed"],
        1
    );
    assert_eq!(trace(&f), "start\nstop\n");
    f.file("events", "");
    let rows = mcp_catalog(
        &f,
        "catalog.json",
        &[
            req(1, "prompts/list", json!({})),
            req(2, "resources/list", json!({})),
            req(3, "resources/templates/list", json!({})),
        ],
    );
    assert!(
        trace(&f).is_empty(),
        "listing launched the backend: {}",
        trace(&f)
    );
    let capabilities = &rows[0]["result"]["capabilities"];
    assert_eq!(capabilities["prompts"], json!({"listChanged":false}));
    assert_eq!(
        capabilities["resources"],
        json!({"subscribe":false,"listChanged":false})
    );
    let prompts = rows[1]["result"]["prompts"].as_array().unwrap();
    assert_eq!(prompts.len(), 2);
    assert_eq!(prompts[0]["name"], "demo__greet");
    assert_eq!(prompts[1]["name"], "demo__notes");
    assert!(prompts[0].get("icons").is_none());
    let resources = rows[2]["result"]["resources"].as_array().unwrap();
    assert_eq!(resources.len(), 1);
    assert_eq!(resources[0]["uri"], "docs://readme");
    assert!(resources[0].get("extra").is_none());
    let templates = rows[3]["result"]["resourceTemplates"].as_array().unwrap();
    assert_eq!(templates.len(), 2);
    assert_eq!(templates[0]["uriTemplate"], "docs://dir/{path}");
    assert_eq!(templates[1]["uriTemplate"], "docs://{path}");
}

fn requests_reach_the_right_server(_: &Fixture) {
    let f = Fixture::new();
    f.file("mode", "extras");
    f.file("servers.json", extras_pair_source(true).to_string());
    assert_eq!(
        f.value(&["index", "servers.json", "catalog.json"])["indexed"],
        2
    );
    f.file("events", "");
    let rows = mcp_catalog(
        &f,
        "catalog.json",
        &[
            req(
                1,
                "prompts/get",
                json!({"name":"a__greet","arguments":{"who":"Ada"}}),
            ),
            req(
                2,
                "prompts/get",
                json!({"name":"b__draft","arguments":{"topic":"x"}}),
            ),
            req(3, "resources/read", json!({"uri":"docs://b/readme"})),
            req(4, "resources/read", json!({"uri":"docs://a/readme"})),
        ],
    );
    assert_eq!(
        rows[1]["result"]["messages"][0]["content"]["text"], "greet {\"who\":\"Ada\"}",
        "{}",
        rows[1]
    );
    assert_eq!(
        rows[2]["result"]["messages"][0]["content"]["text"], "draft {\"topic\":\"x\"}",
        "{}",
        rows[2]
    );
    assert_eq!(
        rows[3]["result"]["contents"][0]["text"], "read docs://b/readme",
        "{}",
        rows[3]
    );
    assert_eq!(
        rows[4]["result"]["contents"][0]["text"], "read docs://a/readme",
        "{}",
        rows[4]
    );
    let events = trace(&f);
    assert!(events.contains("prompts/get greet\n"), "{events}");
    assert!(events.contains("prompts/get draft\n"), "{events}");
    assert!(
        events.contains("resources/read docs://b/readme\n"),
        "{events}"
    );
    assert!(
        events.contains("resources/read docs://a/readme\n"),
        "{events}"
    );
}

fn exact_address_beats_pattern_and_longest_pattern_wins(_: &Fixture) {
    let f = Fixture::new();
    f.file("mode", "extras");
    f.file("servers.json", extras_source(None, true).to_string());
    assert_eq!(
        f.value(&["index", "servers.json", "catalog.json"])["indexed"],
        1
    );
    f.file("events", "");
    let rows = mcp_catalog(
        &f,
        "catalog.json",
        &[
            req(1, "resources/read", json!({"uri":"docs://readme"})),
            req(2, "resources/read", json!({"uri":"docs://dir/file.txt"})),
            req(3, "resources/read", json!({"uri":"docs://other"})),
        ],
    );
    for (row, uri) in rows[1..]
        .iter()
        .zip(["docs://readme", "docs://dir/file.txt", "docs://other"])
    {
        assert_eq!(row["result"]["contents"][0]["uri"], uri, "{row}");
    }
    let events = trace(&f);
    assert!(
        events.contains("resources/read docs://readme\n"),
        "{events}"
    );
    assert!(
        events.contains("resources/read docs://dir/file.txt\n"),
        "{events}"
    );
    assert!(events.contains("resources/read docs://other\n"), "{events}");
}

fn overlapping_addresses_are_refused(_: &Fixture) {
    let f = Fixture::new();
    f.file("mode", "extras-file");
    f.file(
        "extras.json",
        json!({"resources":[{"uri":"docs://shared","name":"shared"}]}).to_string(),
    );
    f.file("servers.json", extras_pair_source(true).to_string());
    let reply = f.value(&["index", "servers.json", "out.json"]);
    assert!(!f.0.path().join("out.json").exists());
    assert_eq!(reply["error"]["code"], "catalog", "{reply}");
    let message = reply["error"]["message"].as_str().unwrap();
    assert!(
        message.contains("a") && message.contains("b") && message.contains("docs://shared"),
        "{message}"
    );
    let tool = json!({"name":"echo","inputSchema":{"type":"object"}});
    let offered = json!({"resources":{"docs://shared":{"uri":"docs://shared","name":"shared"}}});
    let server = json!({
        "server_name":"test-peer","command":std::env::current_exe().unwrap(),
        "args":["--peer"],"allow":["echo"],"tools":{"echo":tool},
        "extras":true,"offered":offered
    });
    let catalog = json!({"version":1,"servers":{"a":server,"b":server}});
    f.file("overlap.json", catalog.to_string());
    let reply = f.value(&["--catalog", "overlap.json", "tools"]);
    assert_eq!(reply["error"]["code"], "catalog", "{reply}");
    let message = reply["error"]["message"].as_str().unwrap();
    assert!(
        message.contains("Servers a and b") && message.contains("docs://shared"),
        "{message}"
    );
}

fn missing_list_method_counts_as_empty(_: &Fixture) {
    let f = Fixture::new();
    f.file("servers.json", extras_source(None, true).to_string());
    f.file("mode", "extras-missing-templates");
    assert_eq!(
        f.value(&["index", "servers.json", "missing.json"])["indexed"],
        1
    );
    let catalog: Value =
        serde_json::from_slice(&fs::read(f.0.path().join("missing.json")).unwrap()).unwrap();
    let offered = &catalog["servers"]["demo"]["offered"];
    assert!(offered["resources"].is_object(), "{catalog}");
    assert!(offered.get("templates").is_none(), "{catalog}");
    f.file("mode", "extras-list-error");
    let reply = f.value(&["index", "servers.json", "error.json"]);
    assert!(!f.0.path().join("error.json").exists());
    assert_eq!(reply["error"]["code"], "backend", "{reply}");
}

fn bad_names_and_addresses_are_refused(_: &Fixture) {
    let f = Fixture::new();
    f.file("mode", "extras-file");
    let source = extras_source(None, true);
    f.file("servers.json", source.to_string());
    let long_name = "a".repeat(123);
    let long_uri = format!("docs://{}", "b".repeat(2042));
    let rows: Vec<(Value, Option<&str>)> = vec![
        (json!({"prompts":[{"name":"bad name"}]}), None),
        (json!({"prompts":[{"name":long_name}]}), None),
        (json!({"resources":[{"uri":""}]}), None),
        (json!({"resources":[{"uri":long_uri}]}), None),
        (json!({"resources":[{"uri":"docs://a\u{1}b"}]}), None),
        (json!({"resources":[{"uri":"docs/no-colon"}]}), None),
        (
            json!({"templates":[{"uriTemplate":"{path}"}]}),
            Some("Bloody Tools cannot tell which server owns this address pattern"),
        ),
        (json!({"prompts":[{"name":"p"},{"name":"p"}]}), None),
        (
            json!({"resources":[{"uri":"docs://same"},{"uri":"docs://same"}]}),
            None,
        ),
        (
            json!({"templates":[{"uriTemplate":"docs://{x}"},{"uriTemplate":"docs://{x}"}]}),
            None,
        ),
        (json!({"prompts":[{"name":"p","arguments":"nope"}]}), None),
        (json!({"prompts":[{"name":"p","arguments":["who"]}]}), None),
        (
            json!({"prompts":[{"name":"p","arguments":[{"description":"x"}]}]}),
            None,
        ),
        (
            json!({"prompts":[{"name":"p","arguments":[{"name":1}]}]}),
            None,
        ),
    ];
    for (i, (extras, phrase)) in rows.iter().enumerate() {
        f.file("extras.json", extras.to_string());
        let dest = format!("bad-{i}.json");
        let reply = f.value(&["index", "servers.json", &dest]);
        assert!(!f.0.path().join(&dest).exists(), "{extras}");
        assert_eq!(reply["error"]["code"], "catalog", "{extras}: {reply}");
        let message = reply["error"]["message"].as_str().unwrap();
        assert!(message.starts_with("demo:"), "{extras}: {message}");
        if let Some(phrase) = phrase {
            assert!(message.contains(phrase), "{extras}: {message}");
        }
    }
    let mut with_offered = source.clone();
    with_offered["servers"]["demo"]["offered"] = json!({"prompts":{"p":{"name":"p"}}});
    f.file("offered-source.json", with_offered.to_string());
    let offered_reply = f.value(&["index", "offered-source.json", "refused.json"]);
    let mut with_tools = source.clone();
    with_tools["servers"]["demo"]["tools"] =
        json!({"echo":{"name":"echo","inputSchema":{"type":"object"}}});
    f.file("tools-source.json", with_tools.to_string());
    let tools_reply = f.value(&["index", "tools-source.json", "refused-tools.json"]);
    assert_eq!(offered_reply["error"]["code"], "catalog", "{offered_reply}");
    assert_eq!(
        offered_reply["error"]["message"],
        tools_reply["error"]["message"]
    );
    f.file("mode", "extras");
    assert_eq!(
        f.value(&["index", "servers.json", "valid.json"])["indexed"],
        1
    );
    let mut catalog: Value =
        serde_json::from_slice(&fs::read(f.0.path().join("valid.json")).unwrap()).unwrap();
    catalog["servers"]["demo"]
        .as_object_mut()
        .unwrap()
        .remove("extras");
    let mut damaged = catalog.clone();
    f.file("no-extras.json", catalog.to_string());
    let reply = f.value(&["--catalog", "no-extras.json", "tools"]);
    assert_eq!(reply["error"]["code"], "catalog", "{reply}");
    damaged["servers"]["demo"]["extras"] = json!(true);
    for entry in [json!([]), json!({"name":"other"})] {
        damaged["servers"]["demo"]["offered"]["prompts"]["greet"] = entry;
        f.file("damaged.json", damaged.to_string());
        let reply = f.value(&["--catalog", "damaged.json", "tools"]);
        assert_eq!(reply["error"]["code"], "catalog", "{reply}");
    }
}

fn unknown_names_get_the_right_code(_: &Fixture) {
    let f = Fixture::new();
    f.file("mode", "extras");
    f.file("servers.json", extras_source(None, true).to_string());
    assert_eq!(
        f.value(&["index", "servers.json", "catalog.json"])["indexed"],
        1
    );
    f.file("events", "");
    let rows = mcp_catalog(
        &f,
        "catalog.json",
        &[
            req(1, "prompts/get", json!({"name":"demo__missing"})),
            req(
                2,
                "prompts/get",
                json!({"name":"demo__greet","arguments":{"who":5}}),
            ),
            req(3, "prompts/get", json!({"arguments":{}})),
            req(4, "resources/read", json!({})),
            req(5, "resources/read", json!({"uri":"other://nobody"})),
        ],
    );
    assert_eq!(rows[1]["error"]["code"], -32602, "{}", rows[1]);
    assert_eq!(rows[2]["error"]["code"], -32602, "{}", rows[2]);
    assert_eq!(rows[3]["error"]["code"], -32602, "{}", rows[3]);
    assert_eq!(rows[4]["error"]["code"], -32602, "{}", rows[4]);
    assert_eq!(rows[5]["error"]["code"], -32002, "{}", rows[5]);
    assert_eq!(
        rows[5]["error"]["message"], "Resource not found",
        "{}",
        rows[5]
    );
    assert!(
        trace(&f).is_empty(),
        "bad requests launched the backend: {}",
        trace(&f)
    );
}

fn a_lost_prompt_is_not_asked_twice(_: &Fixture) {
    let f = Fixture::new();
    f.file("mode", "extras-die");
    f.file("servers.json", extras_source(None, true).to_string());
    assert_eq!(
        f.value(&["index", "servers.json", "catalog.json"])["indexed"],
        1
    );
    f.file("events", "");
    let rows = mcp_catalog(
        &f,
        "catalog.json",
        &[req(
            1,
            "prompts/get",
            json!({"name":"demo__greet","arguments":{"who":"Ada"}}),
        )],
    );
    assert!(rows[1].get("error").is_some(), "{}", rows[1]);
    assert_eq!(rows[1]["error"]["code"], -32603, "{}", rows[1]);
    let events = trace(&f);
    let count = events
        .lines()
        .filter(|line| line.starts_with("prompts/get"))
        .count();
    assert_eq!(count, 1, "{events}");
}

fn server_errors_stay_private(_: &Fixture) {
    let f = Fixture::new();
    f.file("mode", "extras-server-error");
    f.file("servers.json", extras_source(None, true).to_string());
    assert_eq!(
        f.value(&["index", "servers.json", "catalog.json"])["indexed"],
        1
    );
    f.file("events", "");
    let rows = mcp_catalog(
        &f,
        "catalog.json",
        &[req(1, "prompts/get", json!({"name":"demo__greet"}))],
    );
    assert_eq!(rows[1]["error"]["code"], -32603, "{}", rows[1]);
    assert!(
        !rows[1].to_string().contains("private server failure text"),
        "{}",
        rows[1]
    );
    let events = trace(&f);
    assert_eq!(
        events
            .lines()
            .filter(|line| line.starts_with("prompts/get"))
            .count(),
        1,
        "{events}"
    );
}

fn main() {
    let exe = std::env::current_exe().unwrap();
    if let Some(
        name @ ("bsort" | "bcsv" | "bfzf" | "bloody-tools-yaml" | "bloody-tools-markdown"),
    ) = exe.file_stem().and_then(|s| s.to_str())
    {
        return blood::peer(name);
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
    if std::env::args().nth(1).as_deref() == Some("scrape") {
        return firecrawl::peer();
    }
    if std::env::args().nth(1).as_deref() == Some("--helper") {
        #[cfg(windows)]
        assert!(hidden_console_with(
            std::env::args().nth(2).unwrap().parse().unwrap()
        ));
        let lock = fs::File::create("helper.lock").unwrap();
        lock.try_lock().unwrap();
        println!("locked");
        std::thread::sleep(Duration::from_secs(8));
        return;
    }
    if std::env::args().nth(1).as_deref() == Some("--prewarm-peer") {
        return prewarm::peer(&std::env::args().nth(2).unwrap());
    }
    if matches!(std::env::args().nth(1).as_deref(), Some("--peer" | "mcp")) {
        return peer();
    }
    let f = Fixture::new();
    profile(&f);
    println!("ok: explicit tools, indexed pagination, no overwrite");
    cached_discovery(&f);
    println!("ok: zero-launch discovery, no hidden route, denial preservation");
    tool_notices(&f);
    println!("ok: tool notices during calls, idle and re-listing");
    reuse_and_idle(&f);
    println!("ok: reuse, idle shutdown, environment and EOF");
    failures(&f);
    println!("ok: identity, contract drift, frame limit, timeout, no replay");
    bounded_catalog();
    manifest_live_limit();
    println!("ok: aggregate size and complexity limits across discovery pages and saved catalogs");
    gateway::test();
    println!("ok: cached gateway, categorized discovery, live checks, session isolation");
    warden_workspace();
    println!("ok: explicit Repo Warden workspace and separate launch directory");
    switching();
    live::test();
    println!("ok: bounded reuse, eviction, failure isolation and concurrent shutdown");
    println!("ok: serial switches, slow shutdown and isolated Node cache paths");
    prewarm::test();
    println!("ok: opt-in speculative prewarm, accuracy, budgets, eviction and cleanup");
    browser::test();
    println!("ok: isolated browser, startup flags, budget, timeout and specialist switching");
    firecrawl::test();
    println!("ok: isolated public scrape, cloud disabled, output limits and timeout");
    pinned_node_profile();
    println!("ok: prepared program and source changes block launch and indexing");
    blood::test();
    println!("ok: Blood input pipes, deadlines, cleanup and specialist switching");
    blood::data_tools();
    println!("ok: Blood arguments, projections, sections and ranked paths");
    extras_off_changes_nothing(&f);
    println!("ok: extras off keeps the old catalog and capabilities");
    lists_start_no_server(&f);
    println!("ok: prompt and resource lists come from the catalog");
    requests_reach_the_right_server(&f);
    println!("ok: prompt and resource requests reach their owner");
    exact_address_beats_pattern_and_longest_pattern_wins(&f);
    println!("ok: address routing prefers exact addresses and longer patterns");
    overlapping_addresses_are_refused(&f);
    println!("ok: overlapping addresses are refused in source and catalog");
    missing_list_method_counts_as_empty(&f);
    println!("ok: a missing list method counts as empty and other errors fail");
    bad_names_and_addresses_are_refused(&f);
    println!("ok: bad prompt names, addresses and arguments are refused");
    unknown_names_get_the_right_code(&f);
    println!("ok: unknown prompts, bad arguments and missing addresses get the right code");
    a_lost_prompt_is_not_asked_twice(&f);
    println!("ok: a lost prompt reply is not retried");
    server_errors_stay_private(&f);
    println!("ok: backend prompt errors keep their own text private");
}
