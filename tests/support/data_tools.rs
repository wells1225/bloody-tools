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
        &[list.clone(), call("brisk_csv", args.clone())],
    );
    assert_eq!(content(&disabled[2])["error"]["code"], "denied");
    assert!(
        !disabled[1]["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["name"] == "brisk_csv")
    );
    for name in ["csv", "toml", "sort", "array"] {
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
        &["--blood", folder],
        &[
            list,
            call("brisk_run", json!({"tool":"csv","args":args})),
            call("brisk_help", json!({"name":"csv"})),
            call("brisk_toml", args),
        ],
    );
    let tools = enabled[1]["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 3);
    let csv = tools.iter().find(|t| t["name"] == "brisk_csv").unwrap();
    assert_eq!(csv["annotations"]["readOnlyHint"], true);
    assert_eq!(csv["annotations"]["openWorldHint"], false);
    assert_eq!(content(&enabled[2])["error"]["code"], "denied");
    assert_eq!(content(&enabled[3])["via"], "brisk_csv");
    assert_eq!(content(&enabled[3])["inputSchema"], csv["inputSchema"]);
    assert_eq!(content(&enabled[4])["error"]["code"], "denied");
    assert_eq!(
        f.value(&["--blood", folder, "--allow-write", "rpc"])["error"]["code"],
        "denied"
    );
}

#[test]
fn data_validation_stops_invalid_requests_before_launch() {
    let f = Fixture::new();
    let dir = f.0.path().to_str().unwrap();
    for name in ["bcsv", "btoml", "bsort", "bjq"] {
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
    let cases = [
        (vec!["csv", "input", "index"], "invalid_argument"),
        (vec!["csv", "input", "stats"], "invalid_argument"),
        (
            vec!["csv", "input", "select", "--column=--output"],
            "invalid_argument",
        ),
        (
            vec!["csv", "input", "count", "--column=id"],
            "invalid_argument",
        ),
        (vec!["sort", "input", "--field=0"], "invalid_argument"),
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
#[ignore = "set BRISK_TEST_BLOOD to the absolute directory of trusted bcsv, btoml, bsort and bjq"]
fn real_blood_data_tools() {
    let f = Fixture::new();
    let dir = env::var("BRISK_TEST_BLOOD").unwrap();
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
    f.file("service.toml", "\u{feff}[[server]]\nport = 8080\n");
    f.file("lines", "b 12\na 1\nc 3\na 1\n");
    f.file("aligned", "a   zeta\nb alpha\nc  alpha\n");
    f.file("marked", "\u{feff}alpha\nzeta\n");
    f.file("integers", "\u{feff}[9007199254740993,9007199254740992]");
    f.file("versions", "v1.10\nv1.2\n");
    f.file("jobs", r#"[{"n":3},{"n":1},{"n":3}]"#);
    f.file("literal", r#"[{"x | .": "yes"}]"#);
    assert_eq!(run(&["csv", "data.csv"]), json!({"rows":2,"columns":3}));
    assert_eq!(run(&["csv", "data.csv", "rows"])[1]["text"], "two\nlines");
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
            "brisk_csv",
            json!({"path":"data.csv","action":"stats","column":"ms"}),
        ),
        call(
            "brisk_array",
            json!({"path":"jobs","action":"group","field":"n"}),
        ),
        call("brisk_toml", json!({"path":"service.toml","get":"missing"})),
        call("brisk_sort", json!({"path":"lines","bytes":2})),
        call("brisk_toml", json!({"path":"service.toml"})),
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
    }
}
