//! Run against a release binary. See docs/plans.md for the measurement boundary.
use bloody_tools::plan::{Plan, blood_witness::verify_with_blood};
use serde_json::{Value, json};
use std::{
    env, fs,
    io::{BufRead, BufReader, Write},
    path::Path,
    process::{Child, ChildStdin, ChildStdout, Command, Stdio},
    time::Instant,
};

struct Session {
    child: Child,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
    id: usize,
    bytes: usize,
}

impl Session {
    fn open(exe: &Path, root: &Path, flags: &[&str]) -> Self {
        let mut child = Command::new(exe)
            .current_dir(root)
            .args(flags)
            .arg("mcp")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut s = Self {
            input: child.stdin.take().unwrap(),
            output: BufReader::new(child.stdout.take().unwrap()),
            child,
            id: 0,
            bytes: 0,
        };
        let init=s.request("initialize",json!({"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"plan_bench","version":"1"}}));
        assert_eq!(init["serverInfo"]["name"], "bloody-tools");
        s.send(json!({"jsonrpc":"2.0","method":"notifications/initialized"}));
        s
    }
    fn send(&mut self, message: Value) {
        writeln!(self.input, "{message}").unwrap();
        self.input.flush().unwrap();
    }
    fn request(&mut self, method: &str, params: Value) -> Value {
        self.id += 1;
        self.send(json!({"jsonrpc":"2.0","id":self.id,"method":method,"params":params}));
        let mut line = String::new();
        self.bytes += self.output.read_line(&mut line).unwrap();
        let mut response: Value =
            serde_json::from_str(&line).expect("missing or malformed MCP reply");
        assert_eq!(response["id"], self.id);
        assert!(response.get("error").is_none(), "{response}");
        response["result"].take()
    }
    fn call(&mut self, name: &str, args: Value, expected_error: bool) -> Value {
        let result = self.request("tools/call", json!({"name":name,"arguments":args}));
        assert_eq!(result["isError"], expected_error, "{result}");
        let wire: Value =
            serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(wire["ok"], !expected_error, "{wire}");
        wire
    }
    fn run(&mut self, tool: &str, args: Value) -> Value {
        let mut r = self.call("bloody_tools_run", json!({"tool":tool,"args":args}), false);
        assert_eq!(r["truncated"], false);
        r["data"].take()
    }
    fn close(mut self) {
        drop(self.input);
        assert!(self.child.wait().unwrap().success());
    }
}

fn fixture(root: &Path) -> Value {
    let neighbor = format!("{} NEXT", "x".repeat(500));
    fs::create_dir(root.join("items")).unwrap();
    for (name, body) in [
        ("notes", "one\ntwo\nlast\n"),
        ("faults", &format!("before\nF.7\n{neighbor}\nafter\n")),
        ("config", r#"{"release":{"id":17}}"#),
        ("events", "{\"ok\":true}\n{\"ok\":false}\n{\"ok\":true}\n"),
        ("old", "red\n"),
        ("new", "blue\n"),
        ("items/a", "alpha"),
        ("items/b", "beta"),
        ("items/c", "gamma"),
    ] {
        fs::write(root.join(name), body).unwrap();
    }
    json!({"tail":"last\n","match":[true,neighbor],"id":17,"count":2,
           "diff":"--- old\n+++ new\n@@ -1 +1 @@\n-red\n+blue\n","items":["alpha","beta","gamma"]})
}

fn plain(s: &mut Session) -> Value {
    let notes = s.run("read", json!({"path":"notes","tail":1}));
    let hits = s.run("grep", json!({"path":"faults","pattern":"F.7","context":1}));
    let hit = &hits[0];
    assert_eq!(hit["context_clipped"], true);
    let line = hit["line"].as_u64().unwrap() + 1;
    let next = s.run("read", json!({"path":hit["path"],"start":line,"end":line}));
    let id = s.run("json", json!({"path":"config","pointer":"/release/id"}));
    let count = s.run(
        "jsonl",
        json!({"path":"events","where":"/ok","equals_json":"true","count":true}),
    );
    let diff = s.run("diff", json!({"left":"old","right":"new"}));
    let paths = s.run("find", json!({"path":"items"}));
    let items: Vec<_> = paths
        .as_array()
        .unwrap()
        .iter()
        .map(|path| s.run("read", json!({"path":path}))["text"].take())
        .collect();
    json!({"tail":notes["text"],"match":[hit["context_clipped"],next["text"].as_str().unwrap().trim()],
        "id":id,"count":count,"diff":diff["diff"],"items":items})
}

fn workload() -> Value {
    let call =
        |id: &str, tool: &str, args: Value| json!({"op":"call","id":id,"tool":tool,"args":args});
    let line = json!({"$add":[{"$ref":"g.data[0].line"},1]});
    json!({"version":1,"needs":["read"],"steps":[
        call("tail","read",json!({"path":"notes","tail":1})),
        call("g","grep",json!({"path":"faults","pattern":"F.7","context":1})),
        call("next","read",json!({"path":{"$ref":"g.data[0].path"},"start":line,"end":line})),
        call("config","json",json!({"path":"config","pointer":"/release/id"})),
        call("events","jsonl",json!({"path":"events","where":"/ok","equals_json":"true","count":true})),
        call("patch","diff",json!({"left":"old","right":"new"})),
        call("paths","find",json!({"path":"items"})),
        {"op":"for_each","id":"items","item":"path","over":{"$ref":"paths.data"},"max_iters":3,
         "steps":[call("item","read",json!({"path":{"$ref":"path"}}))],"collect":{"$ref":"item.data.text"}}
    ],"output":{"tail":{"$ref":"tail.data.text"},"match":[{"$ref":"g.data[0].context_clipped"},{"$trim":{"$ref":"next.data.text"}}],
        "id":{"$ref":"config.data"},"count":{"$ref":"events.data"},"diff":{"$ref":"patch.data.diff"},"items":{"$ref":"items"}}})
}

fn distribution(mut samples: Vec<f64>) -> Value {
    samples.sort_by(f64::total_cmp);
    let n = samples.len();
    let median = (samples[(n - 1) / 2] + samples[n / 2]) / 2.;
    json!({"median":median,"range":[samples[0],samples[n-1]]})
}

#[derive(Default)]
struct Measurements {
    wall: Vec<f64>,
    bytes: Vec<f64>,
}
impl Measurements {
    fn trial(
        &mut self,
        s: &mut Session,
        calls: usize,
        run: impl FnOnce(&mut Session) -> Value,
    ) -> Value {
        let before = s.id;
        s.bytes = 0;
        let start = Instant::now();
        let answer = run(s);
        self.wall.push(start.elapsed().as_micros() as f64 / 1000.);
        self.bytes.push(s.bytes as f64);
        assert_eq!(s.id - before, calls);
        answer
    }
    fn summary(self, calls: usize, native: usize) -> Value {
        json!({"mcp_calls_per_trial":calls,"native_calls_per_trial":native,
          "reply_bytes":distribution(self.bytes),"wall_ms":distribution(self.wall)})
    }
}

fn main() {
    const USAGE: &str = "plan_bench <bloody-tools-exe> [trials] [--blood-compiler PATH]";
    let mut args = env::args_os().skip(1).peekable();
    let exe = fs::canonicalize(args.next().expect(USAGE)).expect("bloody-tools executable");
    let trials: usize = if args.peek().is_some_and(|s| s != "--blood-compiler") {
        args.next().unwrap().to_str().unwrap().parse().expect(USAGE)
    } else {
        15
    };
    assert!(trials >= 5, "Use at least 5 trials");
    let compiler = args.next().map(|flag| {
        assert_eq!(flag, "--blood-compiler", "{USAGE}");
        fs::canonicalize(args.next().expect(USAGE)).expect("Blood compiler")
    });
    assert!(args.next().is_none(), "{USAGE}");
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let expected = fixture(root);
    let plan = workload();
    let mut a = Session::open(&exe, root, &[]);
    let mut b = Session::open(&exe, root, &["--allow-plans"]);
    let mut plain_stats = Measurements::default();
    let mut plans = Measurements::default();
    let mut verify = Vec::new();
    for _ in 0..trials {
        assert_eq!(plain_stats.trial(&mut a, 10, plain), expected);
        let reply = plans.trial(&mut b, 1, |s| {
            s.call("bloody_tools_plan", json!({"plan":plan}), false)
        });
        assert_eq!(reply["data"]["output"], expected);
        let stats = &reply["data"]["stats"];
        assert_eq!(stats["tool_calls"], 10);
        verify.push(stats["verify_us"].as_f64().unwrap());
    }
    a.close();
    b.close();
    let mut rejection = Measurements::default();
    let mut c = Session::open(&exe, root, &["--allow-plans", "--allow-write"]);
    let unsafe_plan = json!({"version":1,"needs":["read","write"],"steps":[
        {"op":"call","id":"save","tool":"write","args":{"path":"sentinel","content":"bad","apply":true}},
        {"op":"call","id":"out","tool":"read","args":{"path":"../outside"}}
    ],"output":null});
    for _ in 0..trials {
        let reply = rejection.trial(&mut c, 1, |s| {
            s.call("bloody_tools_plan", json!({"plan":unsafe_plan}), true)
        });
        assert_eq!(reply["error"]["code"], "denied", "{reply}");
        assert!(
            reply["error"]["message"]
                .as_str()
                .unwrap()
                .contains("Step out (read)")
        );
        assert!(!root.join("sentinel").try_exists().unwrap());
    }
    c.close();
    let mut report = json!({"trials":trials,"errors":0,"plain":plain_stats.summary(10,10),
        "plan":plans.summary(1,10),"verify_us":distribution(verify),
        "rejected":rejection.summary(1,0)});
    report["rejected"]["sentinel_writes"] = json!(0);
    report["rejected"]["steps_executed"] = json!(0);
    if let Some(exe) = compiler {
        let parsed = Plan::parse(&serde_json::to_vec(&plan).unwrap()).unwrap();
        let effects = parsed.needs.iter().cloned().collect();
        let mut times = vec![];
        for _ in 0..trials {
            let start = Instant::now();
            verify_with_blood(&exe, &parsed, &effects).unwrap();
            times.push(start.elapsed().as_micros() as f64 / 1000.);
        }
        report["blood_witness_ms"] = distribution(times);
    }
    println!("{}", serde_json::to_string_pretty(&report).unwrap());
}
