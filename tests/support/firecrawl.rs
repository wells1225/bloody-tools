use super::{Fixture, bin, frames, profile, trace};
use serde_json::{Value, json};
use std::{env, path::Path, process::Command, time::Duration};

const URL: &str = "https://example.org/page?a=1&b=2";

pub(super) fn peer() {
    #[cfg(windows)]
    assert!(super::hidden_console_with(std::process::id()));
    assert_eq!(env::var("FIRECRAWL_CLOUD").unwrap(), "off");
    for name in [
        "PATH",
        "FIRECRAWL_API_KEY",
        "HTTPS_PROXY",
        "BRISK_PRIVATE_MARKER_TEST",
    ] {
        assert!(env::var_os(name).is_none(), "{name} leaked");
    }
    let cwd = env::current_dir().unwrap();
    for name in ["TMP", "HOME", "USERPROFILE"] {
        assert!(same_file::is_same_file(env::var_os(name).unwrap(), &cwd).unwrap());
    }
    let args = env::args().skip(1).collect::<Vec<_>>();
    let url = args[1].as_str();
    let timeout = if matches!(url, URL | super::web_sandbox::URL) {
        "10000"
    } else {
        "100"
    };
    assert_eq!(
        args,
        [
            "scrape",
            url,
            "--public-only",
            "--timeout",
            timeout,
            "--concurrency",
            "1",
            "--format",
            "markdown,links"
        ]
    );
    let mut result = json!({"success":true,"data":{
        "source":"local","markdown":"aéx","links":["https://example.org/next"],
        "warning":"local warning","diagnostic":"private diagnostics",
        "metadata":{"title":cwd,"url":url,"sourceURL":url,"statusCode":200,
                    "contentType":"text/html","engine":"local-fetch","creditsUsed":0}
    }});
    match url {
        super::web_sandbox::URL => result["data"]["markdown"] = super::web_sandbox::probe().into(),
        URL | "https://example.org/ok" => (),
        "https://example.org/blocked" => {
            result["data"]["blocked"] = true.into();
            result["data"]["markdown"] = "".into();
            result["data"]["metadata"]["statusCode"] = 403.into();
        }
        "https://example.org/missing" => {
            result["data"]["metadata"]["statusCode"] = 404.into();
            result["data"]["metadata"]["contentType"] = "text/plain".into();
            result["data"]["warning"] = Value::Null;
        }
        "https://example.org/refused" => {
            println!(
                "{}",
                json!({"success":false,"code":"BLOCKED_TARGET","error":"private diagnostics"})
            );
            std::process::exit(1);
        }
        "https://example.org/cloud" => result["data"]["source"] = "cloud".into(),
        "https://example.org/error" => result["error"] = "private diagnostics".into(),
        "https://example.org/bad" => return println!("private diagnostics"),
        "https://example.org/exit" => {
            eprintln!("private diagnostics");
            println!("{result}");
            std::process::exit(1);
        }
        "https://example.org/large" => return println!("{}", "x".repeat(1_048_576)),
        "https://example.org/hang" => return std::thread::sleep(Duration::from_secs(8)),
        _ => panic!("unexpected URL"),
    }
    println!("{result}");
}

pub(super) fn test() {
    let f = Fixture::new();
    let exe = env::current_exe().unwrap();
    let path = exe.to_str().unwrap();
    let plain = Command::new(bin())
        .current_dir(f.0.path())
        .env("FIRECRAWL_CLOUD", "on")
        .env("FIRECRAWL_API_KEY", "synthetic")
        .env("HTTPS_PROXY", "synthetic")
        .env("BRISK_PRIVATE_MARKER_TEST", "synthetic")
        .arg(format!("--firecrawl={path}"))
        .args(["scrape", URL])
        .output()
        .unwrap();
    assert!(plain.status.success(), "{plain:?}");
    assert_eq!(plain.stdout, "aéx".as_bytes());
    let warning = String::from_utf8(plain.stderr).unwrap();
    assert!(warning.contains("local warning"));
    assert!(!warning.contains("private diagnostics"));
    let blocked = f.run(
        &[
            "--firecrawl",
            path,
            "scrape",
            "https://example.org/blocked",
            "--timeout-ms",
            "100",
        ],
        b"",
    );
    assert!(blocked.status.success());
    assert!(blocked.stdout.is_empty());
    assert!(
        String::from_utf8(blocked.stderr)
            .unwrap()
            .contains("HTTP 403")
    );
    let missing = f.run(
        &[
            "--firecrawl",
            path,
            "scrape",
            "https://example.org/missing",
            "--timeout-ms",
            "100",
        ],
        b"",
    );
    assert!(missing.status.success());
    assert_eq!(missing.stdout, "aéx".as_bytes());
    let warning = String::from_utf8(missing.stderr).unwrap();
    assert!(warning.contains("HTTP 404"), "{warning:?}");
    assert!(!warning.contains("blocked"));
    let refused = f.value(&[
        "--firecrawl",
        path,
        "scrape",
        "https://example.org/refused",
        "--timeout-ms",
        "100",
    ]);
    assert_eq!(refused["error"]["code"], "denied");
    assert!(!refused.to_string().contains("private diagnostics"));
    let reply = f.value(&["--firecrawl", path, "scrape", URL, "--bytes", "2"]);
    assert_eq!(reply["truncated"], true);
    assert_eq!(reply["data"]["markdown"], "a");
    assert_eq!(reply["data"]["links"], json!(["https://example.org/next"]));
    assert_eq!(reply["data"]["metadata"]["url"], URL);
    assert_eq!(reply["data"]["warning"], "local warning");
    assert!(!reply.to_string().contains("private diagnostics"));
    assert!(!Path::new(reply["data"]["metadata"]["title"].as_str().unwrap()).exists());

    profile(&f);
    let cases = ["ok", "cloud", "error", "bad", "exit", "large", "hang"];
    let echo = "{\"tool\":\"demo__echo\"}\n";
    let mut input = echo.to_owned();
    for case in cases {
        let url = format!("https://example.org/{case}");
        let req = json!({"tool":"scrape","args":{"url":url,"timeout_ms":100}});
        input.push_str(&format!("{req}\n"));
    }
    input.push_str(echo);
    let out = f.run(
        &[
            "--firecrawl",
            path,
            "--catalog",
            "catalog.json",
            "rpc",
            "--trust-workspace-programs",
        ],
        input.as_bytes(),
    );
    assert!(out.status.success(), "{out:?}");
    assert!(out.stderr.is_empty());
    assert!(!String::from_utf8_lossy(&out.stdout).contains("private diagnostics"));
    let rows = frames(&out.stdout);
    assert_eq!(rows.len(), cases.len() + 2);
    assert_eq!(rows[0]["ok"], true);
    assert_eq!(rows[1]["data"]["markdown"], "aéx");
    for row in &rows[2..6] {
        assert_eq!(row["error"]["code"], "firecrawl", "{row}");
    }
    assert_eq!(rows[6]["error"]["code"], "limit");
    assert_eq!(rows[7]["error"]["code"], "timeout");
    assert_eq!(rows[7]["error"]["outcome_unknown"], true);
    assert_eq!(rows[8]["ok"], true);
    assert_eq!(trace(&f), "start\necho\nstop\n".repeat(2));

    let request = json!({"jsonrpc":"2.0","id":2,"method":"tools/call",
        "params":{"name":"brisk_scrape","arguments":{"url":URL}}});
    let input = format!(
        "{}\n{}\n{request}\n",
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25"}}),
        json!({"jsonrpc":"2.0","method":"notifications/initialized"})
    );
    for full in [false, true] {
        let mut args = vec!["mcp", "--firecrawl", path];
        if full {
            args.push("--full");
        }
        let reply = frames(&f.run(&args, input.as_bytes()).stdout);
        let page: Value =
            serde_json::from_str(reply[1]["result"]["content"][0]["text"].as_str().unwrap())
                .unwrap();
        assert_eq!(page["data"]["markdown"], "aéx");
        assert_eq!(page["data"]["source"], "local");
    }
}
