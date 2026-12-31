use super::{Fixture, content, mcp, message};
use serde_json::{Value, json};
use std::{env, fs};

fn call(name: &str, args: Value) -> Value {
    message(2, "tools/call", json!({"name":name,"arguments":args}))
}

#[test]
fn blood_data_tools_require_explicit_trusted_programs() {
    let f = Fixture::new();
    let list = message(1, "tools/list", json!({}));
    let args = json!({"path":"input"});
    let disabled = mcp(
        &f,
        &["--full", "--allow-write", "--allow-system", "--allow-git"],
        &[list.clone(), call("bloody_tools_csv", args.clone())],
    );
    assert_eq!(content(&disabled[2])["error"]["code"], "denied");
    assert!(
        !disabled[1]["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["name"] == "bloody_tools_csv")
    );
    for name in ["csv", "toml", "sort", "array", "yaml", "markdown", "fuzzy"] {
        assert_eq!(f.value(&[name, "input"])["error"]["code"], "denied");
    }
    let folder = f.0.path().to_str().unwrap();
    for dir in [".", folder] {
        assert_eq!(
            f.value(&["--blood", dir, "csv", "input"])["error"]["code"],
            "invalid_argument"
        );
    }
    let exe = f.0.path().join(format!("bcsv{}", env::consts::EXE_SUFFIX));
    fs::copy(env::current_exe().unwrap(), &exe).unwrap();
    let enabled = mcp(
        &f,
        &["--blood", folder, "--trust-workspace-programs"],
        &[
            list,
            call("bloody_tools_run", json!({"tool":"csv","args":args})),
            call("bloody_tools_help", json!({"name":"csv"})),
            call("bloody_tools_toml", args),
        ],
    );
    let tools = enabled[1]["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 3);
    let csv = tools
        .iter()
        .find(|t| t["name"] == "bloody_tools_csv")
        .unwrap();
    assert_eq!(csv["annotations"]["readOnlyHint"], true);
    assert_eq!(csv["annotations"]["openWorldHint"], false);
    assert_eq!(content(&enabled[2])["error"]["code"], "denied");
    assert_eq!(content(&enabled[3])["via"], "bloody_tools_csv");
    assert_eq!(content(&enabled[3])["inputSchema"], csv["inputSchema"]);
    assert_eq!(content(&enabled[4])["error"]["code"], "denied");
    assert_eq!(
        f.value(&["--blood", folder, "--allow-write", "rpc"])["error"]["code"],
        "denied"
    );
}

#[test]
fn blood_schemas_follow_the_configured_subset() {
    let f = Fixture::new();
    for name in [
        "bcsv",
        "bfzf",
        "bloody-tools-yaml",
        "bloody-tools-markdown",
        "bjq",
    ] {
        f.file(
            &format!("{name}{}", env::consts::EXE_SUFFIX),
            "not executable",
        );
    }
    let replies = mcp(
        &f,
        &[
            "--blood",
            f.0.path().to_str().unwrap(),
            "--trust-workspace-programs",
        ],
        &[
            message(1, "tools/list", json!({})),
            call("bloody_tools_help", json!({"name":"yaml"})),
            call("bloody_tools_help", json!({"name":"markdown"})),
            call(
                "bloody_tools_run",
                json!({"tool":"fuzzy","args":{"query":"test"}}),
            ),
            call("bloody_tools_yaml", json!({"path":"missing","doc":1001})),
            call(
                "bloody_tools_markdown",
                json!({"path":"missing","action":"section"}),
            ),
            call(
                "bloody_tools_csv",
                json!({"path":"missing","action":"filter","op":"==","column":"x"}),
            ),
        ],
    );
    let tools = replies[1]["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 7);
    let schema = |name: &str| {
        let tool = tools.iter().find(|t| t["name"] == name).unwrap();
        assert_eq!(tool["annotations"]["readOnlyHint"], true);
        assert_eq!(tool["annotations"]["openWorldHint"], false);
        &tool["inputSchema"]
    };
    let csv = &schema("bloody_tools_csv")["properties"];
    assert_eq!(
        csv["action"]["enum"],
        json!(["count", "rows", "stats", "select", "filter", "slice"])
    );
    assert_eq!(
        csv["op"]["enum"],
        json!(["==", "!=", "contains", ">", "<", ">=", "<="])
    );
    assert_eq!(csv["start"]["minimum"], 0);
    assert_eq!(csv["len"]["minimum"], 0);
    let fuzzy = schema("bloody_tools_fuzzy");
    assert_eq!(fuzzy["required"], json!(["query"]));
    assert_eq!(
        fuzzy["properties"]["case"]["enum"],
        json!(["smart", "sensitive", "insensitive"])
    );
    assert_eq!(fuzzy["properties"]["no_ignore"]["type"], "boolean");
    let yaml = schema("bloody_tools_yaml");
    assert_eq!(yaml["properties"]["doc"]["maximum"], 1000);
    assert_eq!(content(&replies[2])["inputSchema"], *yaml);
    assert_eq!(content(&replies[2])["arguments"]["pointer"], "/server/port");
    let description = |name: &str| {
        tools.iter().find(|t| t["name"] == name).unwrap()["description"]
            .as_str()
            .unwrap()
    };
    assert!(description("bloody_tools_yaml").contains("pointer=\"/"));
    let array = schema("bloody_tools_array");
    for action in array["properties"]["action"]["enum"].as_array().unwrap() {
        assert!(description("bloody_tools_array").contains(action.as_str().unwrap()));
    }
    let md = schema("bloody_tools_markdown");
    assert_eq!(md["properties"]["max_level"]["maximum"], 6);
    assert_eq!(content(&replies[3])["inputSchema"], *md);
    assert_eq!(
        content(&replies[3])["arguments"]["path"],
        "examples/guide.md"
    );
    assert_eq!(content(&replies[4])["error"]["code"], "denied");
    for reply in &replies[5..] {
        assert_eq!(content(reply)["error"]["code"], "invalid_argument");
    }
}

#[test]
fn data_tool_instructions_alone_do_not_identify_a_command() {
    let f = Fixture::new();
    for name in [
        "bcsv",
        "bfzf",
        "bloody-tools-yaml",
        "bloody-tools-markdown",
        "bjq",
        "bsort",
        "btoml",
    ] {
        f.file(&format!("{name}{}", env::consts::EXE_SUFFIX), "");
    }
    let queries = [
        ("How many items are in this list.yaml file?", Some("yaml")),
        (
            "Return each SKU from items.json in input order",
            Some("array"),
        ),
        (
            "Sort the todo entries in tasks.json by category",
            Some("array"),
        ),
        ("Add milk and eggs to the shopping basket", None),
        ("Add a meeting on Friday", None),
        ("Add a todo for Friday to call the dentist", None),
        ("What comments did the reviewer leave on my essay?", None),
    ];
    let requests: Vec<_> = queries
        .iter()
        .map(|(q, _)| call("bloody_tools_help", json!({"query":q})))
        .collect();
    let replies = mcp(
        &f,
        &[
            "--blood",
            f.0.path().to_str().unwrap(),
            "--trust-workspace-programs",
        ],
        &requests,
    );
    assert_eq!(replies.len(), queries.len() + 1);
    for ((q, expected), reply) in queries.iter().zip(&replies[1..]) {
        let result = content(reply);
        if let Some(name) = expected {
            assert_eq!(result["tools"][0]["name"], *name, "{q}");
        } else {
            assert_eq!(result["tools"], json!([]), "{q}");
        }
    }
}

#[test]
fn blood_discovery_distinguishes_local_files_from_web_pages() {
    let f = Fixture::new();
    for (query, expected) in [
        ("bfzf", "fuzzy"),
        ("fzf", "fuzzy"),
        ("yml", "yaml"),
        ("yq", "yaml"),
        ("md", "markdown"),
        ("outline local markdown headings", "markdown"),
        ("grab the markdown from this site", "browse"),
    ] {
        let out = f.run(&["--json", "tools", query], b"");
        let result: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(result["tools"][0]["name"], expected, "{query}: {result}");
    }
}

#[test]
fn data_validation_stops_invalid_requests_before_launch() {
    let f = Fixture::new();
    let dir = f.0.path().to_str().unwrap();
    for name in [
        "bcsv",
        "btoml",
        "bsort",
        "bjq",
        "bloody-tools-yaml",
        "bloody-tools-markdown",
        "bfzf",
    ] {
        f.file(
            &format!("{name}{}", env::consts::EXE_SUFFIX),
            "not executable",
        );
    }
    f.file("input", "[]");
    f.file("too big", vec![b'x'; 1024 * 1024 + 1]);
    f.file("large document", vec![b' '; 256 * 1024 + 1]);
    f.file("binary", b"x\0y");
    f.file("encoding", [0xff]);
    f.file("multiple", "[1]\n[2]");
    f.file("not array", "{}");
    let large_value = "é".repeat(257);
    let cases = [
        (vec!["csv", "input", "index"], "invalid_argument"),
        (vec!["csv", "input", "stats"], "invalid_argument"),
        (
            vec!["csv", "input", "slice", "--column=id"],
            "invalid_argument",
        ),
        (
            vec!["csv", "input", "slice", "--len=-1"],
            "invalid_argument",
        ),
        (
            vec!["csv", "input", "rows", "--start=0"],
            "invalid_argument",
        ),
        (
            vec!["csv", "input", "select", "--column=x", "--value="],
            "invalid_argument",
        ),
        (
            vec![
                "csv",
                "input",
                "filter",
                "--column=x",
                "--op=bad",
                "--value=1",
            ],
            "invalid_argument",
        ),
        (
            vec!["csv", "input", "filter", "--column=x", "--op", "=="],
            "invalid_argument",
        ),
        (
            vec![
                "csv",
                "input",
                "filter",
                "--column=x",
                "--op",
                "==",
                "--value",
                "a\nb",
            ],
            "invalid_argument",
        ),
        (
            vec![
                "csv",
                "input",
                "filter",
                "--column=x",
                "--op",
                "==",
                "--value",
                &large_value,
            ],
            "invalid_argument",
        ),
        (
            vec!["csv", "input", "select", "--column=--output"],
            "invalid_argument",
        ),
        (
            vec!["csv", "input", "count", "--column=id"],
            "invalid_argument",
        ),
        (vec!["sort", "input", "--field=0"], "invalid_argument"),
        (vec!["fuzzy", ""], "invalid_argument"),
        (vec!["fuzzy", "a\nb"], "invalid_argument"),
        (vec!["fuzzy", "x", "--case=mixed"], "invalid_argument"),
        (vec!["fuzzy", "x", "--glob=["], "invalid_argument"),
        (vec!["fuzzy", "x", "--depth=0"], "invalid_argument"),
        (vec!["fuzzy", "x", "--threads=8"], "invalid_argument"),
        (vec!["fuzzy", "x", "../input"], "denied"),
        (vec!["fuzzy", "x", ".git"], "denied"),
        (vec!["sort", "input", "--output=secret"], "invalid_argument"),
        (vec!["toml", "input", "--get=--set"], "invalid_argument"),
        (vec!["toml", "input", "--get=foo\nbar"], "invalid_argument"),
        (vec!["array", "input", "group"], "invalid_argument"),
        (vec!["array", "input", "--filter=."], "invalid_argument"),
        (vec!["array", "input", "--field=-f"], "invalid_argument"),
        (vec!["array", "multiple"], "invalid_json"),
        (vec!["array", "not array"], "invalid_argument"),
        (vec!["csv", "../input"], "denied"),
        (vec!["csv", ".git/config"], "denied"),
        (vec!["sort", "too big"], "limit"),
        (vec!["toml", "large document"], "limit"),
        (vec!["yaml", "large document"], "limit"),
        (vec!["yaml", "input", "--doc=1001"], "invalid_argument"),
        (vec!["yaml", "input", "--doc=-1"], "invalid_argument"),
        (vec!["yaml", "input", ".bad..field"], "invalid_argument"),
        (vec!["yaml", "input", "/bad~2"], "invalid_argument"),
        (
            vec!["yaml", "input", "--keys", "--length"],
            "invalid_argument",
        ),
        (
            vec!["yaml", "input", "--raw", "--pretty"],
            "invalid_argument",
        ),
        (vec!["yaml", "binary"], "binary"),
        (vec!["markdown", "too big"], "limit"),
        (vec!["markdown", "encoding"], "encoding"),
        (vec!["markdown", "input", "--index=0"], "invalid_argument"),
        (
            vec!["markdown", "input", "--max-level=0"],
            "invalid_argument",
        ),
        (
            vec!["markdown", "input", "--max-level=7"],
            "invalid_argument",
        ),
        (vec!["markdown", "input", "section"], "invalid_argument"),
        (
            vec!["markdown", "input", "section", "--index=1", "--heading=x"],
            "invalid_argument",
        ),
        (
            vec!["markdown", "input", "section", "--index=0", "--max-level=2"],
            "invalid_argument",
        ),
        (
            vec!["markdown", "input", "section", "--heading=bad\ntitle"],
            "invalid_argument",
        ),
        (vec!["array", "large document"], "limit"),
        (vec!["toml", "binary"], "binary"),
        (vec!["csv", "encoding"], "encoding"),
    ];
    for (cmd, code) in cases {
        let mut flags = vec!["--blood", dir];
        flags.extend(cmd);
        let r = f.value(&flags);
        assert_eq!(r["error"]["code"], code, "{flags:?} {r}");
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink("input", f.0.path().join("link")).unwrap();
        assert_eq!(
            f.value(&["--blood", dir, "csv", "link"])["error"]["code"],
            "denied"
        );
    }
}

#[test]
#[ignore = "set BLOODY_TOOLS_TEST_BLOOD to the absolute directory of all seven trusted data tools"]
fn real_blood_data_tools() {
    let f = Fixture::new();
    let dir = env::var("BLOODY_TOOLS_TEST_BLOOD").unwrap();
    let run = |args: &[&str]| {
        let mut cmd = vec!["--blood", dir.as_str()];
        cmd.extend_from_slice(args);
        let r = f.value(&cmd);
        assert_eq!(r["ok"], true, "{cmd:?} {r}");
        r["data"].clone()
    };
    f.file(
        "data.csv",
        "\u{feff}id,ms,text\r\n1,4,\"a,b\"\r\n2,6,\"two\nlines\"\r\n",
    );
    f.file("data.tsv", "name\tms\na\t2\nb\t4\n");
    f.file("mixed.tsv", "name\tms\na\t-3\nb\t4\nc\tx\n");
    f.file("filter.csv", "name,ms\n--help,2\n,4\n");
    f.file("service.toml", "\u{feff}[[server]]\nport = 8080\n");
    f.file(
        "service.yaml",
        "\u{feff}server:\n  port: 8080\n  name: worker\n",
    );
    f.file("multi.yaml", "port: 80\n---\nport: 8080\n");
    f.file("parts.yaml", "items: [bolt, nut, washer]\n");
    f.file("alias.yaml", "base: &base {id: '001'}\nworker: *base\n");
    f.file("infinite.yaml", "limit: .inf\nport: 8080\n");
    f.file("empty.yaml", "# no documents\n");
    f.file("guide.md", "# Guide\nIntro\n## Setup\nText\n");
    f.file("setext.md", "Start the\r\nworker\r\n===\r\nBody\n");
    f.file(
        "repeat.md",
        "\u{feff}# First\r\n## Setup\r\nA\r\n# Second\r\n## SETUP\r\nB",
    );
    f.file("src/worker.rs", "");
    f.file("src/main.rs", "");
    f.file("src/worker.txt", "");
    f.file("lines", "b 12\na 1\nc 3\na 1\n");
    f.file("aligned", "a   zeta\nb alpha\nc  alpha\n");
    f.file("marked", "\u{feff}alpha\nzeta\n");
    f.file("integers", "\u{feff}[9007199254740993,9007199254740992]");
    f.file("versions", "v1.10\nv1.2\n");
    f.file("jobs", r#"[{"n":3},{"n":1},{"n":3}]"#);
    f.file("literal", r#"[{"x | .": "yes"}]"#);
    assert_eq!(run(&["csv", "data.csv"]), json!({"rows":2,"columns":3}));
    assert_eq!(run(&["csv", "data.csv", "rows"])[1]["text"], "two\nlines");
    for (value, row) in [("--help", "--help,2"), ("", ",4")] {
        assert_eq!(
            run(&[
                "csv",
                "filter.csv",
                "filter",
                "--column=name",
                "--op",
                "==",
                "--value",
                value
            ]),
            format!("name,ms\n{row}\n")
        );
    }
    assert_eq!(
        run(&["csv", "filter.csv", "slice", "--start=1", "--len=1"]),
        "name,ms\n,4\n"
    );
    assert_eq!(run(&["csv", "filter.csv", "slice", "--len=0"]), "name,ms\n");
    assert_eq!(
        run(&[
            "csv",
            "data.csv",
            "filter",
            "--column=text",
            "--op=contains",
            "--value=,"
        ]),
        "id,ms,text\n1,4,\"a,b\"\n"
    );
    assert_eq!(
        run(&[
            "csv",
            "mixed.tsv",
            "filter",
            "--column=2",
            "--op=>",
            "--value=-2",
            "--tsv"
        ]),
        "name\tms\nb\t4\n"
    );
    assert_eq!(
        run(&["csv", "data.csv", "select", "--column=ms,id"]),
        "ms,id\n4,1\n6,2\n"
    );
    assert_eq!(
        run(&["csv", "data.tsv", "stats", "--column=ms", "--tsv"]),
        json!({"count":2,"sum":6.0,"min":2.0,"max":4.0,"mean":3.0,"stddev":1.0})
    );
    assert_eq!(run(&["toml", "service.toml", "server[0].port"]), 8080);
    assert_eq!(
        run(&["yaml", "service.yaml", "/server/port", "--bytes=4"]),
        8080
    );
    assert_eq!(run(&["yaml", "service.yaml", ".server", "--length"]), 2);
    assert_eq!(run(&["yaml", "multi.yaml", ".port", "--doc=1"]), 8080);
    assert_eq!(run(&["yaml", "alias.yaml", "/worker/id"]), "001");
    let multi = f.value(&["--blood", &dir, "yaml", "multi.yaml"]);
    assert_eq!(multi["error"]["code"], "invalid_argument");
    assert!(
        multi["error"]["message"]
            .as_str()
            .unwrap()
            .contains("--doc")
    );
    let infinite = f.value(&["--blood", &dir, "yaml", "infinite.yaml", ".port"]);
    assert_eq!(infinite["error"]["code"], "blood");
    assert!(
        infinite["error"]["message"]
            .as_str()
            .unwrap()
            .contains("non-finite")
    );
    assert_eq!(
        f.value(&["--blood", &dir, "yaml", "empty.yaml"])["error"]["code"],
        "not_found"
    );
    assert_eq!(
        f.value(&["--blood", &dir, "yaml", "multi.yaml", "--doc=2"])["error"]["code"],
        "not_found"
    );
    assert_eq!(
        run(&["fuzzy", "wrkr", "src", "--glob=*.rs"]),
        json!(["src/worker.rs"])
    );
    assert_eq!(run(&["fuzzy", "absent", "src"]), json!([]));
    assert_eq!(
        run(&["markdown", "guide.md", "--max-level=1"]),
        json!([{"index":0,"level":1,"title":"Guide","line":1,"end_line":4}])
    );
    assert_eq!(
        run(&["markdown", "guide.md", "section", "--heading=Guide"])["text"],
        "# Guide\nIntro\n## Setup\nText\n"
    );
    assert_eq!(
        run(&["markdown", "guide.md", "section", "--index=1"])["text"],
        "## Setup\nText\n"
    );
    assert_eq!(
        f.value(&[
            "--blood",
            &dir,
            "markdown",
            "repeat.md",
            "section",
            "--heading=setup"
        ])["error"]["code"],
        "ambiguous"
    );
    let section = f.run(
        &[
            "--blood",
            &dir,
            "markdown",
            "repeat.md",
            "section",
            "--index=1",
        ],
        b"",
    );
    assert!(section.status.success(), "{section:?}");
    assert_eq!(section.stdout, b"## Setup\r\nA\r\n");
    let outline = run(&["markdown", "setext.md"]);
    let title = outline[0]["title"].as_str().unwrap();
    assert_eq!(title, "Start the worker");
    assert_eq!(
        run(&["markdown", "setext.md", "section", "--heading", title])["text"],
        "Start the\r\nworker\r\n===\r\nBody\n"
    );
    assert_eq!(
        run(&["toml", "service.toml", "server[0].port", "--tagged"]),
        json!({"type":"integer","value":"8080"})
    );
    assert_eq!(
        run(&[
            "sort",
            "lines",
            "--field=2",
            "--order=number",
            "--reverse",
            "--unique"
        ]),
        "b 12\nc 3\na 1\n"
    );
    assert_eq!(
        run(&["sort", "aligned", "--field=2", "--unique"]),
        "b alpha\na   zeta\n"
    );
    assert_eq!(run(&["sort", "marked"]), "alpha\nzeta\n");
    assert_eq!(
        run(&["array", "integers", "unique"]),
        json!([9007199254740992_u64, 9007199254740993_u64])
    );
    assert_eq!(
        run(&["sort", "versions", "--order=version"]),
        "v1.2\nv1.10\n"
    );
    assert_eq!(
        run(&["array", "jobs", "unique", "--field=n"]),
        json!([{"n":1},{"n":3}])
    );
    assert_eq!(
        run(&["array", "literal", "pluck", "--field=x | ."]),
        json!(["yes"])
    );
    let cli = f.run(&["--blood", &dir, "array", "-"], b"[2,1,3]\n");
    assert!(cli.status.success());
    assert_eq!(
        serde_json::from_slice::<Value>(&cli.stdout).unwrap(),
        json!([1, 2, 3])
    );
    let calls = [
        call(
            "bloody_tools_csv",
            json!({"path":"data.csv","action":"stats","column":"ms"}),
        ),
        call(
            "bloody_tools_array",
            json!({"path":"jobs","action":"group","field":"n"}),
        ),
        call(
            "bloody_tools_toml",
            json!({"path":"service.toml","get":"missing"}),
        ),
        call("bloody_tools_sort", json!({"path":"lines","bytes":2})),
        call("bloody_tools_toml", json!({"path":"service.toml"})),
        call(
            "bloody_tools_yaml",
            json!({"path":"service.yaml","pointer":".server.name"}),
        ),
        call("bloody_tools_markdown", json!({"path":"guide.md"})),
        call(
            "bloody_tools_fuzzy",
            json!({"query":"main","path":"src","exact":true}),
        ),
        call(
            "bloody_tools_csv",
            json!({"path":"filter.csv","action":"slice","start":0,"len":1}),
        ),
        call(
            "bloody_tools_yaml",
            json!({"path":"parts.yaml","pointer":"/items","length":true}),
        ),
        call(
            "bloody_tools_array",
            json!({"path":"jobs","action":"pluck","field":"n"}),
        ),
    ];
    for full in [false, true] {
        let mut flags = vec!["--blood", dir.as_str()];
        if full {
            flags.push("--full");
        }
        let replies = mcp(&f, &flags, &calls);
        assert_eq!(content(&replies[1])["data"]["mean"], 5.0);
        assert_eq!(
            content(&replies[2])["data"],
            json!([[{"n":1}],[{"n":3},{"n":3}]])
        );
        assert_eq!(content(&replies[3])["error"]["code"], "blood");
        assert_eq!(content(&replies[4])["error"]["code"], "limit");
        assert_eq!(content(&replies[5])["data"]["server"][0]["port"], 8080);
        assert_eq!(content(&replies[6])["data"], "worker");
        assert_eq!(content(&replies[7])["data"][1]["title"], "Setup");
        assert_eq!(content(&replies[8])["data"], json!(["src/main.rs"]));
        assert_eq!(content(&replies[9])["data"], "name,ms\n--help,2\n");
        assert_eq!(content(&replies[10])["data"], 3);
        assert_eq!(content(&replies[11])["data"], json!([3, 1, 3]));
    }
}
