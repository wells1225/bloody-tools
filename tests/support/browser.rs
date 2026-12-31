use super::{Fixture, frames, profile, trace};
use serde_json::{Value, json};
use std::{
    env, fs,
    path::Path,
    time::{Duration, Instant},
};

pub(super) fn peer() {
    #[cfg(windows)]
    assert!(super::hidden_console_with(std::process::id()));
    for name in ["PATH", "NODE_COMPILE_CACHE", "BRISK_PRIVATE_MARKER_TEST"] {
        assert!(env::var_os(name).is_none(), "{name} leaked");
    }
    let cwd = env::current_dir().unwrap();
    super::web_sandbox::check_scratch(&cwd);
    fs::write("page.tmp", "fixture").unwrap();
    let argv = env::args().skip(1).collect::<Vec<_>>();
    assert_eq!(argv[1..3], ["--json", "--concurrency=1"]);
    let input = argv.last().unwrap().as_str();
    let mut result = json!({"url":"about:blank","status":0,"title":cwd,"content":"aéx"});
    match input {
        "--html=sandbox-probe" => result["content"] = super::web_sandbox::probe().into(),
        #[cfg(windows)]
        "--html=sandbox-identity" => result["content"] = super::web_sandbox::identity().into(),
        "--html=oversize" => return println!("{}", "x".repeat(1_048_576)),
        "--html=page-timeout" => std::process::exit(5),
        "--html=oversized-png" => {
            assert_eq!(argv[0], "screenshot");
            result = json!({"url":"about:blank","status":0,"content_type":"image/png","width":960,"height":540,
                "base64":format!("iVBORw0KGgoAAAANSUhEUgAA{}", "A".repeat(1_048_576))});
        }
        "--html=hang" => return std::thread::sleep(Duration::from_secs(8)),
        "--html=invalid" => return println!("not JSON"),
        "--html=missing" => return println!(r#"{{"url":"about:blank","status":0}}"#),
        "--html=error" => {
            println!(r#"{{"error":{{"code":"no_such_element","message":"private diagnostics"}}}}"#);
            std::process::exit(6);
        }
        "--html=shot" => {
            assert_eq!(argv[0], "screenshot");
            result = json!({"url":"about:blank","status":0,"content_type":"image/png","width":960,"height":540,
                "base64":"iVBORw0KGgoAAAANSUhEUg=="});
        }
        "--html=--output=X" => {
            assert_eq!(
                argv[3..],
                [
                    "--timeout=5000",
                    "--no-js",
                    "--selector=--flag",
                    "--wait-for=#ready",
                    input
                ]
            );
        }
        "http://[::1]:8000/index" => result["url"] = input.into(),
        _ => {
            let events = Path::new(input.strip_prefix("--html=").unwrap());
            assert_eq!(fs::read_to_string(events).unwrap(), "start\necho\nstop\n");
        }
    }
    println!("{result}");
}

pub(super) fn test() {
    let f = Fixture::new();
    profile(&f);
    let engine = env::current_exe().unwrap();
    let binary = engine.to_str().unwrap();
    let mut input = String::new();
    let tool = json!({"tool":"demo__echo"});
    let page = |html: Value| json!({"tool":"browse","args":{"html":html,"timeout_ms":100}});
    for req in [
        tool.clone(),
        json!({"tool":"browse","args":{"url":"file:///not-allowed"}}),
        page(json!(f.0.path().join("events"))),
        page(json!("invalid")),
        page(json!("missing")),
        page(json!("error")),
        page(json!("oversize")),
        page(json!("hang")),
        page(json!("page-timeout")),
        json!({"tool":"browse","args":{"html":"oversized-png","format":"screenshot"}}),
        json!({"tool":"browse","args":{"url":"http://[::1]:8000/index"}}),
        tool,
    ] {
        input.push_str(&format!("{req}\n"));
    }
    let start = Instant::now();
    let out = f.run(
        &[
            "--browser",
            binary,
            "--catalog",
            "catalog.json",
            "rpc",
            "--trust-workspace-programs",
        ],
        input.as_bytes(),
    );
    assert!(
        start.elapsed() < Duration::from_secs(7),
        "browser deadline was ignored"
    );
    assert!(out.status.success(), "{out:?}");
    let rows = frames(&out.stdout);
    assert_eq!(rows.len(), 12);
    assert_eq!(rows[0]["ok"], true);
    assert_eq!(rows[1]["error"]["code"], "invalid_argument");
    assert!(rows[1]["error"]["outcome_unknown"].is_null());
    assert_eq!(rows[2]["data"]["content"], "aéx", "{}", rows[2]);
    let dir = Path::new(rows[2]["data"]["title"].as_str().unwrap());
    assert!(!dir.exists(), "browser scratch directory leaked");
    for (row, code) in rows[3..10].iter().zip([
        "browser",
        "browser",
        "no_such_element",
        "limit",
        "timeout",
        "timeout",
        "limit",
    ]) {
        assert_eq!(row["error"]["code"], code, "{row}");
        if code == "timeout" {
            assert_eq!(row["error"]["outcome_unknown"], true, "{row}");
        }
        assert!(!row.to_string().contains("private diagnostics"));
    }
    assert_eq!(rows[10]["data"]["url"], "http://[::1]:8000/index");
    assert_eq!(rows[11]["ok"], true);
    assert_eq!(trace(&f), "start\necho\nstop\n".repeat(2));
    let out = f.run(
        &[
            "--json",
            "--browser",
            binary,
            "browse",
            "--stdin",
            "--no-js",
            "--selector=--flag",
            "--wait-for",
            "#ready",
            "--bytes",
            "2",
        ],
        b"--output=X",
    );
    let result: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(result["truncated"], true, "{result}");
    assert_eq!(result["data"]["content"], "a");
    let input=br#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25"}}
{"jsonrpc":"2.0","method":"notifications/initialized"}
{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"brisk_browse","arguments":{"html":"shot","format":"screenshot"}}}
"#;
    let reply = frames(&f.run(&["mcp", "--browser", binary], input).stdout);
    let content = &reply[1]["result"]["content"];
    assert_eq!(content[1]["type"], "image", "{content}");
    assert_eq!(content[1]["mimeType"], "image/png");
    assert!(!content[0]["text"].as_str().unwrap().contains("base64"));
}
