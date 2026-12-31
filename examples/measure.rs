#[path = "measure/mcp.rs"]
mod mcp;
use serde_json::{Value, json};
use std::env;
use std::fs::{self, File};
use std::io::{BufRead, BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::Instant;

const ROWS: usize = 524_288;

#[derive(Default)]
struct Samples {
    wall: Vec<u64>,
    cpu: Vec<u64>,
    peak: Vec<u64>,
}

fn stats(values: &mut [u64]) -> Value {
    values.sort_unstable();
    let n = values.len();
    let mut result = json!({"median":values[n/2],"min":values[0],"max":values[n-1]});
    if n >= 100 {
        result["p95"] = values[(95 * n).div_ceil(100) - 1].into();
        result["p99"] = values[(99 * n).div_ceil(100) - 1].into();
    }
    result
}

impl Samples {
    fn report(&mut self, case: &str) {
        println!(
            "{}",
            json!({"case":case,"n":self.wall.len(),"wall_us":stats(&mut self.wall),
            "cpu_us":stats(&mut self.cpu),"peak_kib":stats(&mut self.peak),"failures":0})
        );
    }
}

#[cfg(windows)]
fn finish(child: &mut Child) -> (ExitStatus, u64, u64) {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::{
        Foundation::FILETIME,
        System::{
            ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS},
            Threading::GetProcessTimes,
        },
    };
    let status = child.wait().unwrap();
    let h = child.as_raw_handle();
    let mut m = PROCESS_MEMORY_COUNTERS::default();
    let (mut start, mut end, mut kernel, mut user) = (
        FILETIME::default(),
        FILETIME::default(),
        FILETIME::default(),
        FILETIME::default(),
    );
    // The waited child still owns the process handle. Each buffer is writable and correctly sized.
    unsafe {
        assert_ne!(
            GetProcessMemoryInfo(h, &mut m, size_of::<PROCESS_MEMORY_COUNTERS>() as u32),
            0
        );
        assert_ne!(
            GetProcessTimes(h, &mut start, &mut end, &mut kernel, &mut user),
            0
        );
    }
    let ticks = |t: FILETIME| (u64::from(t.dwHighDateTime) << 32) | u64::from(t.dwLowDateTime);
    (
        status,
        (ticks(kernel) + ticks(user)) / 10,
        (m.PeakWorkingSetSize / 1024) as u64,
    )
}

#[cfg(unix)]
fn finish(child: &mut Child) -> (ExitStatus, u64, u64) {
    use std::os::unix::process::ExitStatusExt;
    let mut status = 0;
    let mut usage = std::mem::MaybeUninit::<libc::rusage>::uninit();
    // This child has not been waited on. Only read rusage if wait4 initialized it.
    let usage = unsafe {
        loop {
            let result = libc::wait4(child.id() as _, &mut status, 0, usage.as_mut_ptr());
            if result > 0 {
                break usage.assume_init();
            }
            assert_eq!(
                std::io::Error::last_os_error().kind(),
                std::io::ErrorKind::Interrupted
            );
        }
    };
    let us = |t: libc::timeval| t.tv_sec as u64 * 1_000_000 + t.tv_usec as u64;
    let units = if cfg!(target_os = "macos") { 1024 } else { 1 };
    (
        ExitStatus::from_raw(status),
        us(usage.ru_utime) + us(usage.ru_stime),
        usage.ru_maxrss as u64 / units,
    )
}

struct Case<'a> {
    name: &'a str,
    exe: &'a Path,
    args: &'a [&'a str],
    expected: &'a str,
    samples: Samples,
}

impl<'a> Case<'a> {
    fn new(name: &'a str, exe: &'a Path, args: &'a [&'a str], expected: &'a str) -> Self {
        Self {
            name,
            exe,
            args,
            expected,
            samples: Samples::default(),
        }
    }
    fn run(&mut self, dir: &Path, prime: bool) {
        let mut cmd = Command::new(self.exe);
        cmd.current_dir(dir)
            .args(self.args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped());
        let mut out = String::new();
        let started = Instant::now();
        let mut child = cmd.spawn().unwrap();
        child
            .stdout
            .take()
            .unwrap()
            .read_to_string(&mut out)
            .unwrap();
        let (status, cpu, peak) = finish(&mut child);
        let us = started.elapsed().as_micros() as u64;
        assert!(status.success(), "{} failed: {}", self.name, status);
        assert_eq!(
            out.trim_end_matches(['\n', '\r']),
            self.expected,
            "{}",
            self.name
        );
        assert!(peak > 0, "peak measurement unavailable");
        if prime {
            println!(
                "{}",
                json!({"first":self.name,"wall_us":us,"peak_kib":peak})
            );
        } else {
            self.samples.wall.push(us);
            self.samples.cpu.push(cpu);
            self.samples.peak.push(peak);
        }
    }
}

fn rpc(exe: &Path, dir: &Path, n: usize) {
    let mut child = Command::new(exe)
        .current_dir(dir)
        .arg("rpc")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    let mut output = BufReader::new(child.stdout.take().unwrap());
    let mut times = vec![];
    for i in 0..=n {
        let request =
            json!({"id":i,"tool":"json","args":{"path":"fixture.json","pointer":"/build/name"}})
                .to_string();
        let mut line = String::new();
        let start = Instant::now();
        writeln!(input, "{request}").unwrap();
        input.flush().unwrap();
        output.read_line(&mut line).unwrap();
        let wall = start.elapsed().as_nanos() as u64;
        let obj: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(obj["id"], i);
        assert_eq!(obj["ok"], true);
        assert_eq!(obj["data"], "checked");
        if i > 0 {
            times.push(wall)
        }
    }
    drop(input);
    let (status, _, peak) = finish(&mut child);
    assert!(status.success());
    println!(
        "{}",
        json!({"case":"rpc-json","n":n,"wall_ns":stats(&mut times),"peak_kib":peak,"failures":0})
    );
}

fn fixture(dir: &Path) -> String {
    fs::write(dir.join("fixture.json"), r#"{"build":{"name":"checked"}}"#).unwrap();
    let path = dir.join("events.jsonl");
    let mut out = BufWriter::new(File::create(&path).unwrap());
    let row = |kind: &str| {
        let start = format!(r#"{{"kind":"{kind}","id":71,"body":""#);
        let len = 128 - start.len() - 3;
        format!("{start}{}\"}}\n", "x".repeat(len))
    };
    let line = row("normal");
    for _ in 1..ROWS {
        out.write_all(line.as_bytes()).unwrap()
    }
    let last = row("needle");
    out.write_all(last.as_bytes()).unwrap();
    out.flush().unwrap();
    assert_eq!(fs::metadata(path).unwrap().len(), 64 * 1024 * 1024);
    last.trim_end().into()
}

fn workspace(dir: &Path) {
    let dense = format!("[{}null]", r#"{"k":0},"#.repeat(131_070));
    fs::write(dir.join("dense.json"), dense).unwrap();
    let mut mixed = b"\xff\n".repeat(262_144);
    mixed.extend_from_slice(b"needle\n");
    fs::write(dir.join("mixed.log"), mixed).unwrap();
    let root = dir.join("src");
    fs::create_dir_all(root.join("target")).unwrap();
    fs::write(root.join("target/generated.rs"), "fn needle() {}").unwrap();
    fs::write(root.join(".gitignore"), "ignored.rs\n").unwrap();
    for module in 0..64 {
        let path = root.join(format!("module_{module:02}"));
        fs::create_dir(&path).unwrap();
        fs::write(path.join("ignored.rs"), "fn needle() {}").unwrap();
        for i in 0..32 {
            let name = if i == 31 { "needle" } else { "other" };
            let body = format!("pub fn {name}() -> usize {{ {} }}\n", module * 32 + i);
            fs::write(path.join(format!("unit_{i:02}.rs")), body).unwrap();
        }
    }
}

fn main() {
    let args: Vec<_> = env::args_os().skip(1).collect();
    assert!(
        !args.is_empty(),
        "measure BLOODY_TOOLS|--baseline [TRIALS] [NODE] [GNU_GREP]"
    );
    let n: usize = args
        .get(1)
        .map_or(11, |v| v.to_str().unwrap().parse().unwrap());
    assert!((5..=501).contains(&n) && n % 2 == 1);
    let dir = tempfile::tempdir().unwrap();
    let last = fixture(dir.path());
    let hit = format!("events.jsonl:{ROWS}:10:{last}");
    let grep_hit = format!("{ROWS}:{last}");
    let exe = (args[0] != "--baseline").then(|| PathBuf::from(&args[0]).canonicalize().unwrap());
    if exe.is_some() {
        workspace(dir.path());
    }
    let other =
        env::var_os("BLOODY_TOOLS_COMPARE_BIN").map(|p| PathBuf::from(p).canonicalize().unwrap());
    let mut cases = vec![];
    for (variant, b) in exe.iter().chain(other.iter()).enumerate() {
        let label = |primary, alternate| if variant == 0 { primary } else { alternate };
        println!(
            "{}",
            json!({"variant":variant,"os":env::consts::OS,"arch":env::consts::ARCH,"bytes":fs::metadata(b).unwrap().len()})
        );
        cases.extend([
            Case::new(
                label("version", "alt-version"),
                b,
                &["--version"],
                concat!("bloody-tools ", env!("CARGO_PKG_VERSION")),
            ),
            Case::new(
                label("json", "alt-json"),
                b,
                &["json", "fixture.json", "/build/name", "--raw"],
                "checked",
            ),
            Case::new(
                label("grep", "alt-grep"),
                b,
                &["grep", "needle", "events.jsonl"],
                &hit,
            ),
            Case::new(
                label("read", "alt-read"),
                b,
                &["read", "events.jsonl", "--start", "524288"],
                &last,
            ),
            Case::new(
                label("dense-count", "alt-dense-count"),
                b,
                &["json", "dense.json", "--length"],
                "131071",
            ),
            Case::new(
                label("mixed-log", "alt-mixed-log"),
                b,
                &["--json", "grep", "needle", "mixed.log", "--count"],
                r#"{"data":1,"ok":true,"skipped":262144,"truncated":false}"#,
            ),
            Case::new(
                label("tree-find", "alt-tree-find"),
                b,
                &["find", "*.rs", "src", "--count"],
                "2048",
            ),
            Case::new(
                label("tree-grep", "alt-tree-grep"),
                b,
                &["grep", "fn needle", "src", "--count"],
                "64",
            ),
            Case::new(
                label("jsonl", "alt-jsonl"),
                b,
                &[
                    "jsonl",
                    "events.jsonl",
                    "--where",
                    "/kind",
                    "--eq",
                    "needle",
                    "--count",
                ],
                "1",
            ),
        ]);
    }
    if let Some(node) = args.get(2) {
        cases.push(Case::new("node-json",Path::new(node),&["-e","console.log(JSON.parse(require('node:fs').readFileSync('fixture.json','utf8')).build.name)"],"checked"));
    }
    if let Some(grep) = args.get(3) {
        cases.push(Case::new(
            "gnu-grep",
            Path::new(grep),
            &["-nF", "needle", "events.jsonl"],
            &grep_hit,
        ));
    }
    assert!(!cases.is_empty());
    for c in &mut cases {
        c.run(dir.path(), true)
    }
    for i in 0..n {
        if i % 2 == 0 {
            for c in &mut cases {
                c.run(dir.path(), false)
            }
        } else {
            for c in cases.iter_mut().rev() {
                c.run(dir.path(), false)
            }
        }
    }
    for c in &mut cases {
        c.samples.report(c.name)
    }
    if let Some(ref b) = exe {
        rpc(b, dir.path(), n * 100);
        if other.is_none() {
            mcp::measure(b, dir.path(), n);
        }
    }
}
