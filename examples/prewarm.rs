//! Usage: prewarm BLOODY_TOOLS_BIN [PAIRS]
use serde_json::{Value, json};
use std::{
    env, fs,
    io::{self, BufRead, BufReader, Read, Write},
    path::Path,
    process::{Child, ChildStdout, Command, Stdio},
    thread::sleep,
    time::{Duration, Instant},
};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

#[derive(Clone, Copy)]
struct Load {
    delay_ms: u64,
    alloc_mb: usize,
}

const SLOW: Load = Load {
    delay_ms: 350,
    alloc_mb: 48,
};
const FAST: Load = Load {
    delay_ms: 5,
    alloc_mb: 4,
};
const SEARCH: [&str; 4] = ["gateway", "warden", "memory_srv", "docs"];

fn tools(alias: &str) -> Value {
    let mut tools = json!({});
    let mut add = |name: &str, description: &str| {
        tools[name] = json!({"name":name,"description":description,
            "inputSchema":{"type":"object","properties":{"text":{"type":"string"}}}});
    };
    match alias {
        "gateway" => add(
            "record_screen",
            "Capture a desktop screen recording or a window video",
        ),
        "warden" => add(
            "list_learnings",
            "List repository review lessons and project learnings",
        ),
        "memory_srv" => add(
            "recall",
            "Search long term memory for saved conversation notes",
        ),
        "docs" => add(
            "lookup",
            "Search documentation for library APIs and reference examples",
        ),
        _ => (),
    }
    if matches!(alias, "a" | "b" | "gateway" | "docs") {
        add("echo", "Echo text back to the caller");
    }
    tools
}

fn peer(alias: &str, load: Load) -> Result<()> {
    let pid = std::process::id();
    let lock = fs::File::create_new(format!("{pid}.lock"))?;
    lock.try_lock()?;
    let mut log = fs::File::create_new(format!("{pid}.events"))?;
    writeln!(log, "start {alias}")?;
    let Load { delay_ms, alloc_mb } = load;
    let mut pages = vec![0u8; alloc_mb * 1024 * 1024];
    for page in pages.chunks_mut(4096) {
        page[0] = 1;
    }
    std::hint::black_box(&pages);
    for line in io::stdin().lock().lines() {
        let msg: Value = serde_json::from_str(&line?)?;
        let result = match msg["method"].as_str() {
            Some("initialize") => {
                sleep(Duration::from_millis(delay_ms));
                json!({"protocolVersion":msg["params"]["protocolVersion"],"capabilities":{"tools":{}},
                    "serverInfo":{"name":alias,"version":"1"}})
            }
            Some("notifications/initialized") => continue,
            Some("tools/list") => {
                writeln!(log, "listed")?;
                json!({"tools":tools(alias).as_object().unwrap().values().collect::<Vec<_>>()})
            }
            Some("tools/call") if msg["params"]["name"] == "echo" => {
                writeln!(log, "call")?;
                json!({"content":[],"structuredContent":{"pid":pid,"delay_ms":delay_ms,
                    "alloc_mb":alloc_mb,"echo":msg["params"]["arguments"]["text"]}})
            }
            _ => return Err("Unexpected peer request".into()),
        };
        println!(
            "{}",
            json!({"jsonrpc":"2.0","id":msg["id"],"result":result})
        );
    }
    std::hint::black_box(&pages);
    writeln!(log, "stop")?;
    Ok(())
}

#[cfg(windows)]
struct Resources {
    peak_mib: f64,
    cpu_ms: f64,
}

#[cfg(windows)]
mod windows {
    use super::*;
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use std::{mem::size_of_val, ptr::null_mut};
    use windows_sys::Win32::System::JobObjects::*;

    pub fn attach(child: &Child) -> Result<OwnedHandle> {
        // The MCP worker cannot launch peers until it receives our first request.
        unsafe {
            let handle = CreateJobObjectW(null_mut(), null_mut());
            if handle.is_null() {
                return Err(io::Error::last_os_error().into());
            }
            let job = OwnedHandle::from_raw_handle(handle);
            if AssignProcessToJobObject(handle, child.as_raw_handle()) == 0 {
                return Err(io::Error::last_os_error().into());
            }
            Ok(job)
        }
    }

    pub fn usage(job: OwnedHandle) -> Result<Resources> {
        let mut times = JOBOBJECT_BASIC_ACCOUNTING_INFORMATION::default();
        let mut memory = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        // Job accounting can lag the process handle becoming signaled.
        let deadline = Instant::now() + Duration::from_secs(1);
        loop {
            if unsafe {
                QueryInformationJobObject(
                    job.as_raw_handle(),
                    JobObjectBasicAccountingInformation,
                    (&raw mut times).cast(),
                    size_of_val(&times) as u32,
                    null_mut(),
                )
            } == 0
            {
                return Err(io::Error::last_os_error().into());
            }
            if times.ActiveProcesses == 0 {
                break;
            }
            if Instant::now() >= deadline {
                return Err("MCP job still has active processes".into());
            }
            sleep(Duration::from_millis(5));
        }
        unsafe {
            if QueryInformationJobObject(
                job.as_raw_handle(),
                JobObjectExtendedLimitInformation,
                (&raw mut memory).cast(),
                size_of_val(&memory) as u32,
                null_mut(),
            ) == 0
            {
                return Err(io::Error::last_os_error().into());
            }
        }
        Ok(Resources {
            peak_mib: memory.PeakJobMemoryUsed as f64 / 1048576.,
            cpu_ms: (times.TotalUserTime + times.TotalKernelTime) as f64 / 10000.,
        })
    }
}

fn ms(start: Instant) -> f64 {
    start.elapsed().as_secs_f64() * 1000.
}

struct Session<'a> {
    root: &'a Path,
    child: Child,
    out: BufReader<ChildStdout>,
    id: u32,
}

impl Session<'_> {
    fn request(&mut self, method: &str, params: Value) -> Result<(Value, f64)> {
        self.id += 1;
        let line =
            json!({"jsonrpc":"2.0","id":self.id,"method":method,"params":params}).to_string();
        let mut reply = String::new();
        let start = Instant::now();
        writeln!(self.child.stdin.as_mut().unwrap(), "{line}")?;
        self.out.by_ref().take(1024 * 1024).read_line(&mut reply)?;
        let elapsed = ms(start);
        if !reply.ends_with('\n') {
            return Err("Missing or oversized MCP reply".into());
        }
        let mut msg: Value = serde_json::from_str(&reply)?;
        if msg["id"] != self.id
            || !msg["result"].is_object()
            || msg["result"]["isError"] == true
            || msg.get("error").is_some()
        {
            return Err(format!("{method} failed: {msg}").into());
        }
        Ok((msg["result"].take(), elapsed))
    }

    fn help(&mut self, args: Value) -> Result<(Value, f64)> {
        let (reply, dt) = self.request(
            "tools/call",
            json!({"name":"bloody_tools_help","arguments":args}),
        )?;
        let data: Value =
            serde_json::from_str(reply["content"][0]["text"].as_str().ok_or("Missing help")?)?;
        if let Some(name) = args.get("name") {
            if data["name"] != *name || data["inputSchema"]["type"] != "object" {
                return Err(format!("Wrong help: {data}").into());
            }
        } else if !data["tools"].is_array() {
            return Err(format!("Missing search results: {data}").into());
        }
        Ok((data, dt))
    }
}

struct Events {
    pid: u32,
    alias: String,
    listed: bool,
    calls: usize,
    stopped: bool,
}

fn events(root: &Path) -> Result<Vec<Events>> {
    let mut peers = Vec::new();
    for entry in fs::read_dir(root)? {
        let path = entry?.path();
        if path.extension().is_none_or(|s| s != "events") {
            continue;
        }
        let log = fs::read_to_string(&path)?;
        let alias = log
            .lines()
            .next()
            .and_then(|line| line.strip_prefix("start "))
            .ok_or("Missing peer start")?;
        peers.push(Events {
            pid: path.file_stem().unwrap().to_str().unwrap().parse()?,
            alias: alias.into(),
            listed: log.lines().any(|s| s == "listed"),
            calls: log.lines().filter(|s| *s == "call").count(),
            stopped: log.ends_with("stop\n"),
        });
    }
    Ok(peers)
}

struct Run<T> {
    value: T,
    peers: Vec<Events>,
    total_ms: f64,
    #[cfg(windows)]
    resources: Resources,
}

fn session<T>(
    exe: &Path,
    aliases: &[&str],
    load: Load,
    tuning: Value,
    enabled: bool,
    operation: impl FnOnce(&mut Session) -> Result<T>,
) -> Result<Run<T>> {
    let dir = tempfile::tempdir()?;
    let workspace = dir.path().join("work");
    fs::create_dir(&workspace)?;
    let root = dir.path();
    let mut catalog = json!({"version":1,"max_live":1,"prewarm":tuning,"servers":{}});
    for &alias in aliases {
        let schema = tools(alias);
        catalog["servers"][alias] = json!({
            "command":env::current_exe()?, "server_name":alias, "cwd":root,
            "args":["--peer",alias,load.delay_ms.to_string(),load.alloc_mb.to_string()],
            "allow":schema.as_object().unwrap().keys().collect::<Vec<_>>(),"tools":schema
        });
    }
    let path = dir.path().join("catalog.json");
    fs::write(&path, catalog.to_string())?;
    let mut cmd = Command::new(exe);
    cmd.current_dir(workspace)
        .args([
            "mcp",
            "--allow-system",
            "--allow-git",
            "--allow-write",
            "--catalog",
        ])
        .arg(path)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped());
    if enabled {
        cmd.arg("--speculative-prewarm");
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
    }
    let start = Instant::now();
    let mut child = cmd.spawn()?;
    let out = BufReader::new(child.stdout.take().unwrap());
    let mut s = Session {
        root,
        child,
        out,
        id: 0,
    };
    #[cfg(windows)]
    let job = windows::attach(&s.child);
    let value = (|| -> Result<T> {
        #[cfg(windows)]
        if let Err(e) = &job {
            return Err(e.to_string().into());
        }
        let (init, _) = s.request(
            "initialize",
            json!({
                "protocolVersion":"2025-11-25","capabilities":{},
                "clientInfo":{"name":"prewarm","version":"1"}
            }),
        )?;
        if init["serverInfo"]["name"] != "bloody-tools" {
            return Err("Expected Bloody Tools".into());
        }
        writeln!(
            s.child.stdin.as_mut().unwrap(),
            r#"{{"jsonrpc":"2.0","method":"notifications/initialized"}}"#
        )?;
        operation(&mut s)
    })();
    s.child.stdin.take();
    let status = s.child.wait()?;
    let total_ms = ms(start);
    if !status.success() {
        return Err(format!("MCP exited with {status}").into());
    }
    #[cfg(windows)]
    let resources = windows::usage(job?)?;

    let peers = events(root)?;
    for peer in &peers {
        let lock = fs::File::open(root.join(format!("{}.lock", peer.pid)))?;
        lock.try_lock()
            .map_err(|_| format!("Orphan peer {}", peer.pid))?;
    }
    Ok(Run {
        value: value?,
        peers,
        total_ms,
        #[cfg(windows)]
        resources,
    })
}

struct Trial {
    help: f64,
    call: f64,
    pid: u64,
}

fn trial(
    exe: &Path,
    load: Load,
    think_ms: u64,
    target: &str,
    enabled: bool,
    index: usize,
) -> Result<Run<Trial>> {
    let run = session(exe, &["a", "b"], load, json!({}), enabled, |s| {
        let (_, help) = s.help(json!({"name":"a__echo"}))?;
        sleep(Duration::from_millis(think_ms));
        let before = events(s.root)?;
        if before.len() != usize::from(enabled)
            || before.iter().any(|p| {
                p.alias != "a" || p.calls != 0 || p.stopped || (target == "a" && !p.listed)
            })
        {
            return Err("Unexpected launches before demand or handshake not ready".into());
        }
        let echo = format!("{target}-{index}");
        let (reply, call) = s.request(
            "tools/call",
            json!({"name":format!("{target}__echo"),"arguments":{"text":echo}}),
        )?;
        let data = &reply["structuredContent"];
        let pid = data["pid"].as_u64().ok_or("Missing PID")?;
        if *data != json!({"pid":pid,"delay_ms":load.delay_ms,"alloc_mb":load.alloc_mb,"echo":echo})
            || (enabled && target == "a" && pid != u64::from(before[0].pid))
        {
            return Err(format!("Wrong response or PID: {data}").into());
        }
        Ok(Trial { help, call, pid })
    })?;
    if run.peers.len() != 1 + usize::from(enabled && target == "b")
        || !run.peers.iter().any(|p| {
            p.alias == target
                && u64::from(p.pid) == run.value.pid
                && p.listed
                && p.stopped
                && p.calls == 1
        })
        || run.peers.iter().map(|p| p.calls).sum::<usize>() != 1
    {
        return Err("Wrong peer, launch count or call count".into());
    }
    Ok(run)
}

fn rounded(n: f64) -> f64 {
    (n * 1000.).round() / 1000.
}

fn summary(values: impl Iterator<Item = f64>) -> Value {
    let mut v: Vec<_> = values.collect();
    v.sort_unstable_by(f64::total_cmp);
    let i = v.len() / 2;
    json!({"median":rounded((v[i-1]+v[i])/2.),"range":[rounded(v[0]),rounded(v[v.len()-1])]})
}

fn metrics(runs: &[Run<Trial>]) -> Value {
    let mut m = json!({
        "help_ms":summary(runs.iter().map(|r|r.value.help)),
        "call_ms":summary(runs.iter().map(|r|r.value.call)),
        "session_ms":summary(runs.iter().map(|r|r.total_ms)),
        "launches":runs.iter().map(|r|r.peers.len()).sum::<usize>(),
        "verified_calls":runs.len()
    });
    #[cfg(windows)]
    {
        m["peak_job_commit_mib"] = summary(runs.iter().map(|r| r.resources.peak_mib));
        m["job_cpu_ms"] = summary(runs.iter().map(|r| r.resources.cpu_ms));
    }
    #[cfg(not(windows))]
    {
        m["resource_counters"] = Value::Null;
    }
    m
}

fn paired(exe: &Path, pairs: usize, load: Load, think_ms: u64, target: &str) -> Result<Value> {
    let mut lazy = Vec::new();
    let mut warm = Vec::new();
    for i in 0..pairs {
        lazy.push(trial(exe, load, think_ms, target, false, i)?);
        warm.push(trial(exe, load, think_ms, target, true, i)?);
    }
    let deltas = lazy
        .iter()
        .zip(&warm)
        .map(|(a, b)| (a.value.call - b.value.call, a.value.call));
    Ok(json!({
        "delay_ms":load.delay_ms,"alloc_mib":load.alloc_mb,"think_ms":think_ms,
        "lazy":metrics(&lazy),"prewarm":metrics(&warm),
        "paired_call_saved_ms":summary(deltas.clone().map(|(diff,_)|diff)),
        "paired_call_saved_pct":summary(deltas.map(|(diff,base)|100.*diff/base))
    }))
}

fn cycles(exe: &Path, load: Load, misses: usize, cutoff: Option<u64>) -> Result<Value> {
    let mut tuning = json!({"ttl_ms":150,"max_consecutive_misses":misses});
    if let Some(ms) = cutoff {
        tuning["min_cold_ms"] = ms.into();
    }
    let run = session(exe, &["a"], load, tuning, true, |s| {
        let mut counts = Vec::new();
        for _ in 0..4 {
            s.help(json!({"name":"a__echo"}))?;
            sleep(Duration::from_millis(load.delay_ms + 300));
            let peers = events(s.root)?;
            if peers.iter().any(|p| !p.stopped) {
                return Err("Peer did not expire before next help".into());
            }
            counts.push(peers.len());
        }
        Ok(counts)
    })?;
    let launches = run.peers.len();
    if run.value != (1..=4).map(|i| i.min(launches)).collect::<Vec<_>>()
        || launches == 0
        || launches > misses
        || run
            .peers
            .iter()
            .any(|p| !p.listed || p.calls != 0 || !p.stopped)
    {
        return Err(format!("Unexpected expiry behavior: {launches} launches").into());
    }
    Ok(json!({
        "delay_ms":load.delay_ms,"alloc_mib":load.alloc_mb,"min_cold_ms":cutoff.unwrap_or(20),
        "help_cycles":4,"launches":launches,"idle_stops":launches,"ttl_ms":150,
        "max_consecutive_misses":misses,"skipped":4-launches
    }))
}

fn query(exe: &Path, q: &str) -> Result<(String, Option<String>)> {
    let run = session(exe, &SEARCH, FAST, json!({}), true, |s| {
        let (data, _) = s.help(json!({"query":q}))?;
        // Ping is processed after the post-reply prediction. Give a launched peer time to log.
        s.request("ping", json!({}))?;
        sleep(Duration::from_millis(100));
        if q == "echo" && data["tools"].as_array().unwrap().len() != 2 {
            return Err("Expected two exact echo matches".into());
        }
        Ok(data["tools"][0]["name"]
            .as_str()
            .unwrap_or_default()
            .to_owned())
    })?;
    // EOF can terminate an unclaimed peer without a graceful stop. Session checks every PID lock.
    if run.peers.len() > 1 || run.peers.iter().any(|p| !p.listed || p.calls != 0) {
        return Err(format!("Unexpected peer activity for {q}").into());
    }
    Ok((run.value, run.peers.into_iter().next().map(|p| p.alias)))
}

fn routing(exe: &Path) -> Result<Value> {
    let mut count = 0;
    for line in include_str!("../tests/search/tune.jsonl")
        .lines()
        .chain(include_str!("../tests/search/held-out.jsonl").lines())
    {
        let row: Value = serde_json::from_str(line)?;
        let q = row["query"].as_str().ok_or("Missing query")?;
        if let Some(alias) = query(exe, q)?.1 {
            return Err(format!("False positive for {q}: {alias}").into());
        }
        count += 1;
    }
    if count != 32 {
        return Err("Expected 32 search fixtures".into());
    }
    let overlap = [
        "check available physical memory",
        "search source code for an exact phrase",
        "echo",
    ];
    for q in overlap {
        if query(exe, q)?.1.is_some() {
            return Err(format!("Ambiguous launch for {q}").into());
        }
    }
    let mut correct = 0;
    let mut launches = 0;
    let mut hits = 0;
    let mut total = 0;
    for (alias, queries) in [
        (
            "gateway",
            ["record screen", "desktop recording", "capture window video"],
        ),
        (
            "warden",
            [
                "repository lessons",
                "list learnings",
                "project review lessons",
            ],
        ),
        (
            "memory_srv",
            [
                "recall conversation",
                "saved conversation notes",
                "long term memory",
            ],
        ),
        (
            "docs",
            [
                "library documentation",
                "API reference examples",
                "lookup documentation",
            ],
        ),
    ] {
        for q in queries {
            let (first, peer) = query(exe, q)?;
            total += 1;
            correct += usize::from(first.starts_with(&format!("{alias}__")));
            launches += usize::from(peer.is_some());
            hits += usize::from(peer.as_deref() == Some(alias));
        }
    }
    Ok(
        json!({"native_and_negative":count,"false_positive_launches":0,"overlap":overlap.len(),
        "overlap_launches":0,"backend_queries":total,"correct_top1":correct,
        "precision_at_1":rounded(correct as f64/total as f64),"launches":launches,"correct_launches":hits}),
    )
}

fn run(args: &[String]) -> Result<Value> {
    let usage = "Usage: prewarm BLOODY_TOOLS_BIN [PAIRS]";
    if !(1..=2).contains(&args.len()) {
        return Err(usage.into());
    }
    let exe = fs::canonicalize(&args[0])?;
    let pairs: usize = args.get(1).map_or(Ok(8), |s| s.parse())?;
    if !(4..=32).contains(&pairs) || !pairs.is_multiple_of(2) {
        return Err(usage.into());
    }
    // Process creation alone can exceed the default cutoff. Keep miss backoff out of both probes.
    let fast = cycles(&exe, FAST, 10, None)?;
    let calibration = cycles(&exe, FAST, 10, Some(150))?;
    if calibration["launches"] != 1 {
        return Err("Expected one calibration launch at the higher cutoff".into());
    }
    let backoff = cycles(&exe, SLOW, 3, None)?;
    if backoff["launches"] != 3 {
        return Err("Expected three misses then backoff".into());
    }
    let search = routing(&exe)?;
    let slow = paired(&exe, pairs, SLOW, 450, "a")?;
    let prepared = paired(
        &exe,
        pairs,
        Load {
            delay_ms: 50,
            alloc_mb: 24,
        },
        150,
        "a",
    )?;
    let eviction = paired(&exe, pairs, SLOW, 50, "b")?;
    Ok(
        json!({"platform":env::consts::OS,"pairs_per_scenario":pairs,"max_live":1,"max_slots":1,
        "errors":0,"orphans":0,"verified_calls":pairs*6,"slow_hit":slow,"prepared_hit":prepared,
        "demand_eviction":eviction,"fast":fast,"fast_control":calibration,"backoff":backoff,"search":search}),
    )
}

fn main() -> Result<()> {
    let args: Vec<_> = env::args().skip(1).collect();
    if let [flag, alias, delay, alloc] = args.as_slice()
        && flag == "--peer"
    {
        return peer(
            alias,
            Load {
                delay_ms: delay.parse()?,
                alloc_mb: alloc.parse()?,
            },
        );
    }
    match run(&args) {
        Ok(report) => println!("{}", serde_json::to_string_pretty(&report)?),
        Err(e) => {
            println!("{}", json!({"errors":1,"error":e.to_string()}));
            return Err(e);
        }
    }
    Ok(())
}
