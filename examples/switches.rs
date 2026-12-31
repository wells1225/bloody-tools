use serde_json::{Value, json};
use std::env;
use std::fs;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Instant;

const GATEWAY: &str = "gateway__tool_search";
const WARDEN: &str = "warden__warden_list_learnings";

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

#[derive(Default)]
struct Timings {
    workflows: Vec<f64>,
    switches: Vec<f64>,
}

fn median(times: &mut [f64]) -> f64 {
    times.sort_unstable_by(f64::total_cmp);
    let i = times.len() / 2;
    (times[i - 1] + times[i]) / 2.0
}

fn ms(start: Instant) -> f64 {
    start.elapsed().as_secs_f64() * 1000.0
}

fn trial(
    exe: &Path,
    catalog: &Path,
    root: &Path,
    store: &Value,
    first: usize,
    times: &mut Timings,
) -> Result<()> {
    let mut cmd = Command::new(exe);
    cmd.current_dir(root)
        .args(["mcp", "--catalog"])
        .arg(catalog)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
    }
    let start = Instant::now();
    let mut child = cmd.spawn()?;
    let run = (|| -> Result<()> {
        let mut reader = BufReader::new(child.stdout.take().unwrap());
        let mut writer = child.stdin.take().unwrap();
        let mut request = |id: u32, method: &str, params: Value| -> Result<(Value, f64)> {
            if id == 2 {
                writeln!(
                    writer,
                    r#"{{"jsonrpc":"2.0","method":"notifications/initialized"}}"#
                )?;
            }
            let mut line =
                json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}).to_string();
            line.push('\n');
            let t = Instant::now();
            writer.write_all(line.as_bytes())?;
            writer.flush()?;
            line.clear();
            reader.by_ref().take(1024 * 1024).read_line(&mut line)?;
            let dt = ms(t);
            if !line.ends_with('\n') {
                return Err("Missing or oversized response".into());
            }
            let mut msg: Value = serde_json::from_str(&line)?;
            if msg["id"] != id || !msg["result"].is_object() || msg["result"]["isError"] == true {
                return Err(format!(
                    "Request {id} failed. Check the trusted catalogs and programs."
                )
                .into());
            }
            Ok((msg["result"].take(), dt))
        };
        let (init, _) = request(
            1,
            "initialize",
            json!({"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"bloody-tools-measure","version":"1"}}),
        )?;
        if init["serverInfo"]["name"] != "bloody-tools" {
            return Err("Expected Bloody Tools".into());
        }
        let (list, _) = request(2, "tools/list", json!({}))?;
        let tools = list["tools"].as_array().ok_or("Expected MCP tools")?;
        for name in [GATEWAY, WARDEN] {
            if !tools.iter().any(|t| t["name"] == name) {
                return Err(format!("Missing {name} in catalog").into());
            }
        }
        for i in 0..10 {
            let gateway = (i + first).is_multiple_of(2);
            let params = if gateway {
                json!({"name":GATEWAY,"arguments":{"query":"screen recording","limit":3}})
            } else {
                json!({"name":WARDEN,"arguments":{"repoPath":root}})
            };
            let (result, dt) = request(3 + i as u32, "tools/call", params)?;
            let text = result["content"][0]["text"]
                .as_str()
                .ok_or("Expected tool data")?;
            let data: Value = serde_json::from_str(text)?;
            if gateway {
                let ids = [
                    "screen.record_status",
                    "screen.record_stop",
                    "screen.record_start",
                ];
                if data["totalReturned"] != ids.len()
                    || !data["hits"].as_array().is_some_and(|hits| {
                        hits.len() == ids.len()
                            && hits.iter().zip(ids).all(|(hit, id)| hit["id"] == id)
                    })
                {
                    return Err("Unexpected Gateway results for screen recording".into());
                }
            } else if data["store"] != *store {
                return Err("Warden returned a different fixture".into());
            }
            if i != 0 {
                times.switches.push(dt);
            }
        }
        times.workflows.push(ms(start));
        Ok(())
    })();
    let status = child.wait()?;
    run?;
    if !status.success() {
        return Err(io::Error::other("Bloody Tools did not exit successfully").into());
    }
    Ok(())
}

fn main() -> Result<()> {
    let mut args = env::args_os().skip(1);
    let usage = "Usage: switches OLD_BLOODY OLD_CATALOG NEW_BLOODY NEW_CATALOG [PAIRS]";
    let mut path =
        || -> Result<PathBuf> { Ok(PathBuf::from(args.next().ok_or(usage)?).canonicalize()?) };
    let profiles = [(path()?, path()?), (path()?, path()?)];
    let pairs: usize = args
        .next()
        .map_or(Ok(24), |v| v.to_string_lossy().parse())?;
    if args.next().is_some() || !(4..=128).contains(&pairs) || !pairs.is_multiple_of(4) {
        return Err("Use a multiple of four from 4 to 128 for PAIRS".into());
    }
    let root = tempfile::tempdir()?;
    let store = json!({"schemaVersion":1,"updatedAt":"2026-12-01T00:00:00.000Z","rules":[],
        "pathInstructions":[{"pathPattern":"src/**","instructions":"Use a focused regression fixture."}]});
    let folder = root.path().join(".repo-warden");
    fs::create_dir(&folder)?;
    fs::write(folder.join("learnings.json"), serde_json::to_vec(&store)?)?;
    let mut times = [Timings::default(), Timings::default()];
    for i in 0..pairs {
        for j in [i % 2, 1 - i % 2] {
            let (exe, catalog) = &profiles[j];
            trial(
                exe,
                catalog,
                root.path(),
                &store,
                (i / 2) % 2,
                &mut times[j],
            )?;
        }
    }
    let [before, after] = times.map(|mut t| [median(&mut t.workflows), median(&mut t.switches)]);
    let report = |k: usize| {
        json!({"before_ms":before[k],"after_ms":after[k],
        "percent_less":100.0 * (1.0 - after[k] / before[k])})
    };
    println!(
        "{}",
        json!({"pairs":pairs,"verified_calls":20*pairs,
        "ten_calls":report(0),"switch":report(1)})
    );
    Ok(())
}
