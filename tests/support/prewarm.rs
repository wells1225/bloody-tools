use super::{Fixture, bin};
use serde_json::{Value, json};
use std::{
    env, fs,
    io::{self, BufRead, BufReader, Write},
    process::{Child, ChildStdout, Command, Stdio},
    thread::sleep,
    time::{Duration, Instant},
};

const FLAG: &str = "--speculative-prewarm";
const DELAY: u64 = 450;

fn server(alias: &str) -> Value {
    let description = if alias == "a" {
        "Calibrate zirconium spectrometer"
    } else {
        "Measure basalt density"
    };
    let mut server = json!({
        "command":env::current_exe().unwrap(),"args":["--prewarm-peer",alias],
        "server_name":"synthetic","idle_ms":5000,"timeout_ms":2000,
        "allow":["echo"],"tools":{"echo":{"name":"echo","description":description,"inputSchema":{"type":"object"}}}
    });
    if alias == "a" {
        server["extras"] = true.into();
        server["offered"] = json!({
            "prompts":{"demo":{"name":"demo"}},
            "resources":{"demo://item":{"name":"demo","uri":"demo://item"}}
        });
    }
    if alias == "gateway" {
        server["server_name"] = "t3-tool-gateway".into();
        server["cache_gateway"] = true.into();
        server["allow"] = json!(["tool_search", "tool_describe", "tool_call"]);
        server["tools"] = json!({});
        for tool in ["tool_search", "tool_describe", "tool_call"] {
            server["tools"][tool] = json!({"name":tool,"inputSchema":{"type":"object"}});
        }
        server["actions"] = json!({"inspect":{"id":"inspect","summary":"Inspect widgets","risk":"read-only","inputSchema":{"type":"object"}}});
    }
    server
}

fn catalog() -> Value {
    json!({"version":1,"max_live":1,"prewarm":{"min_cold_ms":0},
        "servers":{"a":server("a"),"b":server("b")}})
}

// The test executable doubles as a stdio server. Its lock survives exactly as long as the process.
pub fn peer(alias: &str) {
    let pid = std::process::id();
    let lock = fs::File::create(format!("{pid}.lock")).unwrap();
    lock.try_lock().unwrap();
    let mode = fs::read_to_string(format!("{alias}.mode")).unwrap_or_default();
    let mut events = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(format!("{alias}.log"))
        .unwrap();
    let mut log = |name: &str| {
        events
            .write_all(format!("{name} {pid}\n").as_bytes())
            .unwrap()
    };
    log("start");
    let mut spec = server(alias);
    let mut listed = false;
    for line in io::stdin().lock().lines() {
        let v: Value = serde_json::from_str(&line.unwrap()).unwrap();
        let method = v["method"].as_str().unwrap();
        log(method);
        let result = match method {
            "initialize" => {
                #[cfg(unix)]
                if mode == "setsid-hang" {
                    use std::os::unix::process::CommandExt;

                    let mut helper = Command::new("/bin/sleep");
                    helper
                        .arg("8")
                        .stdin(Stdio::null())
                        .stdout(Stdio::inherit());
                    // SAFETY: setsid is async-signal-safe between fork and exec.
                    unsafe {
                        helper.pre_exec(|| {
                            if libc::setsid() == -1 {
                                return Err(io::Error::last_os_error());
                            }
                            Ok(())
                        });
                    }
                    let mut child = helper.spawn().unwrap();
                    log("detached");
                    child.wait().unwrap();
                }
                if mode == "delay" {
                    sleep(Duration::from_millis(DELAY));
                }
                if mode == "hang" {
                    sleep(Duration::from_secs(15));
                }
                if mode == "wrong" {
                    spec["server_name"] = "wrong".into();
                }
                json!({"protocolVersion":"2024-11-05","capabilities":{"tools":{},"resources":{},"prompts":{}},
                    "serverInfo":{"name":spec["server_name"],"version":"1"}})
            }
            "notifications/initialized" => continue,
            "tools/list" => {
                if mode == "changed" || mode == "notice" && listed {
                    spec["tools"]["echo"]["description"] = "changed".into();
                }
                json!({"tools":spec["tools"].as_object().unwrap().values().collect::<Vec<_>>()})
            }
            "tools/call" if mode == "exit" => return,
            "tools/call" => json!({"content":[],"structuredContent":{"pid":pid}}),
            "prompts/get" => json!({"messages":[]}),
            "resources/read" => json!({"contents":[]}),
            _ => panic!("unexpected request {v}"),
        };
        println!("{}", json!({"jsonrpc":"2.0","id":v["id"],"result":result}));
        if method == "tools/list" {
            if mode == "notice" && !listed {
                println!(
                    "{}",
                    json!({"jsonrpc":"2.0","method":"notifications/tools/list_changed"})
                );
            }
            listed = true;
            log("listed");
        }
    }
    log("stop");
}

struct Session {
    child: Child,
    output: BufReader<ChildStdout>,
    f: Fixture,
}

impl Session {
    fn start(catalog: Value, mode: &str, enabled: bool) -> Self {
        Self::with_fixture(Fixture::new(), catalog, mode, enabled)
    }

    fn with_fixture(f: Fixture, catalog: Value, mode: &str, enabled: bool) -> Self {
        f.file("catalog.json", catalog.to_string());
        let mut command = Command::new(bin());
        command.current_dir(f.0.path()).args([
            mode,
            "--catalog",
            "catalog.json",
            "--trust-workspace-programs",
        ]);
        if f.0
            .path()
            .join(format!("bcsv{}", env::consts::EXE_SUFFIX))
            .exists()
        {
            command.arg("--blood").arg(f.0.path());
        }
        if enabled {
            command.arg(FLAG);
        }
        Self::launch(f, command, mode)
    }

    fn launch(f: Fixture, mut command: Command, mode: &str) -> Self {
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let output = BufReader::new(child.stdout.take().unwrap());
        let mut s = Self { child, output, f };
        if mode == "mcp" {
            s.mcp("initialize", json!({"protocolVersion":"2024-11-05"}));
            s.send(json!({"jsonrpc":"2.0","method":"notifications/initialized"}));
        }
        s
    }

    fn rpc() -> Self {
        Self::start(catalog(), "rpc", true)
    }

    fn send(&mut self, v: Value) {
        writeln!(self.child.stdin.as_mut().unwrap(), "{v}").unwrap();
    }

    fn request(&mut self, v: Value) -> Value {
        self.send(v);
        let mut line = String::new();
        if self.output.read_line(&mut line).unwrap() == 0 {
            panic!(
                "no reply: {}",
                io::read_to_string(self.child.stderr.take().unwrap()).unwrap()
            );
        }
        serde_json::from_str(&line).unwrap()
    }

    fn mcp(&mut self, method: &str, params: Value) -> Value {
        let v = self.request(json!({"jsonrpc":"2.0","id":1,"method":method,"params":params}));
        assert_eq!(v["id"], 1, "{v}");
        assert!(
            v["result"].is_object() && v["result"]["isError"] != true,
            "{v}"
        );
        v["result"].clone()
    }

    fn help(&mut self, name: &str) {
        let v = self.request(json!({"tool":"help","args":{"name":name}}));
        assert_eq!(v["ok"], true, "{v}");
    }

    fn call(&mut self, alias: &str) -> u64 {
        let v = self.request(json!({"tool":format!("{alias}__echo")}));
        assert_eq!(v["ok"], true, "{v}");
        v["data"]["structuredContent"]["pid"].as_u64().unwrap()
    }

    fn error(&mut self, code: &str) {
        let v = self.request(json!({"tool":"a__echo"}));
        assert_eq!(v["error"]["code"], code, "{v}");
        assert_ne!(v["error"]["outcome_unknown"], true, "{v}");
    }

    fn events(&self, alias: &str) -> Vec<(String, u64)> {
        fs::read_to_string(self.f.0.path().join(format!("{alias}.log")))
            .unwrap_or_default()
            .split_terminator('\n')
            .map(|line| {
                let (method, pid) = line.split_once(' ').unwrap();
                (method.into(), pid.parse().unwrap())
            })
            .collect()
    }

    fn count(&self, alias: &str, name: &str) -> usize {
        self.events(alias)
            .iter()
            .filter(|(method, _)| method == name)
            .count()
    }

    fn wait(&self, alias: &str, name: &str, n: usize) -> u64 {
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            let events = self.events(alias);
            if let Some((_, pid)) = events
                .iter()
                .filter(|(method, _)| method == name)
                .nth(n - 1)
            {
                return *pid;
            }
            assert!(
                Instant::now() < deadline,
                "missing {alias} {name} #{n}: {events:?}"
            );
            sleep(Duration::from_millis(5));
        }
    }

    fn stopped(&self, pid: u64) {
        let lock = fs::File::open(self.f.0.path().join(format!("{pid}.lock"))).unwrap();
        let deadline = Instant::now() + Duration::from_secs(1);
        while lock.try_lock().is_err() {
            assert!(Instant::now() < deadline, "orphan {pid}");
            sleep(Duration::from_millis(5));
        }
    }

    fn handshake(&self, alias: &str) -> u64 {
        let pid = self.wait(alias, "listed", 1);
        let methods = self
            .events(alias)
            .into_iter()
            .map(|(method, id)| {
                assert_eq!(pid, id);
                method
            })
            .collect::<Vec<_>>();
        assert_eq!(
            methods,
            [
                "start",
                "initialize",
                "notifications/initialized",
                "tools/list",
                "listed"
            ]
        );
        pid
    }

    fn close(mut self) {
        self.child.stdin.take();
        let start = Instant::now();
        let status = self.child.wait().unwrap();
        assert!(
            start.elapsed() < Duration::from_millis(1200),
            "slow shutdown: {:?}",
            start.elapsed()
        );
        let err = io::read_to_string(self.child.stderr.take().unwrap()).unwrap();
        assert!(status.success() && err.is_empty(), "{status}: {err}");
        assert_eq!(io::read_to_string(&mut self.output).unwrap(), "");
        for alias in ["a", "b", "gateway"] {
            for (name, pid) in self.events(alias) {
                if name == "start" {
                    self.stopped(pid);
                }
            }
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.child.stdin.take();
        let _ = self.child.wait();
    }
}

fn opt_in() {
    let f = Fixture::new();
    for tool in ["call", "switch", "setup", "index", "read", "tools"] {
        let v = f.value(&[tool, FLAG]);
        assert_eq!(v["error"]["code"], "invalid_argument", "{v}");
        assert_eq!(
            v["error"]["message"],
            "--speculative-prewarm is for mcp or rpc only"
        );
    }
    for help in ["--help", "help"] {
        let v = f.run(&[help, FLAG], b"");
        assert!(v.status.success() && String::from_utf8_lossy(&v.stdout).contains(FLAG));
    }
    let mut s = Session::start(catalog(), "rpc", false);
    s.help("a__echo");
    s.help("b__echo");
    assert_eq!(
        s.request(json!({"tool":"help","args":{"query":"zirconium"}}))["ok"],
        true
    );
    sleep(Duration::from_millis(100));
    assert!(s.events("a").is_empty() && s.events("b").is_empty());
    s.close();

    let mut c = catalog();
    c["servers"]["a"]["idle_ms"] = 0.into();
    let mut s = Session::start(c, "rpc", true);
    s.help("a__echo");
    s.help("b__echo");
    s.handshake("b");
    assert!(s.events("a").is_empty());
    s.close();
}

fn launch_policy() {
    let external = Fixture::new();
    external.file("catalog.json", catalog().to_string());
    let root = Fixture::new();
    let mut command = Command::new(bin());
    command
        .current_dir(root.0.path())
        .args(["rpc", FLAG, "--catalog"])
        .arg(external.0.path().join("catalog.json"));
    let mut s = Session::launch(root, command, "rpc");
    let initial = s.request(json!({"tool":"help"}));
    assert!(
        initial["data"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["name"] == "a__echo")
    );
    // The previously harmless relative argument now identifies a workspace file.
    s.f.file("a", "local");
    s.help("a__echo");
    s.help("b__echo");
    s.handshake("b");
    s.error("denied");
    assert!(s.events("a").is_empty());
    s.close();
}

fn discovery() {
    let mut s = Session::start(catalog(), "mcp", true);
    for method in [
        "ping",
        "tools/list",
        "prompts/list",
        "resources/list",
        "resources/templates/list",
    ] {
        s.mcp(method, json!({}));
    }
    for args in [
        json!({}),
        json!({"name":"grep"}),
        json!({"query":"check available physical memory"}),
        json!({"query":"grep"}),
        json!({"query":"forecast tomorrow's weather"}),
        json!({"query":"echo"}),
    ] {
        s.mcp(
            "tools/call",
            json!({"name":"bloody_tools_help","arguments":args}),
        );
    }
    s.mcp("ping", json!({}));
    sleep(Duration::from_millis(100));
    assert!(s.events("a").is_empty() && s.events("b").is_empty());
    s.mcp(
        "tools/call",
        json!({"name":"bloody_tools_help","arguments":{"query":"calibrate zirconium"}}),
    );
    let pid = s.handshake("a");
    let result = s.mcp("tools/call", json!({"name":"a__echo"}));
    assert_eq!(result["structuredContent"]["pid"], pid);
    assert_eq!(s.count("a", "start"), 1);
    s.close();

    let mut c = catalog();
    c["servers"]["gateway"] = server("gateway");
    let mut s = Session::start(c, "rpc", true);
    s.help("gateway__inspect");
    s.handshake("gateway");
    s.close();
}

fn reuse() {
    for mode in ["rpc", "mcp"] {
        let mut s = Session::start(catalog(), mode, true);
        s.f.file("a.mode", "delay");
        let start = Instant::now();
        if mode == "rpc" {
            s.help("a__echo");
        } else {
            s.mcp(
                "tools/call",
                json!({"name":"bloody_tools_help","arguments":{"name":"a__echo"}}),
            );
        }
        assert!(
            start.elapsed() < Duration::from_millis(DELAY),
            "help blocked on initialization"
        );
        let pid = s.handshake("a");
        assert!(start.elapsed() >= Duration::from_millis(DELAY));
        let start = Instant::now();
        if mode == "rpc" {
            assert_eq!(s.call("a"), pid);
        } else {
            let v = s.mcp("tools/call", json!({"name":"a__echo"}));
            assert_eq!(v["structuredContent"]["pid"], pid);
        }
        assert!(
            start.elapsed() < Duration::from_millis(DELAY / 2),
            "paid cold delay twice"
        );
        assert_eq!(s.count("a", "start"), 1);
        assert_eq!(s.count("a", "tools/call"), 1);
        s.close();
    }
    let mut s = Session::rpc();
    s.f.file("a.mode", "delay");
    s.help("a__echo");
    let pid = s.wait("a", "initialize", 1);
    assert_eq!(s.call("a"), pid);
    assert_eq!(s.count("a", "start"), 1);
    assert_eq!(s.count("a", "tools/call"), 1);
    s.close();
}

fn expiry() {
    let mut c = catalog();
    c["prewarm"]["ttl_ms"] = 140.into();
    c["prewarm"]["max_consecutive_misses"] = 2.into();
    let mut s = Session::start(c, "rpc", true);
    for n in 1..=2 {
        s.help("a__echo");
        let pid = s.wait("a", "listed", n);
        s.wait("a", "stop", n);
        s.stopped(pid);
    }
    s.help("a__echo");
    s.help("b__echo");
    s.handshake("b");
    assert_eq!(s.count("a", "start"), 2);
    s.call("a");
    assert_eq!(s.count("a", "start"), 3);
    s.close();

    let mut c = catalog();
    c["servers"]["a"]["idle_ms"] = 170.into();
    c["prewarm"]["max_consecutive_misses"] = 1.into();
    let mut s = Session::start(c, "rpc", true);
    s.help("a__echo");
    let pid = s.wait("a", "stop", 1);
    s.stopped(pid);
    s.help("a__echo");
    s.call("a");
    let pid = s.wait("a", "stop", 2);
    s.stopped(pid);
    s.help("a__echo");
    s.wait("a", "listed", 3);
    s.close();
}

fn demand_and_exclusivity() {
    for mode in ["hang", "ready"] {
        let mut s = Session::rpc();
        s.f.file("a.mode", mode);
        s.help("a__echo");
        let pid = s.wait(
            "a",
            if mode == "hang" {
                "initialize"
            } else {
                "listed"
            },
            1,
        );
        let start = Instant::now();
        let b = s.call("b");
        assert!(start.elapsed() < Duration::from_secs(1));
        s.stopped(pid);
        s.help("a__echo");
        assert_eq!(s.call("b"), b);
        assert_eq!(s.count("a", "start"), 1);
        assert_eq!(s.count("a", "tools/call"), 0);
        s.close();

        let f = Fixture::new();
        fs::copy(
            env::current_exe().unwrap(),
            f.0.path().join(format!("bcsv{}", env::consts::EXE_SUFFIX)),
        )
        .unwrap();
        f.file("table", "name\n--help\n");
        let mut s = Session::with_fixture(f, catalog(), "rpc", true);
        s.f.file("a.mode", mode);
        s.help("a__echo");
        let pid = s.wait(
            "a",
            if mode == "hang" {
                "initialize"
            } else {
                "listed"
            },
            1,
        );
        let v = s.request(json!({"tool":"csv","args":{"path":"table","action":"slice"}}));
        assert_eq!(v["ok"], true, "{v}");
        assert_eq!(v["data"], "name\n--help\n");
        s.stopped(pid);
        s.close();
    }
}

fn failures() {
    let mut s = Session::rpc();
    s.f.file("a.mode", "exit");
    s.help("a__echo");
    s.handshake("a");
    let reply = s.request(json!({"tool":"a__echo"}));
    assert_eq!(reply["error"]["outcome_unknown"], true, "{reply}");
    assert_eq!(s.count("a", "start"), 1);
    assert_eq!(s.count("a", "tools/call"), 1);
    s.close();

    for (mode, code) in [
        ("wrong", "backend_identity"),
        ("changed", "catalog_changed"),
    ] {
        let mut s = Session::rpc();
        s.f.file("a.mode", mode);
        s.help("a__echo");
        let pid = s.wait("a", "start", 1);
        s.stopped(pid);
        s.error(code);
        s.help("a__echo");
        s.help("b__echo");
        s.handshake("b");
        assert_eq!(s.count("a", "start"), 2);
        assert_eq!(s.count("a", "tools/call"), 0);
        s.close();
    }
    let mut s = Session::rpc();
    s.f.file("a.mode", "notice");
    s.help("a__echo");
    s.handshake("a");
    s.error("catalog_changed");
    assert_eq!(s.count("a", "tools/list"), 2);
    assert_eq!(s.count("a", "tools/call"), 0);
    s.close();
}

fn hung_and_eof() {
    let mut c = catalog();
    c["servers"]["a"]["timeout_ms"] = 800.into();
    let mut s = Session::start(c, "rpc", true);
    s.f.file("a.mode", "hang");
    let start = Instant::now();
    s.help("a__echo");
    let pid = s.wait("a", "initialize", 1);
    s.error("timeout");
    assert!(start.elapsed() < Duration::from_millis(1400));
    assert_eq!(s.count("a", "start"), 1);
    s.stopped(pid);
    s.close();

    let mut s = Session::rpc();
    s.f.file("a.mode", "hang");
    s.help("a__echo");
    s.close();

    let mut c = catalog();
    c["max_live"] = 2.into();
    c["prewarm"]["max_slots"] = 2.into();
    let mut s = Session::start(c, "rpc", true);
    for alias in ["a", "b"] {
        s.f.file(&format!("{alias}.mode"), "hang");
    }
    s.request(json!({"tool":"help","args":{"query":"echo"}}));
    for alias in ["a", "b"] {
        s.wait(alias, "initialize", 1);
    }
    s.close();
}

#[cfg(unix)]
fn detached_stdout() {
    let start_session = || {
        let mut c = catalog();
        c["servers"]["a"]["timeout_ms"] = 5000.into();
        let mut s = Session::start(c, "rpc", true);
        s.f.file("a.mode", "setsid-hang");
        s.help("a__echo");
        s.wait("a", "detached", 1);
        s
    };

    let mut s = start_session();
    let start = Instant::now();
    s.call("b");
    assert!(
        start.elapsed() < Duration::from_millis(1500),
        "slow eviction"
    );
    s.close();

    let s = start_session();
    let start = Instant::now();
    s.close();
    assert!(start.elapsed() < Duration::from_millis(1500), "slow EOF");
}

fn sequence() {
    let mut c = catalog();
    c["max_live"] = 2.into();
    c["servers"]["b"]["idle_ms"] = 400.into();
    let mut s = Session::start(c, "rpc", true);
    let a = s.call("a");
    for n in 1..=3 {
        let b = s.call("b");
        s.wait("b", "stop", n);
        s.stopped(b);
        assert_eq!(s.call("a"), a);
    }
    let predicted = s.wait("b", "listed", 4);
    assert_eq!(s.count("b", "tools/call"), 3);
    assert_eq!(s.call("b"), predicted);
    s.close();
}

pub fn test() {
    opt_in();
    launch_policy();
    discovery();
    reuse();
    expiry();
    demand_and_exclusivity();
    failures();
    hung_and_eof();
    #[cfg(unix)]
    detached_stdout();
    sequence();
}
