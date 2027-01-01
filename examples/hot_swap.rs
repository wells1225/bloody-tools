//! Compare steady MCP traffic and idle catalog reloads against a local executable.
#[path = "hot_swap/publish.rs"]
mod publish;

use serde_json::{Value, json};
use std::{
    env, fs,
    io::{self, BufRead, BufReader, Write},
    path::Path,
    process::{Child, ChildStdout, Command, Stdio},
    thread,
    time::{Duration, Instant},
};

const CALLS: usize = 100;

fn stats(values: &mut [u64]) -> Value {
    values.sort_unstable();
    let n = values.len();
    let mut result = json!({"median":values[n/2],"min":values[0],"max":values[n-1]});
    if n >= 100 {
        result["p95"] = values[(95 * n).div_ceil(100) - 1].into();
    }
    result
}

#[cfg(windows)]
fn memory(child: &Child) -> windows_sys::Win32::System::ProcessStatus::PROCESS_MEMORY_COUNTERS {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::System::ProcessStatus::{
        GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS,
    };
    let mut usage = PROCESS_MEMORY_COUNTERS::default();
    // The child owns the process handle. The output buffer is writable and correctly sized.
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
    usage
}

#[cfg(windows)]
fn resident(child: &Child) -> u64 {
    (memory(child).WorkingSetSize / 1024) as u64
}

#[cfg(windows)]
fn finish(child: &mut Child) -> u64 {
    assert!(child.wait().unwrap().success());
    (memory(child).PeakWorkingSetSize / 1024) as u64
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

#[cfg(unix)]
fn finish(child: &mut Child) -> u64 {
    use std::os::unix::process::ExitStatusExt;
    let mut status = 0;
    let mut usage = std::mem::MaybeUninit::<libc::rusage>::uninit();
    // This child hasn't been reaped. Only read rusage after wait4 succeeds.
    let usage = unsafe {
        loop {
            let result = libc::wait4(child.id() as _, &mut status, 0, usage.as_mut_ptr());
            if result > 0 {
                break usage.assume_init();
            }
            assert_eq!(
                io::Error::last_os_error().kind(),
                io::ErrorKind::Interrupted
            );
        }
    };
    assert!(std::process::ExitStatus::from_raw(status).success());
    let units = if cfg!(target_os = "macos") { 1024 } else { 1 };
    usage.ru_maxrss as u64 / units
}

fn peer() {
    // Record every launch, even one that fails before the handshake.
    fs::File::create_new("peer-started").unwrap();
    let schema: Value = serde_json::from_slice(&fs::read("schema.json").unwrap()).unwrap();
    for line in io::stdin().lock().lines() {
        let frame: Value = serde_json::from_str(&line.unwrap()).unwrap();
        let Some(id) = frame.get("id") else { continue };
        let result = match frame["method"].as_str().unwrap() {
            "initialize" => json!({"protocolVersion":frame["params"]["protocolVersion"],
                "serverInfo":{"name":"bench","version":"1"},"capabilities":{"tools":{}}}),
            "tools/list" => {
                json!({"tools":[{"name":"echo","description":"Synthetic peer","inputSchema":schema}]})
            }
            other => panic!("unexpected peer request {other}"),
        };
        println!("{}", json!({"jsonrpc":"2.0","id":id,"result":result}));
    }
}

fn command(exe: &Path, dir: &Path) -> Command {
    let mut cmd = Command::new(exe);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
    }
    cmd.current_dir(dir);
    cmd
}

fn index(exe: &Path, dir: &Path, field: &str) -> Vec<u8> {
    let schema = json!({"type":"object","properties":{(field):{"type":"string"}},
        "required":[field],"additionalProperties":false});
    fs::write(dir.join("schema.json"), schema.to_string()).unwrap();
    let file = format!("{field}.json");
    let out = command(exe, dir)
        .args(["--json", "index", "manifest.json", &file])
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    assert_eq!(
        serde_json::from_slice::<Value>(&out.stdout).unwrap(),
        json!({"ok":true,"indexed":1})
    );
    fs::rename(
        dir.join("peer-started"),
        dir.join(format!("{field}-indexed")),
    )
    .unwrap();
    fs::read(dir.join(file)).unwrap()
}

fn request(id: usize, method: &str, params: &Value) -> String {
    json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}).to_string()
}

struct Session {
    child: Child,
    output: BufReader<ChildStdout>,
}

impl Session {
    fn start(exe: &Path, dir: &Path, enabled: bool) -> (Self, u64) {
        let mut cmd = command(exe, dir);
        cmd.args(["mcp", "--root", "workspace", "--catalog", "catalog.json"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped());
        if enabled {
            cmd.arg("--hot-swap");
        }
        let init = request(
            1,
            "initialize",
            &json!({"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"benchmark","version":"1"}}),
        );
        let ready = json!({"jsonrpc":"2.0","method":"notifications/initialized"});
        let list = request(2, "tools/list", &json!({}));
        let start = Instant::now();
        let mut child = cmd.spawn().unwrap();
        let output = BufReader::new(child.stdout.take().unwrap());
        let mut session = Self { child, output };
        let (hello, _) = session.exchange(&init, 1);
        assert_eq!(hello["serverInfo"]["name"], "bloody-tools");
        assert_eq!(hello["capabilities"]["tools"]["listChanged"], enabled);
        let (tools, _) = session.exchange(&format!("{ready}\n{list}"), 2);
        let elapsed = start.elapsed().as_micros() as u64;
        check_list(&tools, "text");
        (session, elapsed)
    }

    fn exchange(&mut self, frame: &str, id: usize) -> (Value, Duration) {
        let mut reply = String::new();
        let input = self.child.stdin.as_mut().unwrap();
        let start = Instant::now();
        writeln!(input, "{frame}").unwrap();
        input.flush().unwrap();
        self.output.read_line(&mut reply).unwrap();
        let elapsed = start.elapsed();
        let mut response: Value = serde_json::from_str(&reply).unwrap();
        assert_eq!(response["jsonrpc"], "2.0");
        assert_eq!(response["id"], id, "{response}");
        assert!(
            response.get("error").is_none() && response["result"].is_object(),
            "{response}"
        );
        (response["result"].take(), elapsed)
    }

    fn stop(mut self, dir: &Path) -> u64 {
        drop(self.child.stdin.take());
        assert_eq!(
            self.output.read_line(&mut String::new()).unwrap(),
            0,
            "unexpected trailing frame"
        );
        let peak = finish(&mut self.child);
        assert!(
            !dir.join("peer-started").try_exists().unwrap(),
            "backend launched during measurement"
        );
        peak
    }
}

fn check_list(result: &Value, field: &str) {
    let tools = result["tools"].as_array().unwrap();
    assert!(tools.iter().any(|t| t["name"] == "bloody_tools_run"));
    let echo = tools.iter().find(|t| t["name"] == "bench__echo").unwrap();
    assert_eq!(echo["inputSchema"]["required"], json!([field]));
}

#[derive(Default)]
struct Steady {
    launch: Vec<u64>,
    calls: Vec<u64>,
    idle: Vec<u64>,
    after: Vec<u64>,
    peak: Vec<u64>,
}

impl Steady {
    fn run(&mut self, exe: &Path, dir: &Path, enabled: bool) {
        let (mut session, launch) = Session::start(exe, dir, enabled);
        self.launch.push(launch);
        let params = json!({"name":"bloody_tools_run","arguments":{"tool":"json",
            "args":{"path":"fixture.json","pointer":"/name"}}});
        for id in 3..3 + CALLS {
            let (result, time) = session.exchange(&request(id, "tools/call", &params), id);
            assert_eq!(result["isError"], false, "{result}");
            let checked: Value =
                serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap();
            assert_eq!(
                checked,
                json!({"ok":true,"data":"checked","truncated":false})
            );
            self.calls.push(time.as_nanos() as u64);
        }
        self.idle.push(resident(&session.child));
        thread::sleep(Duration::from_secs(1));
        self.after.push(resident(&session.child));
        self.peak.push(session.stop(dir));
    }

    fn report(&mut self, name: &str) {
        println!(
            "{}",
            json!({"case":name,"n":self.launch.len(),"calls_per_trial":CALLS,
            "through_list_us":stats(&mut self.launch),"round_trip_ns":stats(&mut self.calls),
            "idle_kib":stats(&mut self.idle),"after_1s_idle_kib":stats(&mut self.after),
            "peak_kib":stats(&mut self.peak),"backend_spawns":0,"failures":0})
        );
    }
}

#[derive(Default)]
struct Reload {
    publish_retries: usize,
    notify: Vec<u64>,
    refresh: Vec<u64>,
    reject: Vec<u64>,
}

impl Reload {
    fn run(&mut self, exe: &Path, dir: &Path, updated: &[u8], trial: usize, trials: usize) {
        let (mut session, _) = Session::start(exe, dir, true);
        let mut temp = tempfile::NamedTempFile::new_in(dir).unwrap();
        temp.write_all(updated).unwrap();
        temp.as_file().sync_all().unwrap();
        // Sample different phases of the idle poll interval deterministically.
        thread::sleep(Duration::from_millis((150 * trial / trials) as u64));
        let (elapsed, notice) = thread::scope(|scope| {
            // Bound the idle wait even if the executable never sends the notification.
            let (tx, rx) = std::sync::mpsc::channel();
            let output = &mut session.output;
            scope.spawn(move || {
                let mut notice = String::new();
                output.read_line(&mut notice).unwrap();
                let _ = tx.send((Instant::now(), notice));
            });
            let retries =
                publish::persist(temp, &dir.join("catalog.json")).unwrap_or_else(|error| {
                    drop(session.child.stdin.take());
                    panic!("publishing catalog: {error}");
                });
            let start = Instant::now();
            self.publish_retries += retries;
            match rx.recv_timeout(Duration::from_secs(10)) {
                Ok((received, notice)) => (received.duration_since(start), notice),
                Err(error) => {
                    drop(session.child.stdin.take());
                    panic!("waiting for list_changed: {error}");
                }
            }
        });
        self.notify.push(elapsed.as_millis() as u64);
        assert_eq!(
            serde_json::from_str::<Value>(&notice).unwrap(),
            json!({"jsonrpc":"2.0","method":"notifications/tools/list_changed"})
        );
        let (tools, elapsed) = session.exchange(&request(3, "tools/list", &json!({})), 3);
        check_list(&tools, "payload");
        self.refresh.push(elapsed.as_micros() as u64);
        let stale = json!({"name":"bench__echo","arguments":{"text":"stale"}});
        let (reply, elapsed) = session.exchange(&request(4, "tools/call", &stale), 4);
        assert_eq!(reply["isError"], true);
        let error: Value =
            serde_json::from_str(reply["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(error["code"], "schema_mismatch");
        assert_eq!(error["tool"], "bench__echo");
        assert_eq!(error["generation"], 2);
        assert_eq!(error["current_schema"]["required"], json!(["payload"]));
        self.reject.push(elapsed.as_micros() as u64);
        session.stop(dir);
    }

    fn report(&mut self) {
        println!(
            "{}",
            json!({"case":"hot-swap-reload","n":self.notify.len(),
            "publish_retries":self.publish_retries,
            "notify_ms":stats(&mut self.notify),"refresh_us":stats(&mut self.refresh),
            "preflight_reject_us":stats(&mut self.reject),"backend_spawns":0,"failures":0})
        );
    }
}

fn main() {
    let args: Vec<_> = env::args_os().skip(1).collect();
    if args.first().is_some_and(|arg| arg == "--peer") {
        return peer();
    }
    assert!(
        (1..=2).contains(&args.len()),
        "hot_swap BLOODY_TOOLS [TRIALS]"
    );
    let trials: usize = args
        .get(1)
        .map_or(11, |arg| arg.to_str().unwrap().parse().unwrap());
    assert!(
        (5..=101).contains(&trials) && trials % 2 == 1,
        "TRIALS must be odd, 5 through 101"
    );
    let exe = Path::new(&args[0]).canonicalize().unwrap();
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    fs::create_dir(dir.join("workspace")).unwrap();
    fs::write(dir.join("workspace/fixture.json"), r#"{"name":"checked"}"#).unwrap();
    let manifest = json!({"version":1,"servers":{"bench":{"server_name":"bench",
        "command":env::current_exe().unwrap(),"args":["--peer"],"cwd":dir,"allow":["echo"]}}});
    fs::write(dir.join("manifest.json"), manifest.to_string()).unwrap();
    let initial = index(&exe, dir, "text");
    let updated = index(&exe, dir, "payload");
    let mut steady = [Steady::default(), Steady::default()];
    let mut reload = Reload::default();
    for trial in 0..trials {
        fs::write(dir.join("catalog.json"), &initial).unwrap();
        for enabled in [trial % 2 == 1, trial % 2 == 0] {
            steady[usize::from(enabled)].run(&exe, dir, enabled);
        }
        reload.run(&exe, dir, &updated, trial, trials);
    }
    steady[0].report("mcp-steady-off");
    steady[1].report("mcp-steady-on");
    reload.report();
}
