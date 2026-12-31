use serde_json::{Value, json};
use std::{
    io::{self, BufRead, BufReader, Write},
    os::windows::{io::AsRawHandle, process::CommandExt},
    process::{Child, ChildStdin, ChildStdout, Command, Stdio},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};
use windows_sys::Win32::System::{
    ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX},
    Threading::CREATE_NO_WINDOW,
};

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1000.
}

fn memory(child: &Child) -> io::Result<PROCESS_MEMORY_COUNTERS_EX> {
    let mut m = PROCESS_MEMORY_COUNTERS_EX::default();
    let size = size_of_val(&m) as u32;
    m.cb = size;
    // The EX struct starts with PROCESS_MEMORY_COUNTERS. Its size selects the extended fields.
    if unsafe { GetProcessMemoryInfo(child.as_raw_handle(), (&raw mut m).cast(), size) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(m)
}

fn exchange(
    input: &mut ChildStdin,
    output: &mut impl BufRead,
    id: u32,
    method: &str,
    params: Value,
) -> io::Result<Value> {
    writeln!(
        input,
        "{}",
        json!({"jsonrpc":"2.0","id":id,"method":method,"params":params})
    )?;
    let mut line = String::new();
    output.read_line(&mut line)?;
    let mut reply: Value = serde_json::from_str(&line)?;
    if reply["jsonrpc"] != "2.0"
        || reply["id"] != id
        || !reply["result"].is_object()
        || reply.get("error").is_some()
    {
        return Err(io::Error::other("invalid stub reply"));
    }
    Ok(reply["result"].take())
}

fn session(
    mut input: ChildStdin,
    output: ChildStdout,
    demand: mpsc::Receiver<()>,
) -> io::Result<(ChildStdin, Instant, Duration, Instant)> {
    let mut output = BufReader::new(output);
    let init = exchange(
        &mut input,
        &mut output,
        1,
        "initialize",
        json!({"protocolVersion":"2025-11-25",
        "clientInfo":{"name":"prewarm-spike","version":"1"},"capabilities":{}}),
    )?;
    if init["serverInfo"]["name"] != "prewarm-stub"
        || init["protocolVersion"] != "2025-11-25"
        || !init["capabilities"]["tools"].is_object()
    {
        return Err(io::Error::other("wrong stub identity or capabilities"));
    }
    writeln!(
        input,
        "{}",
        json!({"jsonrpc":"2.0","method":"notifications/initialized"})
    )?;
    let list = exchange(&mut input, &mut output, 2, "tools/list", json!({}))?;
    if list["tools"][0]["name"] != "echo"
        || list["tools"][0]["inputSchema"] != json!({"type":"object","properties":{}})
    {
        return Err(io::Error::other("wrong stub schema"));
    }
    let ready = Instant::now();
    demand.recv().map_err(io::Error::other)?;
    let start = Instant::now();
    let call = exchange(
        &mut input,
        &mut output,
        3,
        "tools/call",
        json!({"name":"echo","arguments":{}}),
    )?;
    if call["isError"] != false || call["content"][0]["text"] != "stub:prewarm-stub:echo" {
        return Err(io::Error::other("wrong stub response"));
    }
    let end = Instant::now();
    Ok((input, ready, end - start, end))
}

struct Stub(Child);
impl Drop for Stub {
    fn drop(&mut self) {
        if !matches!(self.0.try_wait(), Ok(Some(_))) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}

fn sample(delay: u64, extra: u64, lead: u64, warm: bool) -> io::Result<Value> {
    let dir = tempfile::tempdir()?;
    let log = dir.path().join("events");
    let mut cmd = Command::new("node.exe");
    cmd.arg(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/examples/prewarm_stub.mjs"
    ))
    .args([
        "--delay-ms",
        &delay.to_string(),
        "--alloc-mb",
        &extra.to_string(),
        "--tools",
        "echo",
        "--log",
    ])
    .arg(&log)
    .creation_flags(CREATE_NO_WINDOW)
    .stdin(Stdio::piped())
    .stdout(Stdio::piped());
    let (trigger, demand) = mpsc::channel();
    let (tx, rx) = mpsc::channel();
    let start = Instant::now();
    let think = Duration::from_millis(lead);
    if !warm {
        thread::sleep(think);
    }
    let launch = Instant::now();
    let mut stub = Stub(cmd.spawn()?);
    let input = stub.0.stdin.take().unwrap();
    let output = stub.0.stdout.take().unwrap();
    let worker = thread::Builder::new().spawn(move || {
        let _ = tx.send(session(input, output, demand));
    })?;
    let dispatched = Instant::now();
    if warm {
        thread::sleep(think.saturating_sub(start.elapsed()));
    }
    let request = if warm { Instant::now() } else { launch };
    let _ = trigger.send(());
    let (input, ready, call, end) = rx
        .recv_timeout(Duration::from_secs(10))
        .map_err(io::Error::other)??;
    worker
        .join()
        .map_err(|_| io::Error::other("stub worker panicked"))?;
    let m = memory(&stub.0)?;
    drop(input);
    loop {
        if let Some(status) = stub.0.try_wait()? {
            if !status.success() {
                return Err(io::Error::other("unclean stub exit"));
            }
            break;
        }
        if end.elapsed() > Duration::from_secs(2) {
            return Err(io::Error::other("stub exit timeout"));
        }
        thread::sleep(Duration::from_millis(1));
    }
    let events = std::fs::read_to_string(log)?;
    if !events
        .lines()
        .map(|s| s.split_whitespace().last().unwrap_or(""))
        .eq(["start", "ready", "initialized", "call:echo", "stop"])
    {
        return Err(io::Error::other("unexpected stub event count or order"));
    }
    let mib = |bytes: usize| bytes as f64 / 1048576.;
    Ok(
        json!({"pid":stub.0.id(),"warm":warm,"lead_ms":lead,"actual_lead_ms":ms(request-launch),
        "handshake_ms":ms(ready-launch),"call_ms":ms(call),"blocked_ms":ms(end-request),
        "dispatch_ms":ms(dispatched-launch),"wall_ms":ms(end-start),
        "working_mib":mib(m.WorkingSetSize),"private_mib":mib(m.PrivateUsage),
        "peak_working_mib":mib(m.PeakWorkingSetSize),"peak_commit_mib":mib(m.PeakPagefileUsage)}),
    )
}

fn summary(samples: &[Value]) -> Value {
    let mut out = json!({});
    for k in [
        "handshake_ms",
        "call_ms",
        "blocked_ms",
        "dispatch_ms",
        "wall_ms",
        "actual_lead_ms",
        "working_mib",
        "private_mib",
        "peak_working_mib",
        "peak_commit_mib",
    ] {
        let mut values: Vec<_> = samples.iter().map(|s| s[k].as_f64().unwrap()).collect();
        values.sort_by(f64::total_cmp);
        let n = values.len();
        let median = (values[(n - 1) / 2] + values[n / 2]) / 2.;
        out[k] = json!([median, values[0], values[n - 1]]);
    }
    out
}

pub fn run() -> io::Result<Value> {
    let mut results = vec![];
    eprintln!(
        "\n| Delay / extra MiB | Lead ms | Mode | Handshake ms | Warm call ms | Blocked ms | Wall ms | Working MiB | Private MiB |\n|---|---|---|---|---|---|---|---|---|"
    );
    for (delay, extra) in [(0, 0), (30, 15), (350, 60)] {
        for lead in [100, 500] {
            let mut samples = vec![];
            for _ in 0..5 {
                for warm in [false, true] {
                    samples.push(sample(delay, extra, lead, warm)?);
                }
            }
            let mut group = json!({"delay_ms":delay,"extra_mib":extra,"lead_ms":lead});
            for (side, mode) in ["lazy", "overlap"].into_iter().enumerate() {
                let runs = samples
                    .iter()
                    .skip(side)
                    .step_by(2)
                    .cloned()
                    .collect::<Vec<_>>();
                let stats = summary(&runs);
                let cell = |k: &str| {
                    let v = stats[k].as_array().unwrap();
                    format!(
                        "{:.2} [{:.2}, {:.2}]",
                        v[0].as_f64().unwrap(),
                        v[1].as_f64().unwrap(),
                        v[2].as_f64().unwrap()
                    )
                };
                eprintln!(
                    "| {delay} / {extra} | {lead} | {mode} | {} | {} | {} | {} | {} | {} |",
                    cell("handshake_ms"),
                    cell("call_ms"),
                    cell("blocked_ms"),
                    cell("wall_ms"),
                    cell("working_mib"),
                    cell("private_mib")
                );
                group[mode] = stats;
            }
            group["samples"] = json!(samples);
            results.push(group);
        }
    }
    Ok(json!(results))
}
