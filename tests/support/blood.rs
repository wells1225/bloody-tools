use super::{Fixture, frames, profile, trace};
use serde_json::json;
use std::{env, fs, io, path::Path, process::exit, time::Duration};

pub(super) fn peer(name: &str) {
    #[cfg(windows)]
    assert!(super::hidden_console_with(std::process::id()));
    let cwd = env::current_dir().unwrap();
    for name in ["HOME", "TEMP", "USERPROFILE"] {
        assert!(same_file::is_same_file(env::var_os(name).unwrap(), &cwd).unwrap());
    }
    for key in [
        "PATH",
        "NODE_COMPILE_CACHE",
        "BLOODY_TOOLS_PRIVATE_MARKER_TEST",
    ] {
        assert!(env::var_os(key).is_none());
    }
    fs::write("scratch", "example").unwrap();
    let args = env::args().skip(1).collect::<Vec<_>>();
    if name != "bsort" {
        let input = io::read_to_string(io::stdin()).unwrap();
        let args = args.iter().map(String::as_str).collect::<Vec<_>>();
        return data_peer(name, &args, &input);
    }
    assert!(args.starts_with(&["--parallel=1".into(), "-S".into(), "2M".into()]));
    match args.last().unwrap().as_str() {
        "2M" => {
            assert_eq!(io::read_to_string(io::stdin()).unwrap(), "b\na\n");
            print!("a\nb\n");
        }
        "-h" => std::thread::sleep(Duration::from_secs(9)),
        "-V" => println!("{}", "x".repeat(150_000)),
        _ => {
            let contents = io::read_to_string(io::stdin()).unwrap();
            assert_eq!(&args[3..], ["-n", "-b", "-k2,2", "-r", "-u"]);
            let events = fs::read_to_string(contents.trim()).unwrap();
            assert_eq!(events, "start\necho\nstop\n");
            print!("{}", cwd.display());
        }
    }
}

fn data_peer(name: &str, args: &[&str], input: &str) {
    match name {
        "bcsv" => {
            assert_eq!(input, "name\n--help\n");
            assert_eq!(&args[..3], ["--jobs", "1", "--strict"]);
            match &args[3..] {
                ["filter", "--", "name", "==", "--help"] => print!("{input}"),
                ["filter", "--", "name", "==", ""]
                | ["--tsv", "slice", "--start", "0", "--len", "0"] => println!("name"),
                ["slice"] => print!("{input}"),
                _ => panic!(),
            }
        }
        "bloody-tools-yaml" => {
            assert_eq!(input, "server: demo\n");
            match args {
                [] => println!(
                    "{}",
                    json!({"padding":"x".repeat(150_000),"server":{"port":8080,"name":"worker"}})
                ),
                ["--doc", "0"] => println!("{}", json!(["first", "second"])),
                ["--doc", "2"] => exit(2),
                ["--doc", "3"] => exit(3),
                ["--doc", "5"] => exit(5),
                _ => panic!(),
            }
        }
        "bloody-tools-markdown" => {
            assert_eq!(input, "# --help\r\nbody");
            let mut row = json!({"index":0,"level":1,"title":"--help","line":1,"end_line":2});
            match args {
                ["outline"] | ["outline", "--max-level", "1"] => println!("[{row}]"),
                ["section", "--heading", "--help"] | ["section", "--index", "0"] => {
                    row["text"] = input.into();
                    println!("{row}");
                }
                ["section", "--index", "3"] => exit(3),
                ["section", "--heading", "repeated"] => exit(4),
                ["section", "--index", "5"] => exit(5),
                ["section", "--heading", "bad"] => println!("{row}"),
                _ => panic!(),
            }
        }
        "bfzf" => {
            let [
                "--threads",
                "1",
                "--limit",
                limit,
                "--read0",
                "--print0",
                "--color",
                "never",
                query,
                flags @ ..,
            ] = args
            else {
                panic!()
            };
            if *query == "--query=all" {
                assert_eq!(flags, ["--ignore-case"]);
                assert_eq!(
                    input,
                    "pkg/.hidden.rs\0pkg/a.rs\0pkg/b.rs\0pkg/c.rs\0pkg/ignored.rs\0"
                );
                print!("{input}");
                return;
            }
            assert_eq!(input, "pkg/a.rs\0pkg/b.rs\0pkg/c.rs\0pkg/sub/inner.rs\0");
            match *query {
                "--query=--help" => {
                    assert_eq!(flags, ["--case-sensitive", "--exact"]);
                    print!("pkg/a.rs\0");
                }
                "--query=rank" => {
                    assert!(flags.is_empty());
                    match *limit {
                        "2" => print!("pkg/c.rs\0pkg/a.rs\0"),
                        "3" | "4" | "51" => print!("pkg/c.rs\0pkg/a.rs\0pkg/b.rs\0"),
                        _ => panic!(),
                    }
                }
                "--query=empty" => exit(1),
                "--query=failure" => {
                    use std::io::Write;
                    io::stdout().write_all(b"pkg/a.rs\0").unwrap();
                    io::stdout().flush().unwrap();
                    exit(1)
                }
                "--query=injected" => print!("pkg/a.rs\0pkg/b.rs\0pkg/ignored.rs\0"),
                "--query=duplicate" => print!("pkg/a.rs\0pkg/a.rs\0"),
                "--query=unterminated" => print!("pkg/a.rs"),
                "--query=empty-record" => print!("pkg/a.rs\0\0"),
                _ => panic!(),
            }
        }
        _ => panic!(),
    }
}

pub(super) fn data_tools() {
    let f = Fixture::new();
    let dir = f.0.path().to_str().unwrap();
    for name in ["bcsv", "bfzf", "bloody-tools-yaml", "bloody-tools-markdown"] {
        let exe =
            f.0.path()
                .join(format!("{name}{}", env::consts::EXE_SUFFIX));
        fs::copy(env::current_exe().unwrap(), exe).unwrap();
    }
    let call = |args: &[&str]| f.value(&[&["--blood", dir][..], args].concat());
    let cli = |args: &[&str]| f.run(&[&["--blood", dir][..], args].concat(), b"");
    f.file("table", "name\n--help\n");
    for (literal, expected) in [("--help", "name\n--help\n"), ("", "name\n")] {
        let out = cli(&[
            "csv",
            "table",
            "filter",
            "--column=name",
            "--op",
            "==",
            "--value",
            literal,
        ]);
        assert!(out.status.success(), "{out:?}");
        assert_eq!(out.stdout, expected.as_bytes());
    }
    assert_eq!(
        call(&["csv", "table", "slice", "--tsv", "--start=0", "--len=0"])["data"],
        "name\n"
    );
    assert_eq!(call(&["csv", "table", "slice"])["data"], "name\n--help\n");

    f.file("config", "\u{feff}server: demo\n");
    let rpc = f.run(
        &["--blood", dir, "rpc", "--trust-workspace-programs"],
        br#"{"tool":"yaml","args":{"path":"config","pointer":"/server/port","bytes":4}}
{"tool":"yaml","args":{"path":"config","pointer":".server","length":true}}
{"tool":"yaml","args":{"path":"config","doc":0,"keys":true}}
{"tool":"yaml","args":{"path":"config","pointer":"/missing"}}
{"tool":"yaml","args":{"path":"config","bytes":16}}
"#,
    );
    let replies = frames(&rpc.stdout);
    assert_eq!(replies.len(), 5);
    assert_eq!(replies[0]["data"], 8080);
    assert_eq!(replies[1]["data"], 2);
    assert_eq!(replies[2]["data"], json!([0, 1]));
    assert_eq!(replies[3]["error"]["code"], "not_found");
    assert_eq!(replies[4]["error"]["code"], "limit");
    assert_eq!(
        cli(&["yaml", "config", ".server.name", "--raw"]).stdout,
        b"worker\n"
    );
    assert_eq!(
        cli(&["yaml", "config", "--doc=0", "--pretty"]).stdout,
        b"[\n  \"first\",\n  \"second\"\n]\n"
    );

    f.file("guide", "# --help\r\nbody");
    assert_eq!(call(&["markdown", "guide"])["data"][0]["title"], "--help");
    assert_eq!(
        call(&["markdown", "guide", "--max-level=1"])["data"][0]["line"],
        1
    );
    assert_eq!(
        call(&["markdown", "guide", "section", "--index=0"])["data"]["end_line"],
        2
    );
    assert_eq!(
        cli(&["markdown", "guide", "section", "--heading", "--help"]).stdout,
        b"# --help\r\nbody"
    );
    for (args, code) in [
        (&["yaml", "config", "--doc=2"][..], "blood"),
        (&["yaml", "config", "--doc=3"], "not_found"),
        (&["yaml", "config", "--doc=5"], "limit"),
        (&["markdown", "guide", "section", "--index=3"], "not_found"),
        (
            &["markdown", "guide", "section", "--heading=repeated"],
            "ambiguous",
        ),
        (&["markdown", "guide", "section", "--index=5"], "limit"),
        (&["markdown", "guide", "section", "--heading=bad"], "blood"),
        (&["markdown", "guide", "--bytes=2"], "limit"),
    ] {
        assert_eq!(call(args)["error"]["code"], code, "{args:?}");
    }
    f.file("pkg/.gitignore", "ignored.rs\n");
    for path in [
        "a.rs",
        "b.rs",
        "c.rs",
        "ignored.rs",
        "sub/inner.rs",
        ".hidden.rs",
        "other.txt",
        ".git/config.rs",
    ] {
        f.file(&format!("pkg/{path}"), b"not part of the input\0");
    }
    let fuzzy = |query: &str, flags: &[&str]| {
        call(&[&["fuzzy", query, "pkg", "--glob=*.rs"][..], flags].concat())
    };
    let first = fuzzy("rank", &["--limit=1"]);
    assert_eq!(first["data"], json!(["pkg/c.rs"]));
    assert_eq!(first["next"], 1);
    let second = fuzzy("rank", &["--limit=1", "--skip=1"]);
    assert_eq!(second["data"], json!(["pkg/a.rs"]));
    assert_eq!(second["next"], 2);
    let last = fuzzy("rank", &["--limit=1", "--skip=2"]);
    assert_eq!(last["data"], json!(["pkg/b.rs"]));
    assert_eq!(last["truncated"], false);
    assert!(last.get("next").is_none());
    assert_eq!(fuzzy("rank", &["--bytes=11"]), first);
    assert_eq!(fuzzy("rank", &["--bytes=1"])["error"]["code"], "limit");
    assert_eq!(fuzzy("empty", &[])["data"], json!([]));
    assert_eq!(
        fuzzy(
            "all",
            &["--case=insensitive", "--hidden", "--no-ignore", "--depth=1"]
        )["data"][0],
        "pkg/.hidden.rs"
    );
    let exact = cli(&[
        "fuzzy",
        "--query",
        "--help",
        "pkg",
        "--glob=*.rs",
        "--exact",
        "--case=sensitive",
    ]);
    assert_eq!(exact.stdout, b"pkg/a.rs\n");
    let empty = cli(&["fuzzy", "empty", "pkg", "--glob=*.rs"]);
    assert_eq!(empty.status.code(), Some(1));
    assert!(empty.stdout.is_empty());
    for query in [
        "failure",
        "injected",
        "duplicate",
        "unterminated",
        "empty-record",
    ] {
        assert_eq!(
            fuzzy(query, &["--bytes=11"])["error"]["code"],
            "blood",
            "{query}"
        );
    }
}

pub(super) fn test() {
    let f = Fixture::new();
    profile(&f);
    let tools = f.0.path().join("tools with spaces");
    fs::create_dir(&tools).unwrap();
    fs::copy(
        env::current_exe().unwrap(),
        tools.join(format!("bsort{}", env::consts::EXE_SUFFIX)),
    )
    .unwrap();
    f.file("event path", f.0.path().join("events").to_str().unwrap());
    f.file("large", vec![b'a'; 1024 * 1024]);
    let echo = json!({"tool":"demo__echo"});
    let input = [
        echo.clone(),
        json!({"tool":"sort","args":{"path":"event path","field":2,"order":"number","reverse":true,"unique":true}}),
        json!({"tool":"sort","args":{"path":"large","order":"version","bytes":1}}),
        json!({"tool":"sort","args":{"path":"large","order":"size"}}),
        json!({"tool":"csv","args":{"path":"large"}}),
        echo,
    ].iter().map(|r| format!("{r}\n")).collect::<String>();
    let out = f.run(
        &[
            "--blood",
            tools.to_str().unwrap(),
            "--catalog",
            "catalog.json",
            "rpc",
            "--trust-workspace-programs",
        ],
        input.as_bytes(),
    );
    assert!(out.status.success(), "{out:?}");
    let results = frames(&out.stdout);
    assert_eq!(results.len(), 6);
    assert_eq!(results[0]["ok"], true);
    assert_eq!(results[1]["ok"], true, "{}", results[1]);
    assert!(!Path::new(results[1]["data"].as_str().unwrap()).exists());
    assert_eq!(results[2]["error"]["code"], "limit");
    assert_eq!(results[3]["error"]["code"], "timeout");
    assert_eq!(results[4]["error"]["code"], "denied");
    assert_eq!(results[5]["ok"], true);
    assert_eq!(trace(&f), "start\necho\nstop\nstart\necho\nstop\n");

    f.file("lines", "b\na\n");
    let mut catalog: serde_json::Value =
        serde_json::from_slice(&fs::read(f.0.path().join("catalog.json")).unwrap()).unwrap();
    catalog["servers"]["demo"]["idle_ms"] = 10000.into();
    for limit in [1, 2] {
        catalog["max_live"] = limit.into();
        f.file("catalog.json", catalog.to_string());
        f.file("events", "");
        let out = f.run(
            &[
                "--blood",
                tools.to_str().unwrap(),
                "--catalog",
                "catalog.json",
                "rpc",
                "--trust-workspace-programs",
            ],
            br#"{"tool":"demo__echo"}
{"tool":"sort","args":{"path":"lines"}}
{"tool":"demo__echo"}
"#,
        );
        let rows = frames(&out.stdout);
        assert_eq!(rows.len(), 3);
        assert!(rows.iter().all(|r| r["ok"] == true), "{rows:?}");
        assert_eq!(rows[1]["data"], "a\nb\n");
        assert_eq!(
            trace(&f).matches("start").count(),
            if limit == 1 { 2 } else { 1 }
        );
    }
}
