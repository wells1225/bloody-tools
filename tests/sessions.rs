mod support;
use serde_json::{Value, json};
use support::Fixture;

fn message(id: i64, method: &str, params: Value) -> Value {
    json!({"jsonrpc":"2.0","id":id,"method":method,"params":params})
}

fn mcp(f: &Fixture, flags: &[&str], requests: &[Value]) -> Vec<Value> {
    let mut input = format!(
        "{}\n{}\n",
        message(
            0,
            "initialize",
            json!({"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"test","version":"1"}})
        ),
        json!({"jsonrpc":"2.0","method":"notifications/initialized"})
    );
    for r in requests {
        input.push_str(&format!("{r}\n"))
    }
    let mut cmd = vec!["mcp"];
    cmd.extend_from_slice(flags);
    let out = f.run(&cmd, input.as_bytes());
    assert!(out.status.success(), "{out:?}");
    assert!(out.stderr.is_empty());
    String::from_utf8(out.stdout)
        .unwrap()
        .lines()
        .map(|s| serde_json::from_str(s).unwrap())
        .collect()
}
fn content(message: &Value) -> Value {
    serde_json::from_str(message["result"]["content"][0]["text"].as_str().unwrap()).unwrap()
}

#[test]
fn speculative_prewarm_only_applies_to_long_lived_sessions() {
    let f = Fixture::new();
    for name in [
        "switch",
        "setup",
        "index",
        "call",
        "tools",
        "help",
        "ls",
        "demo__echo",
    ] {
        let error = f.value(&[name, "--speculative-prewarm", "--json"]);
        assert_eq!(
            error["error"]["code"], "invalid_argument",
            "{name}: {error}"
        );
        assert_eq!(
            error["error"]["message"],
            "--speculative-prewarm is for rpc or mcp only"
        );
    }
}

#[test]
fn global_paths_accept_inline_values_and_reject_ambiguity() {
    let f = Fixture::new();
    f.file("repo=1/log", "--root=unchanged");
    let r = f.value(&[
        "--root=repo=1",
        "grep",
        "--path=log",
        "--",
        "--root=unchanged",
    ]);
    assert_eq!(r["data"][0]["line"], 1, "{r}");
    for args in [
        &["--root=repo=1", "--root", ".", "ls"][..],
        &["--catalog", "a", "--catalog=b", "ls"],
        &["--root=", "ls"],
        &["--catalog=", "tools"],
        &["--browser=", "browse"],
        &["--browser", "a", "--browser=b", "mcp"],
        &["--allow-browser", "--browser=b", "mcp"],
        &["--allow-browser", "--allow-browser", "rpc"],
        &["--firecrawl=", "rpc"],
        &["--firecrawl", "a", "--firecrawl=b", "mcp"],
        &["--firecrawl", "relative", "rpc"],
        &["--blood=", "sort"],
        &["--blood", "a", "--blood=b", "mcp"],
    ] {
        assert_eq!(f.value(args)["error"]["code"], "invalid_argument");
    }
}

#[test]
fn bundled_programs_follow_the_binary_and_respect_startup_permissions() {
    use std::{env, fs, process::Command};
    let f = Fixture::new();
    let exe =
        f.0.path()
            .join(format!("bloody-tools{}", env::consts::EXE_SUFFIX));
    fs::copy(support::bin(), &exe).unwrap();
    let project = f.0.path().join("project");
    for path in [
        "project/blood/btoml",
        "project/blood/fcb",
        "blood/bcsv",
        "blood/blood-browser",
        "blood/fcb",
    ] {
        f.file(&format!("{path}{}", env::consts::EXE_SUFFIX), "");
    }
    let run = |args: &[&str]| {
        Command::new(&exe)
            .current_dir(&project)
            .env("PATH", project.join("blood"))
            .args(args)
            .output()
            .unwrap()
    };
    let welcome = String::from_utf8(run(&[]).stdout).unwrap();
    assert!(welcome.lines().count() <= 7);
    for action in ["ls", "setup", "help"] {
        assert!(welcome.contains(&format!(
            "{}' {action}",
            exe.file_name().unwrap().to_str().unwrap()
        )));
    }
    let on_path = Command::new(&exe)
        .env("PATH", exe.parent().unwrap())
        .output()
        .unwrap();
    assert!(
        String::from_utf8(on_path.stdout)
            .unwrap()
            .contains("bloody-tools setup")
    );
    let check = |args: &[&str], tool: &str| {
        let out = run(&[args, &["--json", tool, "missing"]].concat());
        let reply: Value = serde_json::from_slice(&out.stdout).unwrap();
        reply["error"]["code"] == "denied"
    };
    assert!(!check(&[], "csv"));
    assert!(check(&[], "toml"));
    let other = project.join("blood");
    let flags = ["--blood", other.to_str().unwrap()];
    assert!(check(&[], "scrape"));
    assert!(check(&flags, "scrape"));
    assert!(check(&flags, "csv"));
    assert!(!check(&flags, "toml"));
    let writable = ["--root", "..", "--allow-write"];
    assert!(run(&[&writable[..], &["ls"]].concat()).status.success());
    assert!(check(&writable, "csv"));
    assert!(check(&writable, "browse"));
    let denied = f.run(&["--blood", other.to_str().unwrap(), "rpc"], b"");
    assert_eq!(denied.status.code(), Some(4), "{denied:?}");
    let trusted = f.run(
        &[
            "--blood",
            other.to_str().unwrap(),
            "--trust-workspace-programs",
            "rpc",
        ],
        b"",
    );
    assert!(trusted.status.success(), "{trusted:?}");
}

#[path = "support/data_tools.rs"]
mod data_tools;

#[test]
fn browsing_requires_an_explicit_host_program_and_its_own_mcp_tool() {
    let f = Fixture::new();
    assert_eq!(
        f.value(&["browse", "--html", "<p>Page</p>"])["error"]["code"],
        "denied"
    );
    assert_eq!(
        f.value(&["--browser", "relative", "browse", "--html", "hi"])["error"]["code"],
        "invalid_argument"
    );
    assert_eq!(
        f.value(&[
            "--browser",
            support::bin().to_str().unwrap(),
            "browse",
            "--html",
            "hi"
        ])["error"]["code"],
        "invalid_argument"
    );
    let args = json!({"html":"<p>Page</p>"});
    let call = message(
        2,
        "tools/call",
        json!({"name":"bloody_tools_browse","arguments":args}),
    );
    let list = message(1, "tools/list", json!({}));
    let disabled = mcp(
        &f,
        &["--full", "--allow-git", "--allow-system", "--allow-write"],
        &[list.clone(), call],
    );
    assert!(
        !disabled[1]["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["name"] == "bloody_tools_browse")
    );
    assert_eq!(content(&disabled[2])["error"]["code"], "denied");
    let engine = std::env::current_exe().unwrap();
    let flags = ["--browser", engine.to_str().unwrap()];
    let wrapper = message(
        2,
        "tools/call",
        json!({"name":"bloody_tools_run","arguments":{"tool":"browse","args":args}}),
    );
    let help = message(
        3,
        "tools/call",
        json!({"name":"bloody_tools_help","arguments":{"name":"browse"}}),
    );
    let enabled = mcp(&f, &flags, &[list, wrapper, help]);
    let tools = enabled[1]["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 3);
    let browse = tools
        .iter()
        .find(|t| t["name"] == "bloody_tools_browse")
        .unwrap();
    assert_eq!(browse["annotations"]["openWorldHint"], true);
    assert_eq!(browse["annotations"]["readOnlyHint"], false);
    assert_eq!(content(&enabled[2])["error"]["code"], "denied");
    assert_eq!(content(&enabled[3])["via"], "bloody_tools_browse");
    assert_eq!(content(&enabled[3])["inputSchema"], browse["inputSchema"]);
    let copy = f.0.path().join("page.exe");
    std::fs::copy(&engine, &copy).unwrap();
    let denied = f.value(&["--browser", copy.to_str().unwrap(), "rpc", "--allow-write"]);
    assert_eq!(denied["error"]["code"], "denied");
    let denied_read_only = f.run(&["--browser", copy.to_str().unwrap(), "rpc"], b"");
    assert_eq!(
        denied_read_only.status.code(),
        Some(4),
        "{denied_read_only:?}"
    );
    let trusted = f.run(
        &[
            "--browser",
            copy.to_str().unwrap(),
            "--trust-workspace-programs",
            "rpc",
        ],
        b"",
    );
    assert!(trusted.status.success(), "{trusted:?}");
}

#[test]
fn scrape_requires_its_own_trusted_executable() {
    let f = Fixture::new();
    let exe = std::env::current_exe().unwrap();
    let path = exe.to_str().unwrap();
    let url = "https://example.org/";
    assert_eq!(
        f.value(&["--browser", path, "scrape", url])["error"]["code"],
        "denied"
    );
    for command in ["setup", "switch"] {
        let error = f.value(&["--firecrawl", path, command]);
        assert_eq!(error["error"]["code"], "invalid_argument");
    }
    let copy = f.0.path().join("fcb.exe");
    std::fs::copy(&exe, &copy).unwrap();
    let local = copy.to_str().unwrap();
    for mode in ["rpc", "mcp", "call"] {
        assert_eq!(
            f.value(&["--firecrawl", local, mode])["error"]["code"],
            "denied"
        );
    }
    assert!(
        f.run(
            &["--firecrawl", local, "rpc", "--trust-workspace-programs"],
            b""
        )
        .status
        .success()
    );
    assert_eq!(
        f.value(&[
            "--firecrawl",
            local,
            "rpc",
            "--allow-write",
            "--trust-workspace-programs"
        ])["error"]["code"],
        "invalid_argument"
    );
    let list = message(1, "tools/list", json!({}));
    let call = message(
        2,
        "tools/call",
        json!({"name":"bloody_tools_scrape","arguments":{"url":url}}),
    );
    let wrapper = message(
        3,
        "tools/call",
        json!({"name":"bloody_tools_run","arguments":{"tool":"scrape","args":{"url":url}}}),
    );
    for full in [false, true] {
        let mut flags = vec!["--browser", path];
        if full {
            flags.push("--full");
        }
        let disabled = mcp(&f, &flags, &[list.clone(), call.clone()]);
        assert!(
            !disabled[1]["result"]["tools"]
                .as_array()
                .unwrap()
                .iter()
                .any(|t| t["name"] == "bloody_tools_scrape")
        );
        assert_eq!(content(&disabled[2])["error"]["code"], "denied");
        flags.extend(["--firecrawl", path]);
        let enabled = mcp(&f, &flags, &[list.clone(), wrapper.clone()]);
        let tools = enabled[1]["result"]["tools"].as_array().unwrap();
        let scrape = tools
            .iter()
            .find(|t| t["name"] == "bloody_tools_scrape")
            .unwrap();
        assert_eq!(scrape["annotations"]["openWorldHint"], true);
        assert_eq!(scrape["annotations"]["readOnlyHint"], false);
        assert_eq!(scrape["inputSchema"]["required"], json!(["url"]));
        assert_eq!(
            scrape["inputSchema"]["properties"]
                .as_object()
                .unwrap()
                .len(),
            3
        );
        if full {
            assert_eq!(enabled[2]["error"]["code"], -32602);
        } else {
            assert_eq!(content(&enabled[2])["error"]["code"], "denied");
        }
    }
}

#[test]
fn scrape_rejects_invalid_requests_before_launch() {
    let bad = [
        json!({"url":"https://example.org/","html":"hello"}),
        json!({"url":"https://example.org/","headers":{}}),
        json!({"url":"https://example.org/","public_only":false}),
        json!({"url":"https://example.org/","timeout_ms":99}),
        json!({"url":"https://example.org/","timeout_ms":30001}),
        json!({"url":"https://example.org/","bytes":131073}),
    ];
    assert_invalid_pages("scrape", "--firecrawl", &bad);
}

#[test]
fn invalid_page_requests_never_reach_the_executable() {
    let bad = [
        json!({"url":"https://example.org","html":"hello"}),
        json!({"html":""}),
        json!({"html":"\0"}),
        json!({"html":"x".repeat(12289)}),
        json!({"html":"hi","format":"eval"}),
        json!({"html":"hi","selector":"a\nb"}),
        json!({"html":"hi","wait_for":"  "}),
        json!({"html":"hi","timeout_ms":15001}),
        json!({"html":"hi","format":"links","selector":"a"}),
        json!({"html":"hi","format":"screenshot","bytes":10}),
        json!({"html":"hi","command":"untrusted"}),
        json!({"html":"hi","headers":{}}),
    ];
    assert_invalid_pages("browse", "--browser", &bad);
}

fn assert_invalid_pages(tool: &str, flag: &str, extra: &[Value]) {
    let f = Fixture::new();
    let mut bad = vec![
        json!({}),
        json!({"url":"file:///tmp/example"}),
        json!({"url":"http://user:pw@example.org"}),
        json!({"url":"https:///host"}),
        json!({"url":"https://example.org\\@other"}),
        json!({"url":"http://example.org:70000"}),
        json!({"url":"--output=local"}),
        json!({"url":"https://example.org/ a"}),
        json!({"url":"http://[broken]:80"}),
        json!({"url":format!("https://example.org/{}", "a".repeat(4096))}),
    ];
    bad.extend_from_slice(extra);
    let input = bad
        .iter()
        .map(|args| format!("{}\n", json!({"tool":tool,"args":args})))
        .collect::<String>();
    let engine = std::env::current_exe().unwrap();
    let out = f.run(&[flag, engine.to_str().unwrap(), "rpc"], input.as_bytes());
    assert!(out.status.success());
    let rows: Vec<Value> = std::str::from_utf8(&out.stdout)
        .unwrap()
        .lines()
        .map(|r| serde_json::from_str(r).unwrap())
        .collect();
    assert_eq!(rows.len(), bad.len());
    for (row, case) in rows.iter().zip(bad) {
        assert_eq!(row["error"]["code"], "invalid_argument", "{case}: {row}");
    }
}
#[test]
#[ignore = "set BLOODY_TOOLS_TEST_BROWSER to the absolute path of a trusted Blood Browser executable"]
fn real_blood_browser_renders_pages_and_returns_to_native_tools() {
    let f = Fixture::new();
    f.file(
        "examples/events.jsonl",
        include_bytes!("../examples/events.jsonl"),
    );
    let engine = std::env::var("BLOODY_TOOLS_TEST_BROWSER").unwrap();
    let stream = f.run(
        &["rpc", "--browser", &engine],
        include_bytes!("../examples/page.jsonl"),
    );
    assert!(stream.status.success(), "{stream:?}");
    let rows: Vec<Value> = std::str::from_utf8(&stream.stdout)
        .unwrap()
        .lines()
        .map(|r| serde_json::from_str(r).unwrap())
        .collect();
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[0]["data"]["content"], "Rendered 9", "{}", rows[0]);
    assert_eq!(rows[1]["data"]["data"][0]["text"], "Guide", "{}", rows[1]);
    assert_eq!(rows[2]["data"][0]["line"], 2);
    let page =
        "<h1 id='x'>Before</h1><script>document.getElementById('x').textContent='After';</script>";
    let result = f.run(
        &[
            "--browser",
            &engine,
            "browse",
            "--selector",
            "#x",
            "--wait-for",
            "h1",
            "--no-js",
            "--stdin",
        ],
        page.as_bytes(),
    );
    assert_eq!(result.stdout, b"Before\n", "{result:?}");
    for full in [false, true] {
        let mut flags = vec!["--browser", engine.as_str()];
        if full {
            flags.push("--full");
        }
        let call = |id, format| {
            message(
                id,
                "tools/call",
                json!({"name":"bloody_tools_browse","arguments":{"format":format,"html":page,"timeout_ms":15000}}),
            )
        };
        let result = mcp(&f, &flags, &[call(1, "markdown"), call(2, "screenshot")]);
        assert!(
            content(&result[1])["data"]["content"]
                .as_str()
                .unwrap()
                .contains("# After")
        );
        let img = &result[2]["result"]["content"][1];
        assert_eq!(img["mimeType"], "image/png");
        assert!(
            img["data"]
                .as_str()
                .unwrap()
                .starts_with("iVBORw0KGgoAAAANSUhEUg")
        );
        assert_eq!(content(&result[2])["data"]["width"], 960);
    }
}

#[test]
fn compact_mcp_matches_cli_and_exposes_two_entry_points() {
    let f = Fixture::new();
    f.file("sample", "before\nsearch here\nafter\n");
    let msgs = mcp(
        &f,
        &[],
        &[
            message(1, "tools/list", json!({})),
            message(
                2,
                "tools/call",
                json!({"name":"bloody_tools_help","arguments":{"name":"grep"}}),
            ),
            message(
                3,
                "tools/call",
                json!({"name":"bloody_tools_run","arguments":{"tool":"grep","args":{"pattern":"search","path":"sample"}}}),
            ),
            message(
                4,
                "tools/call",
                json!({"name":"bloody_tools_run","arguments":{"tool":"write","args":{"path":"nope","content":"oops","apply":true}}}),
            ),
            message(5, "ping", json!({})),
            message(
                6,
                "tools/call",
                json!({"name":"bloody_tools_write","arguments":{"path":"nope","content":"oops","apply":true}}),
            ),
        ],
    );
    assert_eq!(msgs.len(), 7);
    assert_eq!(msgs[0]["result"]["protocolVersion"], "2025-06-18");
    let tools = msgs[1]["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 2);
    assert!(
        tools
            .iter()
            .all(|t| t["annotations"]["readOnlyHint"] == true)
    );
    let description = |name: &str| {
        tools.iter().find(|t| t["name"] == name).unwrap()["description"]
            .as_str()
            .unwrap()
    };
    let help = description("bloody_tools_help");
    assert!(help.contains("query") && help.contains("name"));
    let run = description("bloody_tools_run");
    for hint in [
        "tail=N",
        "start/end",
        "diff(left,right)",
        "equals_json=\"true\"",
        "count=true",
        "truncated",
        "skipped",
        "data.eof",
    ] {
        assert!(run.contains(hint), "missing {hint} in {run}");
    }
    assert_eq!(
        content(&msgs[2])["inputSchema"]["required"],
        json!(["pattern"])
    );
    assert_eq!(content(&msgs[3]), f.value(&["grep", "search", "sample"]));
    assert_eq!(content(&msgs[4])["error"]["code"], "denied");
    assert_eq!(msgs[5]["result"], json!({}));
    assert_eq!(msgs[6]["result"]["isError"], true);
    assert!(!f.0.path().join("nope").exists());
}

#[test]
fn compact_mcp_rejects_misplaced_arguments_and_suggests_corrections() {
    let f = Fixture::new();
    f.file("sample", "timeout\n");
    let cases = [
        ("find", json!({"pattern":"*.rs"}), "glob"),
        ("ls", json!({"recursive":true}), "depth"),
        (
            "hash",
            json!({"path":"sample","algorithm":"sha256"}),
            "SHA-256",
        ),
        (
            "count",
            json!({"path":"sample","pattern":"timeout"}),
            "grep",
        ),
    ];
    let requests: Vec<_> = cases
        .iter()
        .enumerate()
        .map(|(i, (tool, args, _))| {
            message(
                i as i64 + 1,
                "tools/call",
                json!({"name":"bloody_tools_run","arguments":{"tool":tool,"args":args}}),
            )
        })
        .collect();
    let replies = mcp(&f, &[], &requests);
    assert_eq!(replies.len(), cases.len() + 1);
    for ((tool, _, hint), reply) in cases.iter().zip(&replies[1..]) {
        let error = &content(reply)["error"];
        assert_eq!(error["code"], "invalid_argument", "{tool} {reply}");
        assert!(error["message"].as_str().unwrap().contains(hint), "{error}");
    }
}

#[test]
fn full_mcp_lists_only_the_enabled_capabilities() {
    let f = Fixture::new();
    f.file("text", "hello");
    let msgs = mcp(
        &f,
        &["--full", "--allow-write"],
        &[
            message(1, "tools/list", json!({})),
            message(
                2,
                "tools/call",
                json!({"name":"bloody_tools_read","arguments":{"path":"text","start":0}}),
            ),
            message(
                3,
                "tools/call",
                json!({"name":"bloody_tools_write","arguments":{"path":"new","content":"data","apply":true}}),
            ),
            message(
                4,
                "tools/call",
                json!({"name":"bloody_tools_run","arguments":{"tool":"read"}}),
            ),
        ],
    );
    let tools = msgs[1]["result"]["tools"].as_array().unwrap();
    assert!(!tools.iter().any(|t| t["name"] == "bloody_tools_git"
        || t["name"] == "bloody_tools_health"
        || t["name"] == "bloody_tools_run"));
    assert!(
        tools
            .iter()
            .any(|t| t["name"] == "bloody_tools_write" && t["annotations"]["readOnlyHint"] == false)
    );
    assert_eq!(content(&msgs[2])["error"]["code"], "invalid_argument");
    assert_eq!(content(&msgs[3])["data"]["applied"], true);
    assert_eq!(std::fs::read(f.0.path().join("new")).unwrap(), b"data");
    assert_eq!(msgs[4]["error"]["code"], -32602);
}

#[test]
fn bundled_request_stream_returns_the_documented_results() {
    let f = Fixture::new();
    f.file(
        "examples/events.jsonl",
        include_bytes!("../examples/events.jsonl"),
    );
    let out = f.run(&["rpc"], include_bytes!("../examples/requests.jsonl"));
    assert!(out.status.success() && out.stderr.is_empty());
    let stdout = String::from_utf8(out.stdout).unwrap();
    let replies = stdout
        .lines()
        .map(|s| serde_json::from_str::<Value>(s).unwrap())
        .collect::<Vec<_>>();
    assert_eq!(replies.len(), 3);
    assert_eq!(
        replies[0]["data"]["inputSchema"]["required"],
        json!(["path"])
    );
    assert_eq!(replies[1]["data"][0]["line"], 2);
    assert_eq!(
        replies[2],
        json!({"id":3,"ok":true,"data":["queue timeout"],"truncated":false})
    );
}

#[test]
fn a_session_can_discover_tools_without_launching_a_second_process() {
    let f = Fixture::new();
    let out = f.run(
        &["rpc"],
        br#"{"id":1,"tool":"help"}
{"id":2,"tool":"help","args":{"name":"grep"}}
{"id":3,"tool":"help","args":{"name":"write"}}
{"id":4,"tool":"help","args":{"query":"utf-8 line"}}
{"id":5,"tool":"help","args":{"name":"bogus","query":"anything"}}
"#,
    );
    assert!(out.status.success());
    let rows: Vec<Value> = String::from_utf8(out.stdout)
        .unwrap()
        .lines()
        .map(|row| serde_json::from_str(row).unwrap())
        .collect();
    assert_eq!(rows.len(), 5);
    assert_eq!(rows[0]["data"]["tools"].as_array().unwrap().len(), 11);
    assert_eq!(rows[1]["data"]["tool"], "grep");
    assert_eq!(rows[1]["data"]["via"], "grep");
    assert_eq!(
        rows[1]["data"]["inputSchema"]["required"],
        json!(["pattern"])
    );
    assert_eq!(rows[2]["error"]["code"], "denied");
    assert_eq!(rows[3]["data"]["tools"][0]["name"], "read");
    assert_eq!(rows[4]["error"]["code"], "invalid_argument");
}

#[test]
fn tool_search_ranks_enabled_native_and_connected_tools_together() {
    let f = Fixture::new();
    let catalog = json!({"version":1,"servers":{"demo":{
        "server_name":"example","command":support::bin(),"allow":["organize"],
        "tools":{"organize":{"name":"organize","description":"Arrange bookmarks by topic",
            "inputSchema":{"type":"object","properties":{"folderLabel":{"type":"string"}}}}}
    }}});
    f.file("catalog.json", catalog.to_string());
    let plain = f.run(&["tools", "sha256"], b"");
    assert_eq!(
        String::from_utf8(plain.stdout).unwrap().lines().next(),
        Some("Closest matches")
    );
    let cases = [
        ("show the last lines of a log", "read"),
        ("sha256", "hash"),
        ("calculate a checkusm", "hash"),
        (
            "Calculate the checksum for the installer download bundle",
            "hash",
        ),
        (
            "Calculate the checkusm for the installer download bundle",
            "hash",
        ),
        ("look for TODO comments across the repository", "grep"),
        ("list every FIXME left in the source tree", "grep"),
        ("find TODO in loader.rs", "grep"),
        ("show every TODO in this project", "grep"),
        ("find all TODOs in the codebase", "grep"),
        ("open the latest deploy log for service", "read"),
        (
            "Show lines 5 to the end of notes.txt with line numbers",
            "read",
        ),
        ("List records in orders.jsonl where size is large", "jsonl"),
        ("How many lines are in orders.csv?", "count"),
        ("How many lines in orders.csv start with ID?", "grep"),
        ("Show lines 21 through 26 of orders.csv", "read"),
        ("What is the size of orders.csv in bytes?", "stat"),
        ("How many bytes is stock.csv?", "stat"),
        ("List all .csv files under the data folder", "find"),
        ("Which files are directly inside the data folder?", "ls"),
        ("Show me the files in this folder", "ls"),
        ("List all files in this directory", "ls"),
        ("What are the largest files in this folder?", "du"),
        ("Find files recursively in this directory", "find"),
        ("Show file paths ending in .toml", "find"),
        ("When was this file last changed?", "stat"),
        ("What changed between part1.txt and part2.txt?", "diff"),
        ("which files are taking up space", "du"),
        ("sort my bookmarks please", "demo__organize"),
        ("tidy up my saved bookmarks", "demo__organize"),
        ("label", "demo__organize"),
        ("organize", "demo__organize"),
        ("demo__organize", "demo__organize"),
    ];
    let mut requests = vec![];
    for (i, (query, _)) in cases
        .iter()
        .chain(&[
            ("write", ""),
            ("How many minutes pass between 9 AM and 1 PM?", ""),
            ("tidy up my saved browser bookmarks", "demo__organize"),
            ("Which shift is implied by day or night?", ""),
            ("What comments did the reviewer leave on my essay?", ""),
            ("Plan a mountain trail hike for Saturday morning", ""),
            ("Add a todo for Friday to call the dentist", ""),
            ("book a flight to paris", ""),
        ])
        .enumerate()
    {
        requests.push(message(
            i as i64 + 1,
            "tools/call",
            json!({"name":"bloody_tools_help","arguments":{"query":query}}),
        ));
    }
    assert_eq!(
        f.value(&["--catalog", "catalog.json", "rpc"])["error"]["code"],
        "denied"
    );
    assert_eq!(
        f.value(&["--catalog", "catalog.json", "call"])["error"]["code"],
        "denied"
    );
    assert_eq!(
        f.value(&["--catalog", "catalog.json", "mcp"])["error"]["code"],
        "denied"
    );
    let flags = ["--catalog", "catalog.json", "--trust-workspace-programs"];
    let replies = mcp(&f, &flags, &requests);
    for (i, (query, expected)) in cases.iter().enumerate() {
        let out = f.run(
            &["--json", "--catalog", "catalog.json", "tools", query],
            b"",
        );
        let cli: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(cli["tools"][0]["name"], *expected, "{query}: {cli}");
        let reply = content(&replies[i + 1]);
        assert_eq!(
            reply["note"],
            "These are the closest matches, so check each tool's description before calling it."
        );
        assert_eq!(cli["note"], reply["note"]);
        assert_eq!(reply["tools"][0]["name"], *expected, "{query}: {reply}");
    }
    let denied = content(&replies[cases.len() + 1]);
    assert!(
        denied["tools"]
            .as_array()
            .unwrap()
            .iter()
            .all(|row| row["name"] != "write")
    );
    assert_eq!(content(&replies[cases.len() + 2])["tools"], json!([]));
    assert_eq!(
        content(&replies[cases.len() + 3])["tools"][0]["name"],
        "demo__organize"
    );
    for empty in &replies[cases.len() + 4..] {
        assert_eq!(content(empty)["tools"], json!([]));
        assert!(
            empty["result"]["content"][1]["text"]
                .as_str()
                .unwrap()
                .contains("bloody_tools_help")
        );
    }
}

#[test]
fn familiar_names_discover_bloody_tools_commands_without_enabling_more_tools() {
    let f = Fixture::new();
    for (q, expected) in [
        ("rg", vec!["grep"]),
        ("Bgrep", vec!["grep"]),
        ("tail", vec!["read"]),
        ("cat", vec!["read"]),
        ("fd", vec!["find"]),
        ("jq", vec!["json", "jsonl", "array"]),
        ("bjq", vec!["json", "jsonl", "array"]),
        ("bcsv", vec!["csv"]),
        ("btoml", vec!["toml"]),
        ("bsort", vec!["sort"]),
        ("fcb", vec!["scrape"]),
        ("firecrawl", vec!["scrape"]),
        ("wc", vec!["count"]),
        ("df", vec!["health"]),
        #[cfg(any(target_os = "linux", windows))]
        ("Get-Process", vec!["top"]),
        #[cfg(not(any(target_os = "linux", windows)))]
        ("Get-Process", vec![]),
        ("sha256sum", vec!["hash"]),
    ] {
        let o = f.run(&["--json", "tools", q], b"");
        let result: Value = serde_json::from_slice(&o.stdout).unwrap();
        let found = result["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(found, expected, "{q}");
    }
    let replies = mcp(
        &f,
        &[],
        &[
            message(
                1,
                "tools/call",
                json!({"name":"bloody_tools_help","arguments":{"query":"rg"}}),
            ),
            message(
                2,
                "tools/call",
                json!({"name":"bloody_tools_help","arguments":{"query":"ps"}}),
            ),
            message(
                3,
                "tools/call",
                json!({"name":"bloody_tools_run","arguments":{"tool":"rg"}}),
            ),
        ],
    );
    assert_eq!(content(&replies[1])["tools"][0]["name"], "grep");
    assert_eq!(content(&replies[2])["tools"], json!([]));
    assert!(replies[3].get("error").is_some());
}

#[test]
fn compact_run_help_lists_only_callable_reads_and_their_actual_fields() {
    let f = Fixture::new();
    let flags = ["--allow-write", "--allow-system"];
    let replies = mcp(
        &f,
        &flags,
        &[
            message(1, "tools/list", json!({})),
            message(
                2,
                "tools/call",
                json!({"name":"bloody_tools_help","arguments":{"name":"bloody_tools_run"}}),
            ),
        ],
    );
    let tools = replies[1]["result"]["tools"].as_array().unwrap();
    let run = tools
        .iter()
        .find(|t| t["name"] == "bloody_tools_run")
        .unwrap();
    let names = &run["inputSchema"]["properties"]["tool"]["enum"];
    let guide = content(&replies[2]);
    let note = guide["note"].as_str().unwrap();
    assert!(note.contains("Omit numbers with tail or offset"));
    let commands = guide["commands"].as_array().unwrap();
    let actual: Vec<_> = commands.iter().map(|c| &c["tool"]).collect();
    assert_eq!(json!(actual), *names);
    assert!(!actual.iter().any(|name| **name == "write"));
    let requests: Vec<_> = commands
        .iter()
        .enumerate()
        .map(|(i, c)| {
            message(
                i as i64 + 1,
                "tools/call",
                json!({"name":"bloody_tools_help","arguments":{"name":c["tool"]}}),
            )
        })
        .collect();
    let details = mcp(&f, &flags, &requests);
    assert_eq!(details.len(), commands.len() + 1);
    for (c, reply) in commands.iter().zip(&details[1..]) {
        let detail = content(reply);
        assert_eq!(c["example"], detail["arguments"]["args"]);
        let props = detail["inputSchema"]["properties"].as_object().unwrap();
        let fields = c["fields"].as_array().unwrap();
        assert_eq!(fields.len(), props.len());
        assert!(props.keys().all(|k| fields.contains(&json!(k))));
    }
    assert!(guide.to_string().len() < 2048);
}

#[test]
fn compact_guide_counts_booleans_separately_from_strings() {
    let f = Fixture::new();
    let help = mcp(
        &f,
        &[],
        &[message(
            1,
            "tools/call",
            json!({"name":"bloody_tools_help","arguments":{"name":"bloody_tools_run"}}),
        )],
    );
    let guide = content(&help[1]);
    let jsonl = guide["commands"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["tool"] == "jsonl")
        .unwrap();
    let args = &jsonl["count_example"];
    assert_eq!(args["equals_json"], "true");
    f.file(
        "examples/blood.jsonl",
        include_bytes!("../examples/blood.jsonl"),
    );
    let request = message(
        2,
        "tools/call",
        json!({"name":"bloody_tools_run","arguments":{"tool":"jsonl","args":args}}),
    );
    let count = || content(&mcp(&f, &[], std::slice::from_ref(&request))[1])["data"].clone();
    assert_eq!(count(), 1);
    f.file(
        "examples/blood.jsonl",
        "{\"args\":{\"unique\":\"true\"}}\n{\"args\":{\"unique\":false}}\n",
    );
    assert_eq!(count(), 0);
}

#[test]
fn native_help_provides_runnable_requests_for_the_current_interface() {
    let f = Fixture::new();
    f.file(
        "examples/events.jsonl",
        include_bytes!("../examples/events.jsonl"),
    );
    f.file(
        "examples/requests.jsonl",
        include_bytes!("../examples/requests.jsonl"),
    );
    f.file("examples/mcp.json", include_bytes!("../examples/mcp.json"));
    let flags = ["--allow-write", "--allow-system"];
    let names = [
        "grep",
        "find",
        "ls",
        "du",
        "read",
        "stat",
        "count",
        "hash",
        "json",
        "jsonl",
        "diff",
        "write",
        "edit",
        "health",
        #[cfg(any(target_os = "linux", windows))]
        "top",
    ];
    let asks: Vec<Value> = names
        .iter()
        .enumerate()
        .map(|(i, name)| {
            message(
                i as i64 + 1,
                "tools/call",
                json!({"name":"bloody_tools_help","arguments":{"name":name}}),
            )
        })
        .collect();
    let help = mcp(&f, &flags, &asks);
    #[cfg(not(any(target_os = "linux", windows)))]
    {
        let reply = mcp(
            &f,
            &flags,
            &[message(
                1,
                "tools/call",
                json!({"name":"bloody_tools_help","arguments":{"name":"top"}}),
            )],
        );
        assert_eq!(reply[1]["error"]["code"], -32602);
    }
    let calls: Vec<Value> = help
        .iter()
        .skip(1)
        .enumerate()
        .map(|(i, row)| {
            let d = content(row);
            assert_eq!(d["tool"], names[i]);
            assert!(d["arguments"].is_object(), "{d}");
            let args = &d["arguments"]["args"];
            match names[i] {
                "read" => {
                    assert!(args["tail"].is_u64());
                    assert!(args.get("numbers").is_none());
                }
                "ls" => assert!(args["depth"].as_u64().unwrap() > 1),
                "find" => assert!(args["glob"].is_string()),
                "grep" => assert_eq!(args["count"], true),
                _ => {}
            }
            message(
                i as i64 + 1,
                "tools/call",
                json!({"name":d["via"],"arguments":d["arguments"]}),
            )
        })
        .collect();
    assert_eq!(calls.len(), names.len());
    let results = mcp(&f, &flags, &calls);
    assert_eq!(results.len(), names.len() + 1);
    for (name, row) in names.iter().zip(&results[1..]) {
        let r = content(row);
        assert_eq!(r["ok"], true, "{name} {row}");
        match *name {
            "read" => assert!(r["data"]["text"].as_str().unwrap().contains("recovered")),
            "jsonl" => assert_eq!(r["data"], json!(["queue timeout"])),
            "write" | "edit" => assert_eq!(r["data"]["applied"], false),
            _ => {}
        }
    }
    let out = f.run(&["call"], br#"{"tool":"help","args":{"name":"grep"}}"#);
    let d: Value = serde_json::from_slice(&out.stdout).unwrap();
    let r = f.run(&["call"], d["data"]["request"].to_string().as_bytes());
    let reply: Value = serde_json::from_slice(&r.stdout).unwrap();
    assert_eq!(reply["data"], 1);
    assert!(!f.0.path().join("draft.txt").exists());
}

#[test]
fn a_compact_but_object_heavy_frame_is_limited_before_dispatch() {
    let f = Fixture::new();
    let dense = r#"{"k":0},"#.repeat(10000);
    let input = format!(
        "{{\"tool\":\"write\",\"args\":{{\"path\":\"oops\",\"content\":[{dense}null],\"apply\":true}}}}\n{{\"tool\":\"find\",\"id\":2}}\n"
    );
    let out = f.run(&["rpc", "--allow-write"], input.as_bytes());
    assert!(out.status.success());
    let s = String::from_utf8(out.stdout).unwrap();
    let results = s
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .collect::<Vec<_>>();
    assert_eq!(results[0]["error"]["code"], "limit");
    assert_eq!(results[1]["id"], 2);
    assert_eq!(results[1]["data"], json!([]));
}

#[test]
fn rpc_rejects_bad_frames_and_recovers_with_the_right_id() {
    let f = Fixture::new();
    f.file("x", "abc");
    let mut requests = vec![b'X'; 1024 * 1024 + 4];
    requests.extend_from_slice(
        br#"
[
{"id":"denied","tool":"write","args":{"path":"test","content":"abc","apply":true}}
{"id":3,"tool":"read","args":{"path":"x","root":".."}}
{"id":4,"tool":"read","args":{"path":"x","bytes":"4"}}
{"id":5,"tool":"read","args":{"path":"x"}}
"#,
    );
    let out = f.run(&["rpc"], &requests);
    assert!(out.status.success());
    let replies: Vec<Value> = String::from_utf8(out.stdout)
        .unwrap()
        .lines()
        .map(|s| serde_json::from_str(s).unwrap())
        .collect();
    assert_eq!(replies.len(), 6);
    assert_eq!(replies[0]["error"]["code"], "limit");
    assert_eq!(replies[1]["error"]["code"], "invalid_json");
    assert_eq!(replies[2]["id"], "denied");
    assert_eq!(replies[2]["error"]["code"], "denied");
    assert_eq!(replies[3]["error"]["code"], "invalid_argument");
    assert_eq!(replies[4]["error"]["code"], "invalid_argument");
    assert_eq!(replies[5]["id"], 5);
    assert_eq!(replies[5]["data"]["text"], "abc");
    assert!(!f.0.path().join("test").exists());
}

#[test]
fn malformed_mcp_does_not_execute_or_contaminate_stdio() {
    let f = Fixture::new();
    let body=br#"broken
{"jsonrpc":"2.0","id":1,"method":"tools/list"}
{"jsonrpc":"2.0","method":"tools/call","params":{"name":"bloody_tools_write","arguments":{"path":"x","content":"x","apply":true}}}
{"jsonrpc":"2.0","id":"ok","method":"ping"}
"#;
    let out = f.run(&["mcp", "--allow-write"], body);
    assert!(out.status.success());
    let frames: Vec<Value> = String::from_utf8(out.stdout)
        .unwrap()
        .lines()
        .map(|s| serde_json::from_str(s).unwrap())
        .collect();
    assert_eq!(frames.len(), 3);
    assert_eq!(frames[0]["error"]["code"], -32700);
    assert_eq!(frames[1]["error"]["code"], -32002);
    assert_eq!(frames[2]["id"], "ok");
    assert!(!f.0.path().join("x").exists());
}

#[test]
fn call_reads_pretty_json_and_exits_on_eof() {
    let f = Fixture::new();
    let out = f.run(
        &["call", "--allow-system"],
        b"{\n \"tool\":\"health\", \"id\":42\n}",
    );
    assert!(out.status.success());
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["id"], 42);
    assert_eq!(v["data"]["os"], std::env::consts::OS);
    #[cfg(any(windows, target_os = "linux"))]
    assert!(v["data"]["memory_total_bytes"].as_u64().unwrap() > 0);
    #[cfg(target_os = "linux")]
    {
        let vmstat = std::fs::read_to_string("/proc/vmstat").unwrap();
        for (counter, key) in [
            ("pswpin", "swap_in_pages"),
            ("pswpout", "swap_out_pages"),
            ("oom_kill", "oom_kill"),
        ] {
            if let Some(before) = v["data"][key].as_u64() {
                let now = vmstat
                    .lines()
                    .find_map(|l| l.strip_prefix(&format!("{counter} ")))
                    .unwrap()
                    .parse::<u64>()
                    .unwrap();
                assert!(now >= before);
            } else {
                assert!(
                    !vmstat
                        .lines()
                        .any(|l| l.starts_with(&format!("{counter} "))),
                    "Missing {key}"
                );
            }
        }
    }
}

#[cfg(windows)]
#[test]
fn hidden_windows_sessions_keep_their_pipes() {
    use std::io::Write;
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};
    use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

    let f = Fixture::new();
    f.file("test.txt", "verified");
    for (mode, request) in [
        (
            "rpc",
            r#"{"id":7,"tool":"read","args":{"path":"test.txt"}}"#,
        ),
        ("mcp", r#"{"jsonrpc":"2.0","id":7,"method":"ping"}"#),
    ] {
        let mut app = Command::new(support::bin())
            .arg(mode)
            .current_dir(f.0.path())
            .creation_flags(CREATE_NO_WINDOW)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        writeln!(app.stdin.take().unwrap(), "bad\n{request}").unwrap();
        let out = app.wait_with_output().unwrap();
        assert!(out.status.success() && out.stderr.is_empty(), "{out:?}");
        let lines = String::from_utf8(out.stdout).unwrap();
        let replies: Vec<Value> = lines
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(replies.len(), 2);
        assert!(replies[0]["error"].is_object());
        assert_eq!(replies[1]["id"], 7);
        if mode == "rpc" {
            assert_eq!(replies[1]["data"]["text"], "verified");
        } else {
            assert_eq!(replies[1]["result"], json!({}));
        }
    }
}

#[test]
fn session_launch_roots_cover_programs_caches_cwds_and_scripts() {
    let f = Fixture::new();
    let outside = tempfile::tempdir().unwrap();
    let bin =
        f.0.path()
            .join(format!("peer{}", std::env::consts::EXE_SUFFIX));
    std::fs::copy(support::bin(), &bin).unwrap();
    let script = f.0.path().join("server.js");
    std::fs::write(&script, "console.log(1)").unwrap();
    let cache = f.0.path().join("cache");
    std::fs::create_dir(&cache).unwrap();
    let catalog = |server: serde_json::Value| -> String {
        let path = outside.path().join("catalog.json");
        let value = json!({"version":1,"servers":{"demo":server}});
        std::fs::write(&path, value.to_string()).unwrap();
        path.to_str().unwrap().to_owned()
    };
    let base = || -> serde_json::Value {
        json!({"server_name":"example","command":support::bin(),"allow":["organize"],
            "tools":{"organize":{"name":"organize","inputSchema":{"type":"object"}}}})
    };
    let attempts = std::cell::Cell::new(0usize);
    let denied = |server: serde_json::Value| {
        let attempt = attempts.get() + 1;
        attempts.set(attempt);
        let path = catalog(server);
        let out = f.run(
            &["rpc", "--catalog", &path],
            b"{\"tool\":\"demo__organize\"}\n",
        );
        assert!(out.status.success(), "case {attempt}: {out:?}");
        let text = String::from_utf8_lossy(&out.stderr);
        assert!(
            text.contains("demo") && text.contains("--trust-workspace-programs"),
            "case {attempt}: {text} / {out:?}"
        );
        let reply = String::from_utf8_lossy(&out.stdout);
        assert!(reply.contains("unknown_tool"), "case {attempt}: {reply}");
    };
    let mut server = base();
    server["command"] = json!(bin);
    denied(server);
    let mut server = base();
    server["node_compile_cache"] = json!(cache);
    denied(server);
    let mut server = base();
    server["cwd"] = json!(f.0.path());
    denied(server);
    let mut server = base();
    server["args"] = json!([script]);
    denied(server);
    let mut server = base();
    server["args"] = json!(["server.js"]);
    denied(server);
    let mut server = base();
    server["args"] = json!(["./new.js"]);
    denied(server);
    std::fs::create_dir(f.0.path().join("a")).unwrap();
    let mut server = base();
    server["args"] = json!(["a/new/server.js"]);
    denied(server);
    #[cfg(windows)]
    {
        let mut server = base();
        server["args"] = json!(["C:server.js"]);
        denied(server);
    }
    let url = {
        let text = script.to_string_lossy().replace('\\', "/");
        if text.starts_with('/') {
            format!("file://{text}")
        } else {
            format!("file:///{text}")
        }
    };
    let mut server = base();
    server["args"] = json!([format!("--import={url}")]);
    denied(server);
    let link = f.0.path().join("link");
    #[cfg(unix)]
    let linked = std::os::unix::fs::symlink(outside.path(), &link).is_ok();
    #[cfg(windows)]
    let linked = std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(&link)
        .arg(outside.path())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|status| status.success());
    if linked {
        std::fs::write(outside.path().join("linked.py"), "print(1)").unwrap();
        let mut server = base();
        server["args"] = json!([link.join("linked.py")]);
        denied(server);
        let mut server = base();
        server["args"] = json!(["link/linked.py"]);
        denied(server);
        let mut server = base();
        server["cwd"] = json!(link);
        denied(server);
    }
    let alias = outside.path().join("alias");
    if directory_link(f.0.path(), &alias) {
        if linked {
            let mut server = base();
            server["args"] = json!([alias.join("link").join("linked.py")]);
            denied(server);
            let mut server = base();
            server["args"] = json!(["--local-timezone", "America/New_York"]);
            catalog(server);
            let via = alias.join("link").join("catalog.json");
            let out = f.run(&["rpc", "--catalog", via.to_str().unwrap()], b"");
            assert_eq!(out.status.code(), Some(4), "{out:?}");
            let text = String::from_utf8_lossy(&out.stderr);
            assert!(
                text.contains("catalog") && text.contains("--trust-workspace-programs"),
                "{text}"
            );
        }
        let program = outside
            .path()
            .join(format!("peer{}", std::env::consts::EXE_SUFFIX));
        std::fs::copy(support::bin(), &program).unwrap();
        let mut server = base();
        server["command"] = json!(alias.join("link").join(program.file_name().unwrap()));
        server["cwd"] = json!(outside.path());
        let path = catalog(server);
        let out = f.run(&["rpc", "--allow-write", "--catalog", &path], b"");
        assert_eq!(out.status.code(), Some(4), "{out:?}");
        assert!(
            String::from_utf8_lossy(&out.stderr).contains("Server demo: program"),
            "{out:?}"
        );
    }
    let dev = outside.path().join("dev");
    std::fs::create_dir(&dev).unwrap();
    if linked && directory_link(&f.0.path().join("link"), &dev.join("hop")) {
        let mut server = base();
        server["args"] = json!([dev.join("hop").join("linked.py")]);
        denied(server);
    }
    if directory_link(f.0.path(), &dev.join("j")) {
        let root_name =
            f.0.path()
                .file_name()
                .unwrap()
                .to_string_lossy()
                .to_string();
        let mut server = base();
        server["args"] = json!([dev.join("j").join("..").join(&root_name).join("server.js")]);
        denied(server);
    }
    {
        let parent = f.0.path().parent().unwrap();
        let sibling = tempfile::tempdir_in(parent).unwrap();
        let root_name =
            f.0.path()
                .file_name()
                .unwrap()
                .to_string_lossy()
                .to_string();
        let sep = std::path::MAIN_SEPARATOR;
        let mut server = base();
        server["cwd"] = json!(sibling.path());
        server["args"] = json!([format!("..{sep}{root_name}{sep}server.js")]);
        denied(server);
    }
    #[cfg(windows)]
    {
        match short_path(f.0.path()).filter(|short| short != f.0.path()) {
            Some(short_root) => {
                let mut server = base();
                server["args"] = json!([short_root.join("server.js")]);
                denied(server);
                if linked && directory_link(&short_root.join("link"), &dev.join("x")) {
                    let mut server = base();
                    server["args"] = json!([dev.join("x").join("linked.py")]);
                    denied(server);
                    catalog(base());
                    let via = dev.join("x").join("catalog.json");
                    let out = f.run(&["rpc", "--catalog", via.to_str().unwrap()], b"");
                    assert_eq!(out.status.code(), Some(4), "{out:?}");
                }
            }
            None => println!("skip: 8.3 short path unavailable"),
        }
        match Subst::new(f.0.path()) {
            Some(subst) => {
                let mut server = base();
                server["args"] = json!([subst.0.join("server.js")]);
                denied(server);
            }
            None => println!("skip: subst drive unavailable"),
        }
        let device = format!(r"\\.\{}", f.0.path().join("server.js").display());
        let mut server = base();
        server["args"] = json!([device]);
        denied(server);
        let pipe = r"\\.\pipe\bloody-tools-test";
        let mut server = base();
        server["args"] = json!([pipe]);
        let path = catalog(server);
        let out = f.run(&["rpc", "--catalog", &path], b"");
        assert!(out.status.success(), "{out:?}");
        assert!(
            String::from_utf8_lossy(&out.stderr).contains("cannot be checked"),
            "{out:?}"
        );
        let trailing = format!("{}.\\server.js", f.0.path().display());
        let mut server = base();
        server["args"] = json!([trailing]);
        denied(server);
        let root_text = f.0.path().to_string_lossy();
        if let Some(rest) = root_text.strip_prefix(r"C:\") {
            let unc = format!(r"\\localhost\C$\{rest}\server.js");
            if std::fs::metadata(&unc).is_ok() {
                let mut server = base();
                server["args"] = json!([unc]);
                denied(server);
            } else {
                println!("skip: UNC localhost share unavailable");
            }
        }
    }
    let equals = f.0.path().join("x=1");
    std::fs::create_dir(&equals).unwrap();
    let equals_script = equals.join("s.js");
    std::fs::write(&equals_script, "x").unwrap();
    let mut server = base();
    server["args"] = json!([equals_script]);
    denied(server);
    let mut server = base();
    server["args"] = json!([format!("--file={}", equals_script.display())]);
    denied(server);
    let mut server = base();
    server["args"] = json!([format!("--x=p={}", equals_script.display())]);
    denied(server);
    let mut server = base();
    server["args"] = json!(["server"]);
    denied(server);

    let mut server = base();
    server["args"] = json!(["--local-timezone", "America/New_York"]);
    let path = catalog(server);
    let out = f.run(&["rpc", "--catalog", &path], b"");
    assert!(out.status.success(), "{out:?}");
    assert!(out.stderr.is_empty(), "{out:?}");

    let mut server = base();
    server["command"] = json!(bin);
    let path = catalog(server);
    let out = f.run(&["rpc", "--allow-write", "--catalog", &path], b"");
    assert_eq!(out.status.code(), Some(4), "{out:?}");
    let mut server = base();
    server["command"] = json!(
        outside
            .path()
            .join(format!("missing{}", std::env::consts::EXE_SUFFIX))
    );
    denied(server.clone());
    let path = catalog(server);
    let out = f.run(&["rpc", "--allow-write", "--catalog", &path], b"");
    assert_eq!(out.status.code(), Some(4), "{out:?}");
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("Server demo: program"),
        "{out:?}"
    );
    let out = f.run(
        &["rpc", "--catalog", &path, "--trust-workspace-programs"],
        b"",
    );
    assert!(out.status.success(), "{out:?}");
    let out = f.value(&[
        "rpc",
        "--allow-write",
        "--trust-workspace-programs",
        "--catalog",
        &path,
    ]);
    assert_eq!(out["error"]["code"], "invalid_argument", "{out}");

    for args in [
        &["ls", "--trust-workspace-programs"][..],
        &["switch", "--trust-workspace-programs"][..],
        &["setup", "--trust-workspace-programs"][..],
        &["index", "--trust-workspace-programs"][..],
    ] {
        assert_eq!(f.value(args)["error"]["code"], "invalid_argument");
    }
}

fn directory_link(target: &std::path::Path, link: &std::path::Path) -> bool {
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(target, link).is_ok()
    }
    #[cfg(windows)]
    {
        std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(link)
            .arg(target)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|status| status.success())
    }
}

#[cfg(windows)]
fn short_path(path: &std::path::Path) -> Option<std::path::PathBuf> {
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use windows_sys::Win32::Storage::FileSystem::GetShortPathNameW;
    let full: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    let mut short = vec![0u16; 32768];
    let len = unsafe { GetShortPathNameW(full.as_ptr(), short.as_mut_ptr(), short.len() as u32) };
    if len == 0 || len as usize >= short.len() {
        return None;
    }
    Some(std::path::PathBuf::from(std::ffi::OsString::from_wide(
        &short[..len as usize],
    )))
}

#[cfg(windows)]
struct Subst(std::path::PathBuf);

#[cfg(windows)]
impl Subst {
    fn new(target: &std::path::Path) -> Option<Self> {
        for letter in ['P', 'Q', 'R', 'S', 'T', 'U', 'V', 'W'] {
            let root = format!("{letter}:\\");
            if std::path::Path::new(&root).exists() {
                continue;
            }
            let status = std::process::Command::new("subst")
                .arg(format!("{letter}:"))
                .arg(target)
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status();
            if status.is_ok_and(|status| status.success()) {
                return Some(Self(std::path::PathBuf::from(root)));
            }
        }
        None
    }
}

#[cfg(windows)]
impl Drop for Subst {
    fn drop(&mut self) {
        let letter = self.0.to_string_lossy().chars().next().unwrap();
        let _ = std::process::Command::new("subst")
            .arg(format!("{letter}:"))
            .arg("/D")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
    }
}

#[test]
fn a_workspace_script_created_after_startup_is_rejected_before_the_call() {
    use std::io::{BufRead, BufReader, Write};
    use std::process::{Command, Stdio};
    let f = Fixture::new();
    let outside = tempfile::tempdir().unwrap();
    let catalog = json!({"version":1,"servers":{"demo":{
        "server_name":"example","command":support::bin(),"args":["late"],"allow":["organize"],
        "tools":{"organize":{"name":"organize","inputSchema":{"type":"object"}}}}}});
    let path = outside.path().join("catalog.json");
    std::fs::write(&path, catalog.to_string()).unwrap();
    let mut child = Command::new(support::bin())
        .current_dir(f.0.path())
        .args(["rpc", "--catalog", path.to_str().unwrap()])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    let mut output = BufReader::new(child.stdout.take().unwrap());
    writeln!(
        input,
        "{{\"tool\":\"help\",\"args\":{{\"name\":\"read\"}}}}"
    )
    .unwrap();
    input.flush().unwrap();
    let mut line = String::new();
    output.read_line(&mut line).unwrap();
    assert!(line.contains("\"ok\":true"), "{line}");
    std::fs::write(f.0.path().join("late.js"), "print(1)").unwrap();
    writeln!(input, "{{\"tool\":\"demo__organize\"}}").unwrap();
    input.flush().unwrap();
    line.clear();
    output.read_line(&mut line).unwrap();
    let reply: Value = serde_json::from_str(&line).unwrap();
    assert_eq!(reply["error"]["code"], "denied", "{reply}");
    assert!(reply["error"]["outcome_unknown"].is_null(), "{reply}");
    assert!(
        reply["error"]["message"]
            .as_str()
            .unwrap()
            .contains("--trust-workspace-programs"),
        "{reply}"
    );
    drop(input);
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success(), "{output:?}");
    assert!(output.stderr.is_empty(), "{output:?}");
}
