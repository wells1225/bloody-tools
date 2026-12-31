//! Build the release binary and this example together. Run from the checkout
//! with the absolute path to node.exe as the sole argument.
#[cfg(not(windows))]
fn main() {
    eprintln!("prewarm_bench requires Windows job accounting");
}

#[cfg(windows)]
fn main() {
    bench::run();
}

#[cfg(windows)]
mod bench {
    use serde_json::{Value, json};
    use std::{
        env, fs,
        io::{self, BufRead, BufReader, Write},
        os::windows::{
            io::{AsRawHandle, FromRawHandle, OwnedHandle},
            process::CommandExt,
        },
        path::{Path, PathBuf},
        process::{Child, ChildStdout, Command, Stdio},
        ptr, thread,
        time::{Duration, Instant},
    };
    use windows_sys::Win32::System::{JobObjects::*, Threading::CREATE_NO_WINDOW};

    struct Tree(OwnedHandle);

    impl Tree {
        fn track(child: &Child) -> Self {
            // The proxy is waiting for initialize. Attach it before it can launch Node.
            unsafe {
                let raw = CreateJobObjectW(ptr::null(), ptr::null());
                assert!(!raw.is_null(), "{}", io::Error::last_os_error());
                let job = OwnedHandle::from_raw_handle(raw);
                let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
                limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
                assert_ne!(
                    SetInformationJobObject(
                        raw,
                        JobObjectExtendedLimitInformation,
                        ptr::from_ref(&limits).cast(),
                        size_of_val(&limits) as u32
                    ),
                    0
                );
                assert_ne!(
                    AssignProcessToJobObject(raw, child.as_raw_handle()),
                    0,
                    "{}",
                    io::Error::last_os_error()
                );
                Self(job)
            }
        }

        fn accounting(&self) -> JOBOBJECT_BASIC_ACCOUNTING_INFORMATION {
            let mut info = JOBOBJECT_BASIC_ACCOUNTING_INFORMATION::default();
            unsafe {
                assert_ne!(
                    QueryInformationJobObject(
                        self.0.as_raw_handle(),
                        JobObjectBasicAccountingInformation,
                        ptr::from_mut(&mut info).cast(),
                        size_of_val(&info) as u32,
                        ptr::null_mut()
                    ),
                    0
                );
            }
            info
        }

        fn peak_mib(&self) -> f64 {
            let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            unsafe {
                assert_ne!(
                    QueryInformationJobObject(
                        self.0.as_raw_handle(),
                        JobObjectExtendedLimitInformation,
                        ptr::from_mut(&mut info).cast(),
                        size_of_val(&info) as u32,
                        ptr::null_mut()
                    ),
                    0
                );
            }
            assert!(info.PeakJobMemoryUsed > 0);
            info.PeakJobMemoryUsed as f64 / 1048576.
        }
    }

    struct Session {
        child: Child,
        stdout: BufReader<ChildStdout>,
        tree: Tree,
        id: u32,
    }

    impl Session {
        fn open(bin: &Path, dir: &Path, warm: bool) -> Self {
            let mut cmd = Command::new(bin);
            cmd.current_dir(dir)
                .args(["mcp", "--root", "work", "--catalog", "catalog.json"]);
            if warm {
                cmd.arg("--speculative-prewarm");
            }
            let mut child = cmd
                .creation_flags(CREATE_NO_WINDOW)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
                .unwrap();
            let tree = Tree::track(&child);
            let stdout = BufReader::new(child.stdout.take().unwrap());
            let mut s = Self {
                child,
                stdout,
                tree,
                id: 0,
            };
            let (init, _) = s.exchange(
                "initialize",
                json!({"protocolVersion":"2025-11-25","capabilities":{},
                "clientInfo":{"name":"prewarm-bench","version":"1"}}),
            );
            assert_eq!(init["serverInfo"]["name"], "bloody-tools");
            assert_eq!(init["protocolVersion"], "2025-11-25");
            writeln!(
                s.child.stdin.as_mut().unwrap(),
                "{}",
                json!({"jsonrpc":"2.0","method":"notifications/initialized"})
            )
            .unwrap();
            let (list, _) = s.exchange("tools/list", json!({}));
            for name in [
                "bloody_tools_help",
                "bloody_tools_run",
                "warden__delta_scan",
                "memory__search_nodes",
            ] {
                assert!(
                    list["tools"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .any(|t| t["name"] == name)
                );
            }
            assert!(events(&dir.join("events")).is_empty());
            s
        }

        fn exchange(&mut self, method: &str, params: Value) -> (Value, Duration) {
            self.id += 1;
            let frame = json!({"jsonrpc":"2.0","id":self.id,"method":method,"params":params});
            let mut line = String::new();
            let start = Instant::now();
            writeln!(self.child.stdin.as_mut().unwrap(), "{frame}").unwrap();
            self.stdout.read_line(&mut line).unwrap();
            let elapsed = start.elapsed();
            let mut reply: Value = serde_json::from_str(&line).unwrap();
            assert_eq!(reply["jsonrpc"], "2.0");
            assert_eq!(reply["id"], self.id);
            assert!(
                reply["result"].is_object() && reply.get("error").is_none(),
                "{reply}"
            );
            (reply["result"].take(), elapsed)
        }

        fn call(&mut self, name: &str, args: Value) -> (String, Duration) {
            let (reply, elapsed) =
                self.exchange("tools/call", json!({"name":name,"arguments":args}));
            assert_eq!(reply["isError"], false, "{reply}");
            assert_eq!(reply["content"][0]["type"], "text");
            (
                reply["content"][0]["text"].as_str().unwrap().to_owned(),
                elapsed,
            )
        }

        fn native(&mut self, tool: &str, args: Value) {
            let (text, _) = self.call("bloody_tools_run", json!({"tool":tool,"args":args}));
            let value: Value = serde_json::from_str(&text).unwrap();
            assert_eq!(value["ok"], true, "{value}");
            assert!(text.contains("fn changed() {}"), "{value}");
        }
    }

    fn catalog(bin: &Path, node: &Path, dir: &Path, delay: u64, alloc: u64) {
        fs::create_dir(dir.join("work")).unwrap();
        fs::write(dir.join("work/lib.rs"), "fn changed() {}\n").unwrap();
        let mut servers = json!({});
        for (alias, tool) in [("warden", "delta_scan"), ("memory", "search_nodes")] {
            servers[alias] = json!({
                "server_name":alias, "command":node, "cwd":dir, "allow":[tool],
                "args":[concat!(env!("CARGO_MANIFEST_DIR"), "/examples/prewarm_stub.mjs"),
                    "--name",alias,"--delay-ms",delay.to_string(),"--alloc-mb",alloc.to_string(),
                    "--tools",tool,"--log",dir.join("events")]
            });
        }
        fs::write(
            dir.join("manifest.json"),
            json!({"version":1,"max_live":1,"servers":servers}).to_string(),
        )
        .unwrap();
        let output = Command::new(bin)
            .current_dir(dir)
            .creation_flags(CREATE_NO_WINDOW)
            .args(["index", "manifest.json", "catalog.json"])
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
    }

    fn events(log: &Path) -> Vec<String> {
        fs::read_to_string(log)
            .unwrap()
            .lines()
            .map(|line| line.split_once(' ').unwrap().1.to_owned())
            .collect()
    }

    fn sample(bin: &Path, dir: &Path, warm: bool, lead: u64, replay: bool) -> [f64; 4] {
        let log = dir.join("events");
        fs::write(&log, "").unwrap();
        let start = Instant::now();
        let mut s = Session::open(bin, dir, warm);
        let initial_processes = s.tree.accounting().TotalProcesses;
        let mut help = Duration::ZERO;
        let mut blocked = Duration::ZERO;
        let mut expected = Vec::new();
        let steps = [
            ("warden", "delta_scan"),
            ("memory", "search_nodes"),
            ("warden", "delta_scan"),
        ];
        let count = if replay { steps.len() } else { 1 };
        for (i, &(alias, tool)) in steps[..count].iter().enumerate() {
            if replay {
                if i == 1 {
                    s.native("read", json!({"path":"lib.rs"}));
                } else {
                    s.native("grep", json!({"path":"lib.rs","pattern":"changed"}));
                }
            }
            let name = format!("{alias}__{tool}");
            let query = replay && i != 1;
            let args = if query {
                json!({"query":tool})
            } else {
                json!({"name":name})
            };
            let (detail, elapsed) = s.call("bloody_tools_help", args);
            let after_help = Instant::now();
            help += elapsed;
            let detail: Value = serde_json::from_str(&detail).unwrap();
            let top = if query { &detail["tools"][0] } else { &detail };
            assert_eq!(top["name"], name, "{detail}");
            assert_eq!(
                top["description"],
                format!("Synthetic prewarm stub tool {tool}")
            );
            thread::sleep(Duration::from_millis(lead).saturating_sub(after_help.elapsed()));
            // Windows can also account for console hosts in the job.
            if i == 0 {
                assert_eq!(s.tree.accounting().TotalProcesses > initial_processes, warm);
            }
            assert_eq!(
                events(&log)
                    .iter()
                    .filter(|e| e.starts_with("call:"))
                    .count(),
                i
            );
            let (text, elapsed) = s.call(&name, json!({}));
            blocked += elapsed;
            assert_eq!(text, format!("stub:{alias}:{tool}"));
            expected.extend([
                "start".into(),
                "ready".into(),
                "initialized".into(),
                format!("call:{tool}"),
                "stop".into(),
            ]);
        }
        drop(s.child.stdin.take());
        assert!(s.child.wait().unwrap().success());
        let wall = start.elapsed();
        let deadline = Instant::now() + Duration::from_secs(1);
        while s.tree.accounting().ActiveProcesses != 0 {
            assert!(
                Instant::now() < deadline,
                "process tree still running after EOF"
            );
            thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(events(&log), expected);
        [
            help.as_secs_f64() * 1000.,
            blocked.as_secs_f64() * 1000.,
            wall.as_secs_f64() * 1000.,
            s.tree.peak_mib(),
        ]
    }

    pub fn run() {
        let node = PathBuf::from(
            env::args_os()
                .nth(1)
                .expect("provide an absolute path to node.exe"),
        );
        assert!(node.is_absolute() && node.is_file());
        let exe = env::current_exe().unwrap();
        let bin = exe
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .join("bloody-tools.exe");
        assert!(
            !cfg!(debug_assertions) && bin.is_file(),
            "build the release binary and example"
        );
        println!(
            "| delay / MiB | lead | flag | help ms | blocked ms | wall ms | peak commit MiB |"
        );
        println!("|---|---|---|---|---|---|---|");
        for (delay, alloc) in [(0, 0), (30, 15), (350, 60)] {
            let dir = tempfile::tempdir().unwrap();
            catalog(&bin, &node, dir.path(), delay, alloc);
            for (lead, replay) in [(100, false), (500, false), (500, true)] {
                if replay && delay != 350 {
                    continue;
                }
                let mut runs = [vec![], vec![]];
                for _ in 0..5 {
                    for warm in [false, true] {
                        runs[warm as usize].push(sample(&bin, dir.path(), warm, lead, replay));
                    }
                }
                for (flag, samples) in ["off", "on"].into_iter().zip(runs) {
                    let profile = if replay {
                        "replay".to_owned()
                    } else {
                        format!("{delay} / {alloc}")
                    };
                    print!("| {profile} | {lead} | {flag} |");
                    for i in 0..4 {
                        let mut values = samples.iter().map(|r| r[i]).collect::<Vec<_>>();
                        values.sort_by(f64::total_cmp);
                        print!(" {:.3} [{:.3}, {:.3}] |", values[2], values[0], values[4]);
                    }
                    println!();
                }
            }
        }
    }
}
