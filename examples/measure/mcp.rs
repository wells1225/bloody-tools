use super::{finish, stats};
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    env, fs,
    io::{BufRead, BufReader, Write},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    time::Instant,
};

#[cfg(windows)]
fn resident(child: &Child) -> u64 {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::System::ProcessStatus::{
        GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS,
    };
    let mut usage = PROCESS_MEMORY_COUNTERS::default();
    // This sample uses a live child. Its working set can fall below the peak.
    unsafe {
        assert_ne!(
            GetProcessMemoryInfo(
                child.as_raw_handle(),
                &mut usage,
                size_of_val(&usage) as u32
            ),
            0
        );
    }
    (usage.WorkingSetSize / 1024) as u64
}

#[cfg(target_os = "linux")]
fn resident(child: &Child) -> u64 {
    fs::read_to_string(format!("/proc/{}/status", child.id()))
        .unwrap()
        .lines()
        .find_map(|s| s.strip_prefix("VmRSS:"))
        .unwrap()
        .split_whitespace()
        .next()
        .unwrap()
        .parse()
        .unwrap()
}

#[cfg(not(any(windows, target_os = "linux")))]
fn resident(_: &Child) -> u64 {
    0
}

struct Trial {
    catalog: Option<PathBuf>,
    full: bool,
    expected: BTreeSet<String>,
    list_bytes: usize,
    launch: Vec<u64>,
    total: Vec<u64>,
    idle: Vec<u64>,
    round_trip: Vec<u64>,
    after: Vec<u64>,
    peak: Vec<u64>,
}

impl Trial {
    fn new(catalog: Option<PathBuf>, full: bool) -> Self {
        let mut expected: BTreeSet<String> = if full {
            [
                "ls", "find", "du", "grep", "read", "stat", "count", "hash", "diff", "json",
                "jsonl",
            ]
            .map(|s| format!("bloody_tools_{s}"))
            .into()
        } else {
            ["bloody_tools_help".into(), "bloody_tools_run".into()].into()
        };
        if let Some(path) = &catalog {
            let config: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
            for (alias, server) in config["servers"].as_object().unwrap() {
                for key in if full {
                    &["tools", "actions"][..]
                } else {
                    &["tools"][..]
                } {
                    if let Some(entries) = server[key].as_object() {
                        for name in entries.keys() {
                            assert!(expected.insert(format!("{alias}__{name}")));
                        }
                    }
                }
            }
        }
        Self {
            catalog,
            full,
            expected,
            list_bytes: 0,
            launch: vec![],
            total: vec![],
            idle: vec![],
            round_trip: vec![],
            after: vec![],
            peak: vec![],
        }
    }

    fn run(&mut self, exe: &Path, dir: &Path, prime: bool) {
        let mut cmd = Command::new(exe);
        cmd.current_dir(dir)
            .arg("mcp")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped());
        if self.full {
            cmd.arg("--full");
        }
        if let Some(path) = &self.catalog {
            cmd.arg("--catalog").arg(path);
        }
        let init = json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"measure","version":"1"}}}).to_string();
        let ready = json!({"jsonrpc":"2.0","method":"notifications/initialized"}).to_string();
        let list = json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}).to_string();
        let args = json!({"path":"fixture.json","pointer":"/build/name"});
        let params = if self.full {
            json!({"name":"bloody_tools_json","arguments":args})
        } else {
            json!({"name":"bloody_tools_run","arguments":{"tool":"json","args":args}})
        };
        let call =
            json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":params}).to_string();
        let mut hello = String::new();
        let mut tools = String::new();
        let mut reply = String::new();
        let start = Instant::now();
        let mut child = cmd.spawn().unwrap();
        let mut input = child.stdin.take().unwrap();
        let mut output = BufReader::new(child.stdout.take().unwrap());
        writeln!(input, "{init}").unwrap();
        output.read_line(&mut hello).unwrap();
        writeln!(input, "{ready}\n{list}").unwrap();
        output.read_line(&mut tools).unwrap();
        let launch = start.elapsed().as_micros() as u64;
        writeln!(input, "{call}").unwrap();
        output.read_line(&mut reply).unwrap();
        let total = start.elapsed().as_micros() as u64;
        let idle = resident(&child);
        let parsed = |s: &str| serde_json::from_str::<Value>(s).unwrap();
        assert_eq!(
            parsed(&hello)["result"]["serverInfo"]["name"],
            "bloody-tools"
        );
        let response = parsed(&tools);
        let all = response["result"]["tools"].as_array().unwrap();
        assert_eq!(all.len(), self.expected.len());
        for t in all {
            assert!(self.expected.contains(t["name"].as_str().unwrap()));
            assert_eq!(t["inputSchema"]["type"], "object");
        }
        let check = |reply: &str, id: u64| {
            let result = parsed(reply);
            assert_eq!(result["id"], id);
            assert_eq!(result["result"]["isError"], false);
            let value = parsed(result["result"]["content"][0]["text"].as_str().unwrap());
            assert_eq!(value, json!({"data":"checked","ok":true,"truncated":false}));
        };
        check(&reply, 3);
        for id in 4..104 {
            let request =
                json!({"jsonrpc":"2.0","id":id,"method":"tools/call","params":params}).to_string();
            let mut response = String::new();
            let t = Instant::now();
            writeln!(input, "{request}").unwrap();
            input.flush().unwrap();
            output.read_line(&mut response).unwrap();
            let ns = t.elapsed().as_nanos() as u64;
            check(&response, id);
            if !prime {
                self.round_trip.push(ns);
            }
        }
        let after = resident(&child);
        drop(input);
        let (status, _, peak) = finish(&mut child);
        assert!(status.success());
        if prime {
            self.list_bytes = tools.len();
        } else {
            assert_eq!(self.list_bytes, tools.len());
            self.launch.push(launch);
            self.total.push(total);
            self.idle.push(idle);
            self.after.push(after);
            self.peak.push(peak);
        }
    }
}

pub(super) fn measure(exe: &Path, dir: &Path, n: usize) {
    let catalog = env::var_os("BLOODY_TOOLS_MEASURE_CATALOG")
        .map(|s| PathBuf::from(s).canonicalize().unwrap());
    let mut modes = vec![Trial::new(None, false), Trial::new(None, true)];
    if catalog.is_some() {
        modes.push(Trial::new(catalog.clone(), false));
        modes.push(Trial::new(catalog, true));
    }
    for i in 0..=n {
        for trial in &mut modes {
            trial.run(exe, dir, i == 0)
        }
        modes.reverse();
    }
    for mut t in modes {
        println!(
            "{}",
            json!({"case":"mcp","n":n,"full":t.full,"catalog":t.catalog.is_some(),
            "tool_count":t.expected.len(),"list_bytes":t.list_bytes,
            "through_list_us":stats(&mut t.launch),"through_first_call_us":stats(&mut t.total),
            "repeat_n":t.round_trip.len(),"round_trip_ns":stats(&mut t.round_trip),
            "after_repeats_kib":stats(&mut t.after),
            "idle_kib":stats(&mut t.idle),"peak_kib":stats(&mut t.peak),"failures":0})
        );
    }
}
