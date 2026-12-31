use serde_json::{Value, json};
use std::collections::HashSet;
use std::env;
use std::ffi::OsString;
use std::fs;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

const USAGE: &str = "bench_sandbox BRISK_EXE [--fixture] [--browser PATH [--local-http]]
    [--firecrawl PATH --scrape-url PUBLIC_URL --expect TEXT] [--trials N] [--warmup N]";
const HTML: &str = "<html><head><title>Bench</title></head><body><h1>Brisk Sandbox Bench</h1><p>Marker 42</p></body></html>";
const MARKER: &str = "Brisk Sandbox Bench";
const PROBE_URL: &str = "https://example.invalid/brisk-sandbox-probe";

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

struct Options {
    exe: PathBuf,
    fixture: bool,
    browser: Option<PathBuf>,
    local_http: bool,
    firecrawl: Option<PathBuf>,
    url: Option<String>,
    expected: Option<String>,
    trials: usize,
    warmup: usize,
}

fn options(mut args: impl Iterator<Item = OsString>) -> Result<Options> {
    let mut opts = Options {
        exe: PathBuf::from(args.next().ok_or(USAGE)?).canonicalize()?,
        browser: None,
        local_http: false,
        fixture: false,
        firecrawl: None,
        url: None,
        expected: None,
        trials: 11,
        warmup: 2,
    };
    let mut seen = HashSet::new();
    while let Some(arg) = args.next() {
        let raw = arg.to_str().ok_or(USAGE)?;
        let (flag, value) = raw
            .split_once('=')
            .map_or((raw, None), |(k, v)| (k, Some(v)));
        if !seen.insert(flag.to_owned()) {
            return Err("duplicate benchmark option".into());
        }
        let mut next = || {
            value
                .map(OsString::from)
                .or_else(|| args.next())
                .filter(|v| !v.is_empty())
                .ok_or(USAGE)
        };
        match flag {
            "--fixture" if value.is_none() => opts.fixture = true,
            "--local-http" if value.is_none() => opts.local_http = true,
            "--browser" => opts.browser = Some(PathBuf::from(next()?).canonicalize()?),
            "--firecrawl" => opts.firecrawl = Some(PathBuf::from(next()?).canonicalize()?),
            "--scrape-url" => opts.url = Some(next()?.into_string().map_err(|_| USAGE)?),
            "--expect" => opts.expected = Some(next()?.into_string().map_err(|_| USAGE)?),
            "--trials" => opts.trials = next()?.to_str().ok_or(USAGE)?.parse()?,
            "--warmup" => opts.warmup = next()?.to_str().ok_or(USAGE)?.parse()?,
            _ => return Err(USAGE.into()),
        }
    }
    if (!opts.fixture && opts.browser.is_none() && opts.firecrawl.is_none())
        || (opts.local_http && opts.browser.is_none())
        || opts.firecrawl.is_some() != opts.url.is_some()
        || opts.firecrawl.is_some() != opts.expected.is_some()
        || opts.trials == 0
    {
        return Err(USAGE.into());
    }
    Ok(opts)
}

#[derive(Default)]
struct Samples {
    unsandboxed: Vec<u64>,
    sandboxed: Vec<u64>,
}

fn stats(values: &mut [u64]) -> Value {
    values.sort_unstable();
    let n = values.len();
    let mut result = json!({"min":values[0],"median":values[n/2],"max":values[n-1]});
    if n >= 100 {
        result["p95"] = values[(95 * n).div_ceil(100) - 1].into();
    }
    result
}

impl Samples {
    fn report(mut self, case: &str) -> Value {
        let trials = self.unsandboxed.len();
        let off = stats(&mut self.unsandboxed);
        let on = stats(&mut self.sandboxed);
        let delta =
            |field: &str| -> Option<i64> { Some(on[field].as_i64()? - off[field].as_i64()?) };
        json!({
            "case":case, "trials":trials, "unit":"us", "failures":0,
            "unsandboxed":off, "sandboxed":on,
            "delta_median_us":delta("median"), "delta_p95_us":delta("p95")
        })
    }
}

fn measure(
    warmup: usize,
    trials: usize,
    mut run: impl FnMut(bool) -> Result<u64>,
) -> Result<Samples> {
    for _ in 0..warmup {
        run(false)?;
        run(true)?;
    }
    let mut samples = Samples::default();
    for i in 0..trials {
        for enabled in [i % 2 != 0, i % 2 == 0] {
            let elapsed = run(enabled)?;
            if enabled {
                samples.sandboxed.push(elapsed);
            } else {
                samples.unsandboxed.push(elapsed);
            }
        }
    }
    Ok(samples)
}

enum Workload<'a> {
    Inline,
    Loopback(&'a str),
    Scrape { url: &'a str, expected: &'a str },
    Fixture,
}

impl Workload<'_> {
    fn request(&self) -> (&str, &str, &str) {
        match self {
            Self::Inline => ("browse", "html", HTML),
            Self::Loopback(url) => ("browse", "url", url),
            Self::Scrape { url, .. } => ("scrape", "url", url),
            Self::Fixture => ("scrape", "url", PROBE_URL),
        }
    }

    fn check(&self, reply: &Value, enabled: bool) -> Result<()> {
        if reply["ok"] != true || reply["truncated"] == true {
            let code = reply["error"]["code"]
                .as_str()
                .unwrap_or("incomplete response");
            return Err(format!("Brisk failed ({code})").into());
        }
        let data = &reply["data"];
        let (field, marker) = match self {
            Self::Loopback(_) if data["status"] != 200 => {
                return Err("unexpected local HTTP status".into());
            }
            Self::Inline | Self::Loopback(_) => ("content", MARKER),
            Self::Fixture | Self::Scrape { .. } => {
                if data["source"] != "local"
                    || data["blocked"] != false
                    || !matches!(data["metadata"]["statusCode"].as_u64(), Some(200..=299))
                {
                    return Err("blocked, non-local or unsuccessful scrape".into());
                }
                let expected = match self {
                    Self::Scrape { expected, .. } => *expected,
                    _ if enabled => "access denied",
                    _ => "readable",
                };
                ("markdown", expected)
            }
        };
        let valid = match self {
            Self::Fixture => data[field] == marker,
            _ => data[field].as_str().is_some_and(|s| s.contains(marker)),
        };
        if !valid {
            return Err("response missing the required marker".into());
        }
        Ok(())
    }
}

struct Rpc {
    child: Child,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
    next_id: u64,
}

impl Rpc {
    fn start(mut command: Command) -> Result<Self> {
        let mut child = command
            .arg("rpc")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        Ok(Self {
            input: child.stdin.take().unwrap(),
            output: BufReader::new(child.stdout.take().unwrap()),
            child,
            next_id: 0,
        })
    }

    fn request(&mut self, workload: &Workload, enabled: bool) -> Result<u64> {
        let id = self.next_id;
        self.next_id += 1;
        let (tool, arg, value) = workload.request();
        let line = json!({"id":id,"tool":tool,"args":{(arg):value}}).to_string();
        let mut response = String::new();
        let started = Instant::now();
        writeln!(self.input, "{line}")?;
        self.input.flush()?;
        self.output.read_line(&mut response)?;
        let elapsed = started.elapsed().as_micros() as u64;
        let reply: Value = serde_json::from_str(&response)?;
        if reply["id"] != id {
            return Err("RPC response ID mismatch".into());
        }
        workload.check(&reply, enabled)?;
        Ok(elapsed)
    }

    fn close(mut self) -> Result<()> {
        drop(self.input);
        drop(self.output);
        if !self.child.wait()?.success() {
            return Err("RPC process failed".into());
        }
        Ok(())
    }
}

fn run_cli(mut command: Command, workload: &Workload, enabled: bool) -> Result<u64> {
    let (tool, arg, value) = workload.request();
    command.args(["--json", tool]);
    if arg == "html" {
        command.arg("--html");
    }
    command.arg(value);
    let started = Instant::now();
    let output = command.output()?;
    let elapsed = started.elapsed().as_micros() as u64;
    let reply: Value = serde_json::from_slice(&output.stdout)?;
    workload.check(&reply, enabled)?;
    if !output.status.success() {
        return Err("CLI process failed".into());
    }
    Ok(elapsed)
}

fn compare(
    opts: &Options,
    dir: &Path,
    name: &str,
    program: &Path,
    workload: Workload,
) -> Result<()> {
    let command = |enabled| {
        let mut cmd = Command::new(&opts.exe);
        cmd.current_dir(dir)
            .env("TMPDIR", dir)
            .env("TMP", dir)
            .env("TEMP", dir);
        if enabled {
            cmd.arg("--sandbox-web-tools");
        }
        let flag = if matches!(workload, Workload::Inline | Workload::Loopback(_)) {
            "--browser"
        } else {
            "--firecrawl"
        };
        cmd.arg(flag).arg(program);
        cmd
    };
    let cli = measure(opts.warmup, opts.trials, |on| {
        run_cli(command(on), &workload, on)
    })?;
    println!("{}", cli.report(&format!("{name}-cli")));

    let off = Rpc::start(command(false))?;
    let on = match Rpc::start(command(true)) {
        Ok(rpc) => rpc,
        Err(e) => {
            let _ = off.close();
            return Err(e);
        }
    };
    let mut sessions = [off, on];
    let result = measure(opts.warmup, opts.trials, |on| {
        sessions[on as usize].request(&workload, on)
    });
    let [off, on] = sessions.map(Rpc::close);
    let rpc = result?;
    off?;
    on?;
    println!("{}", rpc.report(&format!("{name}-rpc")));
    Ok(())
}

fn http_response(body: &str) -> String {
    format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
}

struct LocalServer {
    addr: SocketAddr,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl LocalServer {
    fn start() -> io::Result<Self> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let addr = listener.local_addr()?;
        let stop = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&stop);
        let response = http_response(HTML);
        let thread = thread::Builder::new().spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { break };
                if flag.load(Ordering::Acquire) {
                    break;
                }
                let timeout = Some(Duration::from_secs(2));
                if stream.set_read_timeout(timeout).is_err()
                    || stream.set_write_timeout(timeout).is_err()
                {
                    continue;
                }
                let reader = BufReader::new((&stream).take(16384));
                for line in reader.lines() {
                    match line {
                        Ok(line) if line.is_empty() => {
                            let _ = stream.write_all(response.as_bytes());
                            break;
                        }
                        Err(_) => break,
                        _ => {}
                    }
                }
            }
        })?;
        Ok(Self {
            addr,
            stop,
            thread: Some(thread),
        })
    }
}

impl Drop for LocalServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if TcpStream::connect_timeout(&self.addr, Duration::from_secs(1)).is_ok()
            && let Some(thread) = self.thread.take()
        {
            let _ = thread.join();
        }
    }
}

fn run_fcb_fixture() -> Result<()> {
    let result = match fs::read_to_string("../outside") {
        Ok(contents) if contents == MARKER => "readable",
        Err(e) if e.kind() == io::ErrorKind::PermissionDenied => "access denied",
        _ => return Err("unexpected fixture read result".into()),
    };
    println!(
        "{}",
        json!({"success":true,"data":{
            "source":"local","markdown":result,"metadata":{
                "url":PROBE_URL,"sourceURL":PROBE_URL,"statusCode":200,
                "engine":"local-fetch","creditsUsed":0
            }
        }})
    );
    Ok(())
}

fn main() -> Result<()> {
    if env::args_os()
        .nth(1)
        .is_some_and(|v| v == "--help" || v == "-h")
    {
        println!("{USAGE}");
        return Ok(());
    }
    if env::args_os().nth(1).is_some_and(|v| v == "scrape")
        && env::args_os().nth(2).is_some_and(|v| v == PROBE_URL)
    {
        return run_fcb_fixture();
    }
    let opts = options(env::args_os().skip(1))?;
    let temp = tempfile::tempdir()?;
    let dir = temp.path();
    if opts.fixture {
        fs::write(dir.join("outside"), MARKER)?;
        compare(
            &opts,
            dir,
            "scrape-fixture",
            &env::current_exe()?,
            Workload::Fixture,
        )?;
    }
    if let Some(browser) = &opts.browser {
        compare(&opts, dir, "browse-html", browser, Workload::Inline)?;
        if opts.local_http {
            let server = LocalServer::start()?;
            let url = format!("http://{}/bench.html", server.addr);
            compare(
                &opts,
                dir,
                "browse-local-http",
                browser,
                Workload::Loopback(&url),
            )?;
        }
    }
    if let (Some(fcb), Some(url), Some(expected)) = (&opts.firecrawl, &opts.url, &opts.expected) {
        compare(
            &opts,
            dir,
            "scrape",
            fcb,
            Workload::Scrape { url, expected },
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn options_require_one_unambiguous_value_per_flag() {
        let exe = env::current_exe().unwrap();
        let parse = |args: &[&str]| {
            options(
                std::iter::once(exe.clone().into_os_string())
                    .chain(args.iter().map(OsString::from)),
            )
        };
        let opts = parse(&["--fixture", "--trials=101", "--warmup", "5"]).unwrap();
        assert_eq!((opts.trials, opts.warmup), (101, 5));
        assert!(parse(&["--fixture", "--trials=5", "--trials", "1"]).is_err());
        assert!(parse(&["--fixture", "--fixture"]).is_err());
        assert!(parse(&["--fixture=false"]).is_err());
        assert!(parse(&["--fixture", "--trials=", "1"]).is_err());
    }

    #[test]
    fn exclude_warmup_from_stats() {
        let mut order = vec![];
        let mut off = [1000, 10, 11].into_iter();
        let mut on = [2000, 12, 13].into_iter();
        let samples = measure(1, 2, |enabled| {
            order.push(enabled);
            Ok(if enabled {
                on.next().unwrap()
            } else {
                off.next().unwrap()
            })
        })
        .unwrap();
        assert_eq!(order, [false, true, false, true, true, false]);
        assert_eq!(samples.unsandboxed, [10, 11]);
        assert_eq!(samples.sandboxed, [12, 13]);
    }

    #[test]
    fn incomplete_pairs_never_produce_a_timing() {
        for warmup in [0, 1] {
            assert!(
                measure(warmup, 2, |on| if on {
                    Err("failed".into())
                } else {
                    Ok(42)
                })
                .is_err()
            );
        }
    }

    #[test]
    fn report_signed_deltas_and_only_show_p95_for_large_samples() {
        let sample = Samples {
            unsandboxed: (1..=100).rev().collect(),
            sandboxed: (11..=110).collect(),
        };
        let result = sample.report("probe");
        assert_eq!(
            result["unsandboxed"],
            json!({"min":1,"median":51,"p95":95,"max":100})
        );
        assert_eq!(result["delta_median_us"], 10);
        assert_eq!(result["delta_p95_us"], 10);
        let short = Samples {
            unsandboxed: vec![23],
            sandboxed: vec![20],
        }
        .report("short");
        assert_eq!(short["delta_median_us"], -3);
        assert_eq!(short["delta_p95_us"], Value::Null);
    }

    #[test]
    fn reject_error_pages_and_wrong_sandbox_results() {
        let workload = Workload::Scrape {
            url: PROBE_URL,
            expected: "readable",
        };
        let mut page = json!({"ok":true,"data":{"markdown":"readable","source":"local","blocked":false,"metadata":{"statusCode":200}}});
        assert!(workload.check(&page, true).is_ok());
        assert!(Workload::Fixture.check(&page, false).is_ok());
        assert!(Workload::Fixture.check(&page, true).is_err());
        page["truncated"] = true.into();
        assert!(workload.check(&page, false).is_err());
        page["truncated"] = false.into();
        page["data"]["source"] = "cloud".into();
        assert!(workload.check(&page, false).is_err());
        page["data"]["source"] = "local".into();
        page["data"]["blocked"] = true.into();
        assert!(workload.check(&page, true).is_err());
        page["data"]["blocked"] = false.into();
        page["data"]["metadata"]["statusCode"] = 404.into();
        assert!(workload.check(&page, true).is_err());
        page["data"]["metadata"]["statusCode"] = 200.into();
        page["data"]["markdown"] = "other page".into();
        assert!(workload.check(&page, true).is_err());
        page["data"]["markdown"] = "unreadable".into();
        assert!(Workload::Fixture.check(&page, false).is_err());
        page["data"]["markdown"] = "access denied".into();
        assert!(Workload::Fixture.check(&page, true).is_ok());
        assert!(Workload::Fixture.check(&page, false).is_err());
    }

    #[test]
    fn loopback_requires_the_fixture_status_and_page_marker() {
        let local = Workload::Loopback("http://127.0.0.1/");
        let mut page = json!({"ok":true,"data":{"status":200,"content":MARKER}});
        assert!(local.check(&page, true).is_ok());
        page["data"]["status"] = 500.into();
        assert!(local.check(&page, false).is_err());
        page["data"]["status"] = 200.into();
        page["data"]["content"] = "other page".into();
        assert!(local.check(&page, true).is_err());
    }

    #[test]
    fn http_response_formats_headers_and_body() {
        let response = http_response(HTML);
        let (head, body) = response.split_once("\r\n\r\n").unwrap();
        assert!(head.starts_with("HTTP/1.1 200 OK\r\n"));
        assert!(head.contains(&format!("Content-Length: {}", HTML.len())));
        assert!(head.contains("Connection: close"));
        assert_eq!(body, HTML);
    }

    #[test]
    fn loopback_server_serves_fixed_page_and_stops_cleanly() {
        let server = LocalServer::start().unwrap();
        let mut stream = TcpStream::connect(server.addr).unwrap();
        stream
            .write_all(b"GET /bench.html HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n")
            .unwrap();
        let mut response = String::new();
        stream.read_to_string(&mut response).unwrap();
        assert_eq!(response, http_response(HTML));
    }
}
