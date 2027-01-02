//! Run with the release bloody-tools executable and an optional number of pairs.
//! Call times include pipe I/O through receipt of a full line. Request construction,
//! response checks and MCP initialization are outside the timer. RPC includes its
//! first round trip. Replay times include process startup and shutdown.
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    env, fs,
    io::{BufRead, BufReader, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::Instant,
};

fn sha(s: &str) -> String {
    format!("{:x}", Sha256::digest(s.as_bytes()))
}

fn bytes(path: &Path) -> u64 {
    if path.is_file() {
        return path.metadata().unwrap().len();
    }
    fs::read_dir(path)
        .unwrap()
        .map(|entry| bytes(&entry.unwrap().path()))
        .sum()
}

fn median(samples: &mut [u64]) -> u64 {
    samples.sort_unstable();
    samples[samples.len() / 2]
}

#[derive(Default)]
struct Samples {
    nanos: Vec<u64>,
    store_bytes: Vec<u64>,
    medians: Vec<u64>,
}

impl Samples {
    fn report(mut self, count: usize) -> Value {
        let total = median(&mut self.store_bytes);
        let p50 = median(&mut self.nanos);
        let n = self.nanos.len();
        let percentile = |p: usize| self.nanos[(p * n).div_ceil(100) - 1] as f64 / 1000.;
        json!({"calls":n, "failures":0,
            "wall_us":{"median":p50 as f64/1000., "p95":percentile(95usize), "p99":percentile(99usize)},
            "session_median_us_range":[*self.medians.iter().min().unwrap() as f64/1000.,
                *self.medians.iter().max().unwrap() as f64/1000.],
            "store_bytes":total,"bytes_per_call":total as f64/count as f64})
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Workload {
    Read,
    WriteUnique,
    WriteDedup,
    EditDedup,
    Mixed,
    Workflow,
}

impl Workload {
    fn count(self) -> usize {
        match self {
            Self::Read => 500,
            Self::WriteUnique | Self::WriteDedup | Self::EditDedup => 100,
            Self::Mixed => 50,
            Self::Workflow => 20,
        }
    }

    fn call(self, i: usize, state: &mut String) -> Value {
        if self == Self::Read || self == Self::Mixed && i.is_multiple_of(2) {
            return json!({"tool":"json","args":{"path":"fixture.json","pointer":"/build/name"}});
        }
        let before = sha(state);
        let step = if matches!(self, Self::WriteDedup | Self::EditDedup | Self::Mixed) {
            1 - usize::from(state.starts_with("step0001"))
        } else {
            i + 1
        };
        let new = format!("step{step:04}");
        let old = state[..8].to_owned();
        state.replace_range(..8, &new);
        if matches!(self, Self::WriteUnique | Self::WriteDedup) {
            json!({"tool":"write","args":{"path":"data","content":state,"expect":before,"apply":true}})
        } else {
            json!({"tool":"edit","args":{"path":"data","old":old,"new":new,"expect":before,"apply":true}})
        }
    }

    fn session(self, exe: &Path, dir: &Path, record: bool, samples: &mut Samples) {
        let mcp = self == Self::Mixed;
        let work = dir.join("work");
        fs::create_dir(&work).unwrap();
        fs::write(
            work.join("fixture.json"),
            br#"{"build":{"name":"checked"}}"#,
        )
        .unwrap();
        let mut state = format!("step0000\n{}", "x".repeat(4087));
        assert_eq!(state.len(), 4096);
        fs::write(work.join("data"), &state).unwrap();
        let mut cmd = Command::new(exe);
        cmd.current_dir(dir)
            .args(["--root", "work", "--allow-write"]);
        if record {
            cmd.args(["--record", "store"]);
        }
        let mut child = cmd
            .arg(if mcp { "mcp" } else { "rpc" })
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut input = child.stdin.take().unwrap();
        let mut output = BufReader::new(child.stdout.take().unwrap());
        if mcp {
            let init = json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25"}});
            writeln!(input, "{init}").unwrap();
            let mut hello = String::new();
            output.read_line(&mut hello).unwrap();
            let hello: Value = serde_json::from_str(&hello).unwrap();
            assert_eq!(hello["result"]["serverInfo"]["name"], "bloody-tools");
            writeln!(
                input,
                "{}",
                json!({"jsonrpc":"2.0","method":"notifications/initialized"})
            )
            .unwrap();
        }
        let mut times = Vec::with_capacity(self.count());
        for i in 0..self.count() {
            let mut request = self.call(i, &mut state);
            let read = request["tool"] == "json";
            let id = i + 2;
            if mcp {
                let params = if read {
                    json!({"name":"bloody_tools_run","arguments":request})
                } else {
                    json!({"name":"bloody_tools_edit","arguments":request["args"]})
                };
                request = json!({"jsonrpc":"2.0","method":"tools/call","params":params});
            }
            request["id"] = id.into();
            let request = format!("{request}\n");
            let mut response = String::new();
            let start = Instant::now();
            input.write_all(request.as_bytes()).unwrap();
            input.flush().unwrap();
            output.read_line(&mut response).unwrap();
            times.push(start.elapsed().as_nanos() as u64);
            let mut reply: Value = serde_json::from_str(&response).unwrap();
            assert_eq!(reply["id"], id, "{reply}");
            if mcp {
                assert_eq!(reply["result"]["isError"], false, "{reply}");
                reply =
                    serde_json::from_str(reply["result"]["content"][0]["text"].as_str().unwrap())
                        .unwrap();
            }
            assert_eq!(reply["ok"], true, "{reply}");
            if read {
                assert_eq!(reply["data"], "checked");
            } else {
                assert_eq!(reply["data"]["applied"], true);
                assert_eq!(reply["data"]["after"], sha(&state));
            }
        }
        drop(input);
        assert!(child.wait().unwrap().success());
        assert_eq!(fs::read_to_string(work.join("data")).unwrap(), state);
        let store = dir.join("store");
        if record {
            let log = fs::read_to_string(store.join("branches/main.jsonl")).unwrap();
            assert_eq!(log.lines().count(), self.count());
            for line in log.lines() {
                let call: Value = serde_json::from_str(line).unwrap();
                assert_eq!(call["ok"], true);
                assert_eq!(call["recording_gap"], false);
            }
            match self {
                Self::WriteUnique => assert_eq!(
                    bytes(&store.join("blobs")),
                    4096 * (self.count() as u64 + 1)
                ),
                Self::WriteDedup | Self::EditDedup => assert_eq!(bytes(&store.join("blobs")), 8192),
                _ => {}
            }
            samples.store_bytes.push(bytes(&store));
        } else {
            assert!(!store.exists());
            samples.store_bytes.push(0);
        }
        samples.medians.push(median(&mut times));
        samples.nanos.extend(times);
    }
}

fn workflow(exe: &Path, trials: usize) {
    let mut times = BTreeMap::<&str, Vec<u64>>::new();
    let mut disks = vec![];
    for _ in 0..trials {
        let dir = tempfile::tempdir().unwrap();
        Workload::Workflow.session(exe, dir.path(), true, &mut Samples::default());
        let work = dir.path().join("work/data");
        let store = dir.path().join("store");
        let main = fs::read_to_string(&work).unwrap();
        let fork = main.replacen("step0020", "fork-step0020", 1);
        let mut replay = |command: &'static str, args: &[&str]| {
            let mut cmd = Command::new(exe);
            cmd.current_dir(dir.path())
                .args([
                    "--root",
                    "work",
                    "--json",
                    "--allow-write",
                    "replay",
                    command,
                    "store",
                ])
                .args(args)
                .stdin(Stdio::null());
            let start = Instant::now();
            let out = cmd.output().unwrap();
            times
                .entry(command)
                .or_default()
                .push(start.elapsed().as_nanos() as u64);
            assert!(out.status.success(), "{command}: {out:?}");
            let mut reply: Value = serde_json::from_slice(&out.stdout).unwrap();
            assert_eq!(reply["ok"], true, "{reply}");
            reply["data"].take()
        };
        assert_eq!(
            replay("rewind", &["10"])["materialized"]["applied_through_seq"],
            9
        );
        assert_eq!(
            fs::read_to_string(&work).unwrap(),
            main.replacen("step0020", "step0009", 1)
        );
        let retry = replay(
            "retry",
            &[
                "10",
                "--set",
                "new=fork-step0010",
                "--replay-downstream",
                "--rebind-expect",
            ],
        );
        assert_eq!(retry["replayed"], 11);
        assert_eq!(fs::read_to_string(&work).unwrap(), fork);
        assert_eq!(
            replay("checkout", &["main"])["materialized"]["branch"],
            "main"
        );
        assert_eq!(fs::read_to_string(&work).unwrap(), main);
        let diff = replay("diff", &["main", "b1"]);
        assert_eq!(diff["first_divergence_seq"], 10);
        assert!(
            diff["files"][0]["diff"]
                .as_str()
                .unwrap()
                .contains("+fork-step0020")
        );
        let ui = replay("ui", &[]);
        assert_eq!(ui["bytes"], bytes(&store.join("timeline.html")));
        assert!(
            fs::read_to_string(store.join("timeline.html"))
                .unwrap()
                .starts_with("<!doctype html>")
        );
        let gc = replay("gc", &[]);
        assert_eq!(gc["remaining_bytes"], bytes(&store));
        let mut disk = BTreeMap::new();
        for name in [
            "store.json",
            "branches",
            "blobs",
            "checkpoints",
            "timeline.html",
        ] {
            disk.insert(name, bytes(&store.join(name)));
        }
        assert_eq!(disk.values().sum::<u64>(), bytes(&store));
        disks.push(disk);
        dir.close().unwrap();
    }
    let ms: BTreeMap<_, _> = times
        .into_iter()
        .map(|(k, mut v)| (k, median(&mut v) as f64 / 1e6))
        .collect();
    println!(
        "{}",
        json!({"case":"replay-workflow","calls_per_session":20,"trials":trials,"failures":0,
        "median_ms":ms,"disk_bytes_by_trial":disks})
    );
}

fn main() {
    let mut args = env::args_os().skip(1);
    let exe = PathBuf::from(args.next().expect("measure_time_travel EXE [TRIALS]"))
        .canonicalize()
        .unwrap();
    let trials = args
        .next()
        .map(|s| s.to_str().unwrap().parse::<usize>().unwrap())
        .unwrap_or(5);
    assert!(
        trials > 0 && args.next().is_none(),
        "measure_time_travel EXE [positive TRIALS]"
    );
    for (name, case) in [
        ("rpc-read", Workload::Read),
        ("rpc-write-unique", Workload::WriteUnique),
        ("rpc-write-dedup", Workload::WriteDedup),
        ("rpc-edit-dedup", Workload::EditDedup),
        ("mcp-mixed", Workload::Mixed),
    ] {
        let mut off = Samples::default();
        let mut on = Samples::default();
        for trial in 0..trials {
            for record in [trial % 2 == 1, trial % 2 == 0] {
                let dir = tempfile::tempdir().unwrap();
                case.session(
                    &exe,
                    dir.path(),
                    record,
                    if record { &mut on } else { &mut off },
                );
                dir.close().unwrap();
            }
        }
        let count = case.count();
        println!(
            "{}",
            json!({"case":name,"trials":trials,"calls_per_session":count,
            "off":off.report(count),"on":on.report(count)})
        );
    }
    workflow(&exe, trials);
}
