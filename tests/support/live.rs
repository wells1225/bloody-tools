use super::{Fixture, bin};
use serde_json::{Value, json};
use std::{
    env, fs,
    io::{BufRead, BufReader, Write},
    process::{Child, ChildStdout, Command, Stdio},
    time::{Duration, Instant},
};

struct Session {
    child: Child,
    reader: BufReader<ChildStdout>,
    dir: Fixture,
}

impl Session {
    fn new(limit: usize, peers: &[(&str, &str, u64)]) -> Self {
        Self::open(limit, peers, &["rpc", "--trust-workspace-programs"])
    }

    fn open(limit: usize, peers: &[(&str, &str, u64)], flags: &[&str]) -> Self {
        let dir = Fixture::new();
        dir.file("work/lines", "b\na\n");
        let mut servers = json!({});
        for &(alias, _, idle) in peers {
            let cwd = dir.0.path().join(alias);
            fs::create_dir(&cwd).unwrap();
            servers[alias] = json!({
                "server_name":"test-peer", "command":env::current_exe().unwrap(),
                "args":["--peer"], "cwd":cwd, "allow":["echo","hang"],
                "idle_ms":idle, "timeout_ms":1200
            });
            if alias == "gw" {
                servers[alias] = json!({
                    "server_name":"t3-tool-gateway", "command":env::current_exe().unwrap(),
                    "args":["--gateway"], "cwd":cwd, "cache_gateway":true,
                    "allow":["tool_search","tool_describe","tool_call"]
                });
            }
        }
        dir.file(
            "source.json",
            json!({"version":1,"max_live":limit,"servers":servers}).to_string(),
        );
        let indexed = dir.value(&["index", "source.json", "catalog.json"]);
        assert_eq!(indexed["ok"], true, "{indexed}");
        for &(alias, mode, _) in peers {
            dir.file(&format!("{alias}/events"), "");
            dir.file(&format!("{alias}/mode"), mode);
        }
        let mut cmd = Command::new(bin());
        if !flags.contains(&"--trust-workspace-programs") && !flags.contains(&"--root") {
            cmd.args(["--root", "work"]);
        }
        if flags.contains(&"--blood") {
            let tools = dir.0.path().join("bin");
            fs::create_dir(&tools).unwrap();
            fs::copy(
                env::current_exe().unwrap(),
                tools.join(format!("bsort{}", env::consts::EXE_SUFFIX)),
            )
            .unwrap();
            cmd.arg("--blood").arg(tools);
        }
        let mut child = cmd
            .current_dir(dir.0.path())
            .args(flags.iter().filter(|&&f| f != "--blood"))
            .args(["--catalog", "catalog.json"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let reader = BufReader::new(child.stdout.take().unwrap());
        Self { child, reader, dir }
    }

    fn send(&mut self, frame: Value) -> Value {
        writeln!(self.child.stdin.as_mut().unwrap(), "{frame}").unwrap();
        let mut line = String::new();
        self.reader.read_line(&mut line).unwrap();
        serde_json::from_str(&line).unwrap()
    }

    fn call(&mut self, tool: &str) -> Value {
        self.send(json!({"tool":tool}))
    }

    fn help(&mut self, alias: &str) {
        let reply = self.send(json!({"tool":"help","args":{"name":format!("{alias}__echo")}}));
        assert_eq!(reply["ok"], true, "{reply}");
    }

    fn wait_for(&self, alias: &str, event: &str) {
        let deadline = Instant::now() + Duration::from_secs(3);
        while !self.events(alias).lines().any(|line| line == event) {
            assert!(
                Instant::now() < deadline,
                "{alias}: expected {event}, got {}",
                self.events(alias)
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn echo(&mut self, alias: &str) -> u64 {
        let reply = self.call(&format!("{alias}__echo"));
        assert_eq!(reply["ok"], true, "{reply}");
        reply["data"]["structuredContent"]["pid"].as_u64().unwrap()
    }

    fn events(&self, alias: &str) -> String {
        fs::read_to_string(self.dir.0.path().join(alias).join("events")).unwrap()
    }

    fn unlocked(&self, path: &str) {
        let file = fs::File::open(self.dir.0.path().join(path)).unwrap();
        let deadline = Instant::now() + Duration::from_secs(2);
        while file.try_lock().is_err() {
            assert!(Instant::now() < deadline, "{path} still locked");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn close(&mut self) -> Duration {
        let start = Instant::now();
        drop(self.child.stdin.take());
        assert!(self.child.wait().unwrap().success());
        start.elapsed()
    }
}

fn reuse_and_failure() {
    let mut s = Session::new(
        2,
        &[("a", "with-helper", 10000), ("b", "with-helper", 10000)],
    );
    let a = s.echo("a");
    let b = s.echo("b");
    assert_eq!(a, s.echo("a"));
    assert_eq!(b, s.echo("b"));
    s.close();
    for alias in ["a", "b"] {
        assert_eq!(s.events(alias), "start\necho\necho\nstop\n");
        s.unlocked(&format!("{alias}/helper.lock"));
    }

    let mut s = Session::new(2, &[("a", "with-helper", 10000), ("b", "", 10000)]);
    let a = s.echo("a");
    s.echo("b");
    let reply = s.call("b__hang");
    assert_eq!(reply["error"]["code"], "timeout", "{reply}");
    assert_eq!(reply["error"]["outcome_unknown"], true);
    assert_eq!(s.events("b"), "start\necho\nhang\n");
    s.unlocked("b/helper.lock");
    assert_eq!(a, s.echo("a"));
    s.close();
    s.unlocked("a/helper.lock");
}

const WARM: &[&str] = &["rpc", "--speculative-prewarm"];

fn compact_help() {
    for (alias, args) in [
        ("a", json!({"name":"a__echo"})),
        ("a", json!({"query":"echo the input"})),
        ("gw", json!({"name":"gw__pack.action26"})),
    ] {
        let mut s = Session::open(
            1,
            &[(alias, "warm", 10000)],
            &["mcp", "--speculative-prewarm"],
        );
        let init = s.send(super::req(
            1,
            "initialize",
            json!({"protocolVersion":"2025-11-25"}),
        ));
        assert_eq!(init["result"]["serverInfo"]["name"], "bloody-tools");
        writeln!(
            s.child.stdin.as_mut().unwrap(),
            "{}",
            json!({"jsonrpc":"2.0","method":"notifications/initialized"})
        )
        .unwrap();
        let list = s.send(super::req(2, "tools/list", json!({})));
        assert!(list["result"]["tools"].is_array());
        for args in [
            json!({}),
            json!({"query":"  "}),
            json!({"name":"read"}),
            json!({"name":"a__missing"}),
            json!({"name":"a__echo","query":"echo"}),
        ] {
            s.send(super::req(
                3,
                "tools/call",
                json!({"name":"bloody_tools_help","arguments":args}),
            ));
        }
        std::thread::sleep(Duration::from_millis(150));
        assert_eq!(s.events(alias), "");
        let reply = s.send(super::req(
            4,
            "tools/call",
            json!({"name":"bloody_tools_help","arguments":args}),
        ));
        assert_eq!(reply["result"]["isError"], false, "{reply}");
        s.wait_for(alias, "start");
        let (call, expected) = if alias == "gw" {
            (
                json!({"name":"gw__tool_call","arguments":{"toolId":"pack.action26","reason":"testing","args":{}}}),
                "start\ntool_describe\ntool_call\n",
            )
        } else {
            s.wait_for(alias, "listed");
            (json!({"name":"a__echo"}), "start\nlisted\necho\nstop\n")
        };
        assert!(!s.events(alias).contains("tool_"));
        let reply = s.send(super::req(5, "tools/call", call));
        assert_eq!(reply["result"]["isError"], false, "{reply}");
        s.close();
        assert_eq!(s.events(alias), expected);
    }
}

pub(super) fn prewarm_workspace_policy() {
    let peers = &[("a", "warm", 10000)];
    let mut flags = vec!["rpc", "--speculative-prewarm", "--root", "a"];
    let mut s = Session::open(1, peers, &flags);
    s.send(json!({"tool":"help","args":{"name":"a__echo"}}));
    assert_eq!(s.call("a__echo")["error"]["code"], "unknown_tool");
    s.close();
    assert_eq!(s.events("a"), "");

    flags.push("--trust-workspace-programs");
    let mut s = Session::open(1, peers, &flags);
    s.help("a");
    s.wait_for("a", "listed");
    assert_eq!(s.events("a"), "start\nlisted\n");
    s.echo("a");
    s.close();
    assert_eq!(s.events("a"), "start\nlisted\necho\nstop\n");
}

pub(super) fn prewarm() {
    compact_help();
    for (flags, idle) in [(&["rpc"][..], 10000), (WARM, 0)] {
        let mut s = Session::open(1, &[("a", "", idle)], flags);
        s.help("a");
        s.close();
        assert_eq!(s.events("a"), "");
    }
    let peers = &[("a", "warm", 10000), ("b", "warm", 10000)];

    let mut s = Session::open(1, &[("a", "warm", 300)], WARM);
    s.help("a");
    s.wait_for("a", "stop");
    s.help("a");
    s.echo("a");
    s.close();
    assert_eq!(
        s.events("a"),
        "start\nlisted\nstop\nstart\nlisted\necho\nstop\n"
    );

    let mut s = Session::open(1, &[("a", "exit", 10000)], WARM);
    s.help("a");
    s.wait_for("a", "start");
    let r = s.call("a__echo");
    assert_eq!(r["error"]["outcome_unknown"], true, "{r}");
    s.close();
    assert_eq!(s.events("a"), "start\necho\n");

    let mut s = Session::open(1, peers, WARM);
    for query in ["echo", "echo the input", "read", ""] {
        let r = s.send(json!({"tool":"help","args":{"query":query}}));
        assert_eq!(r["ok"], true);
    }
    s.close();
    assert_eq!(s.events("a"), "");
    assert_eq!(s.events("b"), "");

    let mut s = Session::open(1, &[("a", "slow-warm", 10000)], WARM);
    s.help("a");
    s.wait_for("a", "handshake");
    assert_eq!(s.events("a"), "start\nhandshake\n");
    s.echo("a");
    s.close();
    assert_eq!(s.events("a"), "start\nhandshake\nlisted\necho\nstop\n");

    let mut s = Session::open(1, peers, WARM);
    let a = s.echo("a");
    s.help("b");
    assert_eq!(s.echo("a"), a);
    s.close();
    assert_eq!(s.events("b"), "");

    let mut s = Session::open(
        2,
        &[("a", "", 10000), ("b", "stall", 10000), ("c", "", 10000)],
        WARM,
    );
    let a = s.echo("a");
    s.help("b");
    s.wait_for("b", "handshake");
    s.echo("c");
    s.unlocked("b/peer.lock");
    assert_eq!(s.echo("a"), a);
    s.close();

    for (mode, code) in [
        ("wrong", "backend_identity"),
        ("changed", "catalog_changed"),
    ] {
        let mut s = Session::open(1, &[("a", mode, 10000)], WARM);
        s.help("a");
        s.wait_for("a", "start");
        let r = s.call("a__echo");
        assert_eq!(r["error"]["code"], code, "{r}");
        assert_ne!(r["error"]["outcome_unknown"], true);
        s.help("a");
        s.close();
        assert_eq!(s.events("a").matches("start").count(), 2);
        assert!(!s.events("a").contains("echo"));
    }

    let mut s = Session::open(1, &[("a", "stall", 350)], WARM);
    s.help("a");
    s.wait_for("a", "handshake");
    s.dir.file("a/mode", "");
    s.echo("a");
    s.unlocked("a/peer.lock");
    s.close();
    assert_eq!(s.events("a"), "start\nhandshake\nstart\necho\nstop\n");

    let mut s = Session::open(
        1,
        &[("a", "stall", 10000)],
        &["rpc", "--speculative-prewarm", "--blood"],
    );
    s.help("a");
    s.wait_for("a", "handshake");
    let r = s.send(json!({"tool":"sort","args":{"path":"lines"}}));
    assert_eq!(r["ok"], true, "{r}");
    s.unlocked("a/peer.lock");
    s.close();

    let mut s = Session::open(2, peers, WARM);
    s.help("a");
    s.wait_for("a", "listed");
    s.help("b");
    s.close();
    s.unlocked("a/peer.lock");
    assert_eq!(s.events("a"), "start\nlisted\nstop\n");
    assert_eq!(s.events("b"), "");
}

fn eviction() {
    let mut s = Session::new(
        2,
        &[
            ("a", "", 10000),
            ("b", "", 10000),
            ("c", "", 10000),
            ("d", "", 0),
        ],
    );
    let a = s.echo("a");
    s.echo("b");
    assert_eq!(a, s.echo("a"));
    s.echo("c");
    assert_eq!(s.events("b"), "start\necho\nstop\n");
    assert_eq!(a, s.echo("a"));
    s.echo("d");
    assert_eq!(s.events("c"), "start\necho\nstop\n");
    assert_eq!(s.events("d"), "start\necho\nstop\n");
    s.echo("d");
    assert_eq!(s.events("d"), "start\necho\nstop\n".repeat(2));
    assert_eq!(a, s.echo("a"));
    s.close();
}

fn ended_entry() {
    let mut s = Session::new(2, &[("a", "", 10000), ("b", "", 200), ("c", "", 10000)]);
    let a = s.echo("a");
    s.echo("b");
    let deadline = Instant::now() + Duration::from_secs(4);
    while !s.events("b").ends_with("stop\n") {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(10));
    }
    s.echo("c");
    assert_eq!(a, s.echo("a"));
    s.echo("b");
    assert_eq!(s.events("b").matches("start").count(), 2);
    s.close();
}

fn launcher_handoff() {
    for limit in [1, 2] {
        for eof in [false, true] {
            let idle = if eof { 10000 } else { 400 };
            let mut s = Session::new(
                limit,
                &[("a", "launcher", idle), ("b", "", 10000), ("c", "", 10000)],
            );
            let pid = s.echo("a");
            for other in ["b", "c"] {
                if limit == 2 {
                    s.echo(other);
                }
                assert_eq!(s.echo("a"), pid);
            }
            assert_eq!(s.echo("a"), pid);
            assert_eq!(s.events("a"), "launch\nstart\necho\necho\necho\necho\n");
            if eof {
                drop(s.child.stdin.take());
            }
            s.unlocked("a/peer.lock");
            s.unlocked("a/helper.lock");
            s.close();
        }
    }
}

fn crash_between_calls() {
    let mut s = Session::new(2, &[("a", "", 10000), ("b", "crash-after-reply", 10000)]);
    let a = s.echo("a");
    s.echo("b");
    s.dir.file("b/mode", "");
    let reply = s.call("b__echo");
    assert_eq!(reply["ok"], false, "{reply}");
    assert_eq!(reply["error"]["outcome_unknown"], true, "{reply}");
    assert_eq!(s.events("b"), "start\necho\n");
    s.echo("b");
    assert_eq!(s.events("b"), "start\necho\nstart\necho\n");
    assert_eq!(a, s.echo("a"));
    s.close();
}

fn shutdown(aliases: &[&str]) -> Duration {
    let peers = aliases
        .iter()
        .map(|&a| (a, "slow-exit", 10000))
        .collect::<Vec<_>>();
    let mut s = Session::new(peers.len(), &peers);
    for alias in aliases {
        s.echo(alias);
    }
    let elapsed = s.close();
    for alias in aliases {
        assert_eq!(s.events(alias), "start\necho\nclosing\n");
        s.unlocked(&format!("{alias}/peer.lock"));
    }
    elapsed
}

pub(super) fn test() {
    reuse_and_failure();
    eviction();
    ended_entry();
    launcher_handoff();
    crash_between_calls();
    let one = shutdown(&["a"]);
    let many = shutdown(&["a", "b", "c", "d", "e"]);
    assert!(
        many < one + Duration::from_millis(250),
        "one {one:?}, five {many:?}"
    );
}
