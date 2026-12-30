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
        let dir = Fixture::new();
        let mut servers = json!({});
        for &(alias, _, idle) in peers {
            let cwd = dir.0.path().join(alias);
            fs::create_dir(&cwd).unwrap();
            servers[alias] = json!({
                "server_name":"test-peer", "command":env::current_exe().unwrap(),
                "args":["--peer"], "cwd":cwd, "allow":["echo","hang"],
                "idle_ms":idle, "timeout_ms":1200
            });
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
        let mut child = Command::new(bin())
            .current_dir(dir.0.path())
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
        let reader = BufReader::new(child.stdout.take().unwrap());
        Self { child, reader, dir }
    }

    fn call(&mut self, tool: &str) -> Value {
        writeln!(
            self.child.stdin.as_mut().unwrap(),
            "{}",
            json!({"tool":tool})
        )
        .unwrap();
        let mut line = String::new();
        self.reader.read_line(&mut line).unwrap();
        serde_json::from_str(&line).unwrap()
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
