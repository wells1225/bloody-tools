mod support;
use bloody_tools::plan::{
    Effect, Plan, PlanConfig, TraceHooks,
    blood_witness::{emit_blood_module, verify_with_blood},
    execute_plan, parse_and_verify,
};
use serde_json::{Value, json};
use std::{env, fs, path::PathBuf};
use support::Fixture;

const FLAG: &str = "--allow-plans";
const ALIAS: &str = "--experimental-plans";
fn plan(steps: Value, output: Value) -> Value {
    json!({"version":1,"needs":["read"],"steps":steps,"output":output})
}
fn call(id: &str, tool: &str, args: Value) -> Value {
    json!({"id":id,"op":"call","tool":tool,"args":args})
}
fn request(p: &Value) -> Value {
    json!({"tool":"plan","args":{"plan":p}})
}
fn frames(f: &Fixture, flags: &[&str], input: &[Value]) -> Vec<Value> {
    let lines: String = input.iter().map(|v| format!("{v}\n")).collect();
    let out = f.run(flags, lines.as_bytes());
    assert!(out.stderr.is_empty(), "{out:?}");
    let replies: Vec<Value> = String::from_utf8(out.stdout)
        .unwrap()
        .lines()
        .map(|s| {
            serde_json::from_str(s).unwrap_or_else(|_| panic!("Expected one JSON reply, got {s}"))
        })
        .collect();
    assert!(!replies.is_empty(), "{flags:?}: {:?}", out.status);
    replies
}
fn run(f: &Fixture, p: &Value) -> Value {
    frames(f, &[FLAG, "plan", "--stdin"], std::slice::from_ref(p)).remove(0)
}
fn mcp(f: &Fixture, flags: &[&str], p: &Value) -> Vec<Value> {
    frames(
        f,
        flags,
        &[
            json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18"}}),
            json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
            json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}),
            json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"bloody_tools_plan","arguments":{"plan":p}}}),
        ],
    )
}

#[test]
fn cli_accepts_either_input_order_and_reports_capability_exit_code() {
    let f = Fixture::new();
    let p = plan(json!([]), json!(42));
    f.file("p.json", p.to_string());
    for words in [
        vec!["--check", "p.json"],
        vec!["p.json", "--check"],
        vec!["--check", "--stdin"],
        vec!["--stdin", "--check"],
        vec!["--check"],
        vec!["p.json"],
        vec!["--stdin"],
        vec![],
    ] {
        let mut args = vec![FLAG, "plan"];
        args.extend(&words);
        let out = f.run(
            &args,
            if words.contains(&"p.json") {
                b""
            } else {
                b"{\"version\":1,\"needs\":[\"read\"],\"steps\":[],\"output\":42}"
            },
        );
        assert!(out.status.success(), "{out:?}");
        let wire: Value = serde_json::from_slice(&out.stdout).unwrap();
        if words.contains(&"--check") {
            assert_eq!(wire["data"]["worst_case_calls"], 0);
        } else {
            assert_eq!(wire["data"]["output"], 42);
        }
    }
    for words in [
        ["--check", "--check"],
        ["p.json", "--stdin"],
        ["p.json", "p.json"],
    ] {
        assert_eq!(
            f.value(&[FLAG, "plan", words[0], words[1]])["error"]["code"],
            "invalid_argument"
        );
    }
    let help = frames(&f, &["--json", ALIAS, "help", "plan"], &[]).remove(0);
    assert!(help["usage"].as_str().unwrap().contains(FLAG));
    assert!(!help.to_string().contains(ALIAS));
    assert_eq!(f.value(&[ALIAS, "plan", "p.json"])["data"]["output"], 42);
    let p = plan(
        json!([call("save", "write", json!({"path":"out","content":"x"}))]),
        Value::Null,
    );
    for mode in ["call", "plan"] {
        let input = if mode == "call" {
            request(&p)
        } else {
            p.clone()
        };
        let out = f.run(&[FLAG, mode], input.to_string().as_bytes());
        assert_eq!(out.status.code(), Some(4));
        let wire: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert!(
            wire["error"]["message"]
                .as_str()
                .unwrap()
                .contains("Step \"save\" calls \"write\"")
        );
        assert!(
            wire["error"]["message"]
                .as_str()
                .unwrap()
                .contains("capability \"write\" in plan.needs")
        );
    }
}

#[test]
fn mcp_plan_hints_reflect_available_tools() {
    let f = Fixture::new();
    let outside = Fixture::new();
    outside.file(
        "catalog.json",
        json!({"version":1,"servers":{"demo":{
            "command":env::current_exe().unwrap(),"server_name":"demo","allow":["echo"],
            "tools":{"echo":{"name":"echo","inputSchema":{"type":"object"}}}
        }}})
        .to_string(),
    );
    let catalog = outside.0.path().join("catalog.json");
    for (mut flags, read_only, open) in [
        (vec![], true, false),
        (vec!["--allow-write"], false, false),
        (vec!["--allow-git"], true, true),
        (vec!["--catalog", catalog.to_str().unwrap()], false, true),
    ] {
        flags.extend([FLAG, "mcp"]);
        let r = mcp(&f, &flags, &plan(json!([]), Value::Null));
        let tools = r[1]["result"]["tools"].as_array().unwrap();
        let t = tools
            .iter()
            .find(|t| t["name"] == "bloody_tools_plan")
            .unwrap();
        assert_eq!(
            t["annotations"],
            json!({"readOnlyHint":read_only,"destructiveHint":!read_only,"openWorldHint":open})
        );
    }
}

fn scoped(tool: &str, args: Value, grant: &str) -> Value {
    let mut p = plan(
        json!([call("inspect", tool, args)]),
        json!({"$ref":"inspect.data"}),
    );
    p["scope"] = json!({"paths":[grant]});
    if tool == "git" {
        p["needs"] = json!(["git"]);
    }
    p
}

#[test]
fn listing_grants_separate_files_children_and_subtrees() {
    let f = Fixture::new();
    f.file("dir/child", "one");
    f.file("file", "two");
    let ls = |path: &str, depth: Value, grant: &str| {
        scoped("ls", json!({"path":path,"depth":depth}), grant)
    };
    for grant in ["dir", "*"] {
        let r = run(&f, &ls("dir", json!(1), grant));
        assert_eq!(r["error"]["code"], "denied", "{r}");
        assert!(r["error"]["message"].as_str().unwrap().contains("dir/*"));
        assert!(!r.to_string().contains("child"));
    }
    for grant in ["file", "*"] {
        assert_eq!(
            run(&f, &ls("file", json!(1), grant))["data"]["output"],
            json!(["file"])
        );
    }
    for grant in ["file/*", "file/**"] {
        assert_eq!(
            run(&f, &ls("file", json!(1), grant))["error"]["code"],
            "denied"
        );
    }
    assert_eq!(
        run(&f, &ls("dir", json!(1), "dir/*"))["data"]["output"],
        json!(["dir/child"])
    );
    assert_eq!(
        run(&f, &ls("dir", json!(2), "dir/*"))["error"]["code"],
        "denied"
    );
    assert_eq!(
        run(&f, &ls("dir", json!({"$add":[0,1]}), "dir/*"))["error"]["code"],
        "denied"
    );
    assert_eq!(
        run(&f, &ls(".", json!(1), "*"))["data"]["output"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert_eq!(
        run(&f, &ls(".", json!(1), "*/*"))["error"]["code"],
        "denied"
    );
}

fn fixture_git(f: &Fixture, args: &[&str]) {
    assert!(
        std::process::Command::new("git")
            .current_dir(f.0.path())
            .args([
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=test@example.invalid",
                "-c",
                "commit.gpgsign=false",
                "-c",
                "core.autocrlf=false",
            ])
            .args(args)
            .status()
            .unwrap()
            .success()
    );
}

#[test]
fn git_requires_recursive_grants_for_directory_pathspecs() {
    let f = Fixture::new();
    f.file("dir/file", "one\n");
    f.file("deleted.txt", "removed\n");
    fixture_git(&f, &["init", "-q"]);
    fixture_git(&f, &["add", "dir/file", "deleted.txt"]);
    fixture_git(&f, &["commit", "-qm", "fixture"]);
    f.file("dir/file", "two\n");
    fs::remove_file(f.0.path().join("deleted.txt")).unwrap();
    let git = |args: Value, grant: &str| {
        frames(
            &f,
            &[FLAG, "--allow-git", "plan"],
            &[scoped("git", args, grant)],
        )
        .remove(0)
    };
    assert_eq!(git(json!({}), ".")["error"]["code"], "denied");
    assert_eq!(
        git(json!({"path":"dir","action":"log"}), "dir")["error"]["code"],
        "denied"
    );
    for (action, path, grant, expected) in [
        ("log", "dir/file", "dir/file", "fixture"),
        ("diff", "dir", "dir/**", "+two"),
        ("diff", "deleted.txt", "deleted.txt", "-removed"),
        ("status", ".", "**", "dir/file"),
    ] {
        let r = git(json!({"path":path,"action":action}), grant);
        assert!(
            r["data"]["output"]["text"]
                .as_str()
                .is_some_and(|s| s.contains(expected)),
            "{r}"
        );
    }
}

#[test]
fn git_file_grants_exclude_deleted_and_replaced_subtrees() {
    let f = Fixture::new();
    f.file("secret/a.txt", "private\n");
    f.file("deleted.txt", "removed\n");
    f.file("a[1].txt", "literal\n");
    f.file("a1.txt", "other\n");
    fixture_git(&f, &["init", "-q"]);
    fixture_git(&f, &["add", "."]);
    fixture_git(&f, &["commit", "-qm", "subtree"]);
    fs::remove_dir_all(f.0.path().join("secret")).unwrap();
    fs::remove_file(f.0.path().join("deleted.txt")).unwrap();
    f.file("a[1].txt", "changed\n");
    f.file("a1.txt", "unrelated\n");

    let git = |action: &str, path: &str, grant: &str, staged: bool| {
        let mut args = json!({"action":action,"path":path});
        if staged {
            args["staged"] = json!(true);
        }
        let r = frames(
            &f,
            &[FLAG, "--allow-git", "plan"],
            &[scoped("git", args, grant)],
        )
        .remove(0);
        r["data"]["output"]["text"]
            .as_str()
            .unwrap_or_else(|| panic!("{r}"))
            .to_owned()
    };
    for grant in ["*", "secret"] {
        assert_eq!(git("diff", "secret", grant, false), "");
        assert_eq!(git("log", "secret", grant, false), "");
        let status = git("status", "secret", grant, false);
        assert!(
            status.lines().all(|line| line.starts_with("## ")),
            "{status}"
        );
    }
    assert!(git("diff", "deleted.txt", "deleted.txt", false).contains("-removed"));
    let literal = git("diff", "a[1].txt", "*", false);
    assert!(
        literal.contains("+changed") && !literal.contains("unrelated"),
        "{literal}"
    );
    fixture_git(&f, &["add", "-u"]);
    assert!(git("diff", "secret", "secret", true).is_empty());
    f.file("secret", "replacement\n");
    fixture_git(&f, &["add", "secret"]);
    let staged = git("diff", "secret", "secret", true);
    assert!(
        staged.contains("+replacement") && !staged.contains("secret/a.txt"),
        "{staged}"
    );
    fixture_git(&f, &["commit", "-qm", "replacement"]);
    let log = git("log", "secret", "secret", false);
    assert!(
        log.contains("replacement") && !log.contains("subtree"),
        "{log}"
    );
    f.file("secret", "edited\n");
    let diff = git("diff", "secret", "secret", false);
    assert!(
        diff.contains("+edited") && !diff.contains("secret/a.txt"),
        "{diff}"
    );
}

#[test]
fn startup_flag_isolates_cli_call_rpc_and_both_mcp_modes() {
    let f = Fixture::new();
    let p = plan(json!([]), json!(42));
    for cmd in ["help", "tools"] {
        let out = f.run(&[cmd], b"");
        assert!(out.status.success());
        assert!(!String::from_utf8(out.stdout).unwrap().contains("plan"));
    }
    assert_eq!(f.value(&["plan", "--stdin"])["error"]["code"], "denied");
    for mode in ["call", "rpc"] {
        assert_eq!(
            frames(&f, &[mode], &[request(&p)])[0]["error"]["code"],
            "denied"
        );
        let reply = frames(&f, &[FLAG, mode], &[request(&p)]);
        assert_eq!(reply[0]["data"]["output"], 42);
    }
    for full in [false, true] {
        for enabled in [false, true] {
            let mut flags = vec!["mcp"];
            if full {
                flags.push("--full")
            }
            if enabled {
                flags.push(FLAG)
            }
            let r = mcp(&f, &flags, &p);
            let tools = r[1]["result"]["tools"].as_array().unwrap();
            let advertised = tools.iter().find(|t| t["name"] == "bloody_tools_plan");
            assert_eq!(advertised.is_some(), enabled);
            if let Some(t) = advertised {
                let description = t["description"].as_str().unwrap();
                let example: Value =
                    serde_json::from_str(description.split_once("Example arguments ").unwrap().1)
                        .unwrap();
                f.file("a", "a");
                f.file("b", "b");
                assert_eq!(run(&f, &example["plan"])["data"]["output"][0], "a");
                let result: Value =
                    serde_json::from_str(r[2]["result"]["content"][0]["text"].as_str().unwrap())
                        .unwrap();
                assert_eq!(result["data"]["output"], 42);
            } else {
                assert_eq!(r[2]["error"]["code"], -32602);
            }
        }
    }
}

#[test]
fn cli_file_dry_run_and_session_policy_never_prompt() {
    let f = Fixture::new();
    let mut p = plan(
        json!([call(
            "new",
            "write",
            json!({"path":"sentinel","content":"ok","apply":true})
        )]),
        json!({"$ref":"new.data.applied"}),
    );
    p["needs"] = json!(["write"]);
    f.file("p.json", p.to_string());
    assert_eq!(run(&f, &p)["error"]["code"], "denied");
    let manifest = f.value(&[FLAG, "--allow-write", "plan", "--check", "p.json"]);
    assert_eq!(manifest["data"]["write_step_ids"], json!(["new"]));
    assert_eq!(manifest["data"]["has_writes"], true);
    let check = frames(
        &f,
        &[FLAG, "--allow-write", "call"],
        &[json!({"tool":"plan","args":{"plan":p,"check_only":true}})],
    );
    assert_eq!(check[0], manifest);
    assert!(!f.0.path().join("sentinel").exists());
    let replies = frames(&f, &[FLAG, "--allow-write", "plan", "--stdin"], &[p]);
    assert_eq!(replies.len(), 1);
    assert_eq!(replies[0]["data"]["output"], true);
    assert_eq!(fs::read(f.0.path().join("sentinel")).unwrap(), b"ok");
    for mode in ["setup", "switch"] {
        assert_eq!(f.value(&[mode, ALIAS])["error"]["code"], "invalid_argument");
        assert_eq!(f.value(&[mode, FLAG])["error"]["code"], "invalid_argument");
        assert_eq!(
            f.value(&[mode, "--plan-blood-check=x"])["error"]["code"],
            "invalid_argument"
        );
    }
    for args in [
        vec!["--plan-blood-check=x", "call"],
        vec![FLAG, "--plan-blood-check=relative", "call"],
        vec![FLAG, "--plan-blood-check=x", "--plan-blood-check=y", "call"],
    ] {
        assert_eq!(f.value(&args)["error"]["code"], "invalid_argument")
    }
}

#[test]
fn clipped_neighbor_and_trailing_blanks_in_one_call() {
    let f = Fixture::new();
    let neighbor = format!("{} NEXT", "x".repeat(500));
    f.file("faults", format!("start\nF.7\n{neighbor}\nignored"));
    f.file("notices", "old\nlast\n  \n\n");
    let line = json!({"$add":[{"$ref":"g.data[0].line"},1]});
    let mut p = plan(
        json!([
            {"id":"batch","op":"parallel","steps":[
                call("g","grep",json!({"path":"faults","pattern":"F.7","context":1})),
                call("r","read",json!({"path":"notices"}))
            ]},
            {"id":"follow","op":"if","cond":{"$eq":[{"$ref":"g.data[0].context_clipped"},true]},
             "then":[call("n","read",json!({"path":{"$ref":"g.data[0].path"},"start":line,"end":line}))],
             "else":[{"id":"short","op":"let","expr":{"$ref":"g.data[0].after[0]"}}]}
        ]),
        json!({"next":{"$trim":{"$coalesce":[{"$ref":"short"},{"$ref":"n.data.text"}]}},
        "last":{"$last":{"$nonblank_lines":{"$ref":"r.data.text"}}}}),
    );
    p["scope"] = json!({"paths":["faults","notices"]});
    let result = frames(&f, &[FLAG, "call"], &[request(&p)]).remove(0);
    assert_eq!(
        result["data"]["output"],
        json!({"last":"last","next":neighbor}),
        "{result}"
    );
    assert_eq!(result["data"]["stats"]["tool_calls"], 3);
    assert!(result["data"]["stats"].get("manifest").is_none());
    f.file("faults", "F.7\nshort\n");
    let r = run(&f, &p);
    assert_eq!(r["data"]["output"]["next"], "short");
    assert_eq!(r["data"]["stats"]["tool_calls"], 2);
}

#[test]
fn loop_scope_and_early_exit_preserve_order_and_optional_values() {
    let f = Fixture::new();
    f.file("items/a", "one");
    f.file("items/b", "two");
    f.file("items/c", "three");
    let mut p = plan(
        json!([
            call("files","find",json!({"path":"items"})),
            {"op":"let","id":"names","expr":{"$slice":[{"$ref":"files.data"},0,3]}},
            {"op":"for_each","id":"rows","over":{"$ref":"names"},"item":"file","max_iters":3,
              "steps":[call("r","read",json!({"path":{"$ref":"file"}})),
                       {"id":"optional","op":"if","cond":{"$eq":[{"$ref":"r.data.text"},"one"]},
                        "then":[{"id":"note","op":"let","expr":"first"}]}],
              "collect":[{"$ref":"r.data.text"},{"$ref":"note"}],
              "break_if":{"$eq":[{"$ref":"r.data.text"},"two"]}},
            {"op":"exit_if","id":"done","cond":{"$eq":[{"$count":{"$ref":"rows"}},2]},"output":{"$ref":"rows"}},
            call("missing","read",json!({"path":"items/missing"}))
        ]),
        json!(null),
    );
    p["scope"] = json!({"paths":["items/**"]});
    let r = run(&f, &p);
    assert_eq!(
        r["data"]["output"],
        json!([["one", "first"], ["two", null]]),
        "{r}"
    );
    assert_eq!(r["data"]["stats"]["early_exit"], true);
    assert_eq!(r["data"]["stats"]["tool_calls"], 3);
}

#[test]
fn invalid_plans_never_start_a_preceding_write() {
    let f = Fixture::new();
    let first = call(
        "sentinel",
        "write",
        json!({"path":"sentinel","content":"bad","apply":true}),
    );
    let net = call("net", "scrape", json!({"url":"https://example.invalid/"}));
    let read = |path: Value| call("read", "read", json!({"path":path}));
    let source = call("source", "read", json!({"path":"injected"}));
    f.file("injected", "other");
    let mut deep = read(json!("other"));
    for i in 0..4 {
        deep = json!({"op":"if","id":format!("deep{i}"),"cond":false,"then":[deep]})
    }
    let cases = [
        (json!([net]), "capability_denied"),
        (
            json!([call("r", "read", json!({"path":"a","start":2,"end":1}))]),
            "invalid_argument",
        ),
        (
            json!([call("r", "read", json!({"path":"a","tail":2,"end":1}))]),
            "invalid_argument",
        ),
        (
            json!([call("g", "grep", json!({"pattern":"[","regex":true}))]),
            "invalid_argument",
        ),
        (
            json!([call("f", "find", json!({"glob":"["}))]),
            "invalid_argument",
        ),
        (
            json!([{"id":"b","op":"if","cond":true,"then":[],"else":[net]}]),
            "capability_denied",
        ),
        (
            json!([{"id":"loop","op":"for_each","item":"x","max_iters":1,"over":[],"steps":[net]}]),
            "capability_denied",
        ),
        (
            json!([{"id":"done","op":"exit_if","cond":true,"output":"ok"},net]),
            "capability_denied",
        ),
        (json!([read(json!("../escape"))]), "denied"),
        (json!([read(json!("d/.GiT/config"))]), "denied"),
        (json!([read(json!("/outside"))]), "denied"),
        (json!([read(json!("C:/outside"))]), "denied"),
        (json!([read(json!({"$concat":["..","/a"]}))]), "denied"),
        (json!([read(json!({"$coalesce":["a","../bad"]}))]), "denied"),
        (
            json!([call("d", "diff", json!({"left":"a","right":"../bad"}))]),
            "denied",
        ),
        (
            json!([source, read(json!({"$ref":"source.data.text"}))]),
            "denied",
        ),
        (
            json!([
                source,
                read(json!({"$coalesce":["ok",{"$ref":"source.data.text"}]}))
            ]),
            "denied",
        ),
        (
            json!([{"op":"let","id":"file","expr":"out"},call("w","write",json!({"path":{"$ref":"file"},"content":"no"}))]),
            "denied",
        ),
        (
            json!([{"op":"parallel","id":"p","steps":[call("w","write",json!({"path":"out","content":"no"}))]}]),
            "denied",
        ),
        (
            json!([{"op":"parallel","id":"p","steps":[{"op":"exit_if","id":"e","cond":false,"output":null}]}]),
            "invalid_argument",
        ),
        (
            json!([{"op":"parallel","id":"p","steps":[source,{"id":"l","op":"let","expr":{"$ref":"source"}}]}]),
            "invalid_argument",
        ),
        (
            json!([{"op":"for_each","id":"l","over":[],"item":"x","max_iters":64,"steps":[source]}]),
            "limit",
        ),
        (json!([deep]), "limit"),
        (
            json!([call("r", "read", json!({"path":"a","wat":1}))]),
            "invalid_argument",
        ),
        (json!([call("r", "read", json!({}))]), "invalid_argument"),
        (
            json!([call(
                "r",
                "read",
                json!({"path":"a","start":{"$ref":"sentinel.data.bytes"},"end":0})
            )]),
            "invalid_argument",
        ),
        (
            json!([call("r", "read", json!({"path":"a","start":false}))]),
            "invalid_argument",
        ),
        (
            json!([{"op":"let","id":"x","expr":{"$regex_extract":["x","("]}}]),
            "invalid_argument",
        ),
        (
            json!([{"op":"let","id":"sentinel","expr":1}]),
            "invalid_argument",
        ),
        (
            json!([{"op":"let","id":"0bad","expr":1}]),
            "invalid_argument",
        ),
        (
            json!([{"op":"let","id":"x","expr":{"$ref":"later"}},source]),
            "invalid_argument",
        ),
        (
            json!([{"op":"for_each","id":"l","max_iters":1,"item":"x","over":[],"steps":[source]},{"op":"let","id":"b","expr":{"$ref":"source"}}]),
            "invalid_argument",
        ),
    ];
    let requests: Vec<_> = cases
        .iter()
        .map(|(steps, _)| {
            let mut steps = steps.as_array().unwrap().clone();
            steps.insert(0, first.clone());
            let mut p = plan(json!(steps), Value::Null);
            p["needs"] = json!(["read", "write"]);
            p["limits"] = json!({"max_calls":64});
            request(&p)
        })
        .collect();
    let replies = frames(&f, &[FLAG, "--allow-write", "rpc"], &requests);
    assert_eq!(replies.len(), requests.len());
    assert!(!f.0.path().join("sentinel").exists());
    for ((steps, expected), r) in cases.iter().zip(replies) {
        assert_eq!(r["error"]["code"], *expected, "{steps}: {r}")
    }
}

#[test]
fn paths_require_explicit_coverage_for_defaults_and_traversal() {
    let f = Fixture::new();
    f.file("dir/file", "text");
    let config = PlanConfig::new(f.0.path(), None).unwrap();
    for (tool, args, paths) in [
        ("ls", json!({}), json!(["."])),
        ("stat", json!({}), json!(["dir/**"])),
        ("grep", json!({"pattern":"text"}), json!(["dir/**"])),
        ("find", json!({}), json!(["dir/**"])),
        ("find", json!({"path":"dir"}), json!(["dir"])),
        (
            "grep",
            json!({"pattern":"text","path":"dir"}),
            json!(["dir/*"]),
        ),
        ("ls", json!({"path":"dir","depth":2}), json!(["dir"])),
        ("du", json!({"path":"dir"}), json!(["dir/*"])),
        ("read", json!({"path":"dir/file"}), json!(["*"])),
        ("read", json!({"path":"dir/file"}), json!(["dir/file/**"])),
        ("read", json!({"path":"dir/file"}), json!(["../dir/**"])),
    ] {
        let mut p = plan(json!([call("x", tool, args)]), Value::Null);
        p["scope"] = json!({"paths":paths});
        assert!(
            parse_and_verify(&config, p.to_string().as_bytes()).is_err(),
            "{p}"
        );
    }
    let mut p = plan(
        json!([call("g", "grep", json!({"pattern":"text","path":"dir"}))]),
        json!({"$ref":"g.data"}),
    );
    p["scope"] = json!({"paths":["dir"]});
    assert_eq!(run(&f, &p)["error"]["code"], "denied");
    p["scope"] = json!({"paths":["dir/**"]});
    assert_eq!(run(&f, &p)["data"]["output"][0]["path"], "dir/file");
    p["steps"] = json!([
        call("files", "ls", json!({"path":"dir"})),
        call(
            "r",
            "read",
            json!({"path":{"$first":{"$ref":"files.data"}}})
        )
    ]);
    p["output"] = json!({"$ref":"r.data.text"});
    p["scope"] = json!({"paths":["dir"]});
    assert_eq!(run(&f, &p)["error"]["code"], "denied");
    #[cfg(windows)]
    {
        for path in ["NUL.txt", "dir/CON", "trailing.", "file:other"] {
            let p = plan(
                json!([call("x", "read", json!({"path":path}))]),
                Value::Null,
            );
            assert!(parse_and_verify(&config, p.to_string().as_bytes()).is_err());
        }
    }
}

#[test]
fn session_ceiling_and_hard_limits_apply_even_to_unused_declarations() {
    let f = Fixture::new();
    let config = PlanConfig::new(f.0.path(), None).unwrap();
    for needs in [
        json!(["net"]),
        json!(["system"]),
        json!(["git"]),
        json!(["write"]),
        json!(["backend:none"]),
        json!(["read", "read"]),
        json!(["unknown"]),
    ] {
        let mut p = plan(json!([]), Value::Null);
        p["needs"] = needs;
        assert!(
            parse_and_verify(&config, p.to_string().as_bytes()).is_err(),
            "{p}"
        );
    }
    for limits in [
        json!({"max_calls":65}),
        json!({"max_calls":0}),
        json!({"max_output_bytes":131073}),
        json!({"timeout_ms":99}),
        json!({"timeout_ms":30001}),
    ] {
        let mut p = plan(json!([]), Value::Null);
        p["limits"] = limits;
        assert!(
            parse_and_verify(&config, p.to_string().as_bytes()).is_err(),
            "{p}"
        );
    }
    let steps: Vec<_> = (0..65)
        .map(|i| json!({"op":"let","id":format!("i{i}"),"expr":1}))
        .collect();
    assert!(
        parse_and_verify(
            &config,
            plan(json!(steps), Value::Null).to_string().as_bytes()
        )
        .is_err()
    );
    assert_eq!(
        Plan::parse(&vec![b' '; 131073]).err().unwrap().code,
        "limit"
    );
    let w = call("w", "write", json!({"path":"x","content":"x"}));
    let p = plan(json!([w]), Value::Null);
    assert_eq!(run(&f, &p)["error"]["code"], "capability_denied");
}

#[test]
fn runtime_limits_and_strict_types() {
    let f = Fixture::new();
    let items = vec![0; 64];
    let mut small = plan(json!([]), json!("1234"));
    small["limits"] = json!({"max_output_bytes":4});
    let mut early = small.clone();
    early["steps"] = json!([{"op":"exit_if","id":"end","cond":true,"output":"1234"}]);
    let many = plan(
        json!([{"op":"for_each","id":"l","item":"x","over":items,"max_iters":64,"steps":[],"collect":items}]),
        Value::Null,
    );
    let loops = plan(
        json!([{"op":"for_each","id":"l","item":"x","over":[1,2],"max_iters":2,
        "steps":[{"op":"for_each","id":"inner","item":"y","over":items,"max_iters":64,"steps":[]}]}]),
        Value::Null,
    );
    let mut cases = vec![
        (small, "limit"),
        (early, "limit"),
        (many, "limit"),
        (loops, "limit"),
        (
            plan(
                json!([{"op":"if","id":"b","cond":1,"then":[]}]),
                Value::Null,
            ),
            "type_error",
        ),
        (
            plan(
                json!([{"op":"for_each","id":"b","item":"x","over":[1],"max_iters":1,"steps":[],"break_if":"true"}]),
                Value::Null,
            ),
            "type_error",
        ),
        (
            plan(json!([]), json!({"$lines":"a\n".repeat(1025)})),
            "limit",
        ),
    ];
    for expr in [
        json!({"$add":[i64::MAX,1]}),
        json!({"$div":[1,0]}),
        json!({"$mod":[i64::MIN,-1]}),
        json!({"$mul":[i64::MAX,2]}),
    ] {
        cases.push((plan(json!([]), expr), "arithmetic"))
    }
    f.file("big", "x".repeat(131072));
    let steps: Vec<_> = (0..17)
        .map(|i| {
            call(
                &format!("r{i}"),
                "read",
                json!({"path":"big","bytes":131072}),
            )
        })
        .collect();
    cases.push((plan(json!(steps), Value::Null), "limit"));
    cases.push((
        plan(
            json!([steps[0]]),
            json!({"$concat":[{"$ref":"r0.data.text"},"!"]}),
        ),
        "limit",
    ));
    let replies = frames(
        &f,
        &[FLAG, "rpc"],
        &cases.iter().map(|(p, _)| request(p)).collect::<Vec<_>>(),
    );
    assert_eq!(replies.len(), cases.len());
    for (i, ((_, code), r)) in cases.iter().zip(replies).enumerate() {
        assert_eq!(r["error"]["code"], *code, "case {i}: {r}")
    }
}

#[test]
fn expression_projection_and_navigation() {
    let f = Fixture::new();
    let p = plan(
        json!([{"op":"let","id":"rows","expr":[{"k":"x","n":2},{"k":"y","n":4}]}]),
        json!([
            {"$get":[{"$ref":"rows"},"/1/k"]},
            {"$get":[{"$ref":"rows[0]"},"n"]},
            {"$and":[{"$lt":[1,2]},{"$lte":[2,2]},{"$gt":[4,2]},{"$gte":[1,1]},{"$ne":[1,2]},{"$not":{"$exists":{"$ref":"rows[3]"}}}]},
            {"$or":[{"$contains":["abc","d"]},{"$ends_with":["xyz","z"]}]},
            {"$starts_with":[{"$concat":["a","b"]},"a"]},
            {"$sub":[{"$mul":[3,4]},{"$div":[8,2]}]},
            {"$join":[{"$pluck":[{"$filter_eq":[{"$ref":"rows"},"n",4]},"k"]},","]},
            {"$len":{"$lines":"x\ny"}},
            {"$regex_extract":["n=32","n=(\\d+)"]},
            {"$regex_extract":["word","[a-z]+"]},
            {"$regex_extract":["word","\\d+"]}
        ]),
    );
    let r = run(&f, &p);
    assert_eq!(
        r["data"]["output"],
        json!(["y", 2, true, true, true, 8, "y", 2, "32", "word", null]),
        "{r}"
    );
}

#[test]
fn hooks_order_manifest_and_canonical_step_shape() {
    let f = Fixture::new();
    f.file("a", "hello");
    let p = plan(
        json!([
            {"op":"parallel","id":"p","steps":[call("r","read",json!({"path":"a"})),call("h","hash",json!({"path":"a"})),call("s","stat",json!({"path":"a"}))]},
            {"op":"if","id":"branch","cond":false,"then":[call("unused","read",json!({"path":"not-opened"}))]}
        ]),
        json!({"$ref":"r"}),
    );
    let cfg = PlanConfig::new(f.0.path(), None).unwrap();
    let v = parse_and_verify(&cfg, p.to_string().as_bytes()).unwrap();
    let mut hooks = TraceHooks::default();
    let result = execute_plan(&v, &mut hooks).unwrap();
    let manifest = hooks.manifest.unwrap();
    assert_eq!(manifest.worst_case_calls, 4);
    assert!(manifest.static_paths.contains("not-opened"));
    assert!(!manifest.has_writes);
    assert_eq!(hooks.started, ["p", "r", "h", "s", "branch"]);
    assert_eq!(
        hooks
            .finished
            .iter()
            .map(|(id, ok, _)| {
                assert!(ok);
                id.as_str()
            })
            .collect::<Vec<_>>(),
        ["r", "h", "s", "p", "branch"]
    );
    assert_eq!(result.output["ok"], true);
    assert_eq!(result.output["truncated"], false);
    assert_eq!(result.output["skipped"], 0);
    assert_eq!(result.output.get("next"), Some(&Value::Null));
    assert_eq!(result.output["data"]["text"], "hello");
}

#[test]
fn check_only_names_indexed_servers_and_blood_utilities_without_starting_them() {
    let f = Fixture::new();
    let outside = Fixture::new();
    let executable = env::current_exe().unwrap();
    outside.file(&format!("bcsv{}", env::consts::EXE_SUFFIX), b"never run");
    let server = json!({"server_name":"fixture","command":executable,"cwd":outside.0.path(),
        "allow":["echo"],"tools":{"echo":{"name":"echo","inputSchema":{"type":"object"}}}});
    outside.file(
        "catalog.json",
        json!({"version":1,"servers":{"fake":server}}).to_string(),
    );
    let catalog = outside.0.path().join("catalog.json");
    let flags = [
        FLAG,
        "--blood",
        outside.0.path().to_str().unwrap(),
        "--catalog",
        catalog.to_str().unwrap(),
        "plan",
        "--check",
        "--stdin",
    ];
    let backend = call("echo", "fake__echo", json!({}));
    let mut p = plan(
        json!([backend, call("csv", "csv", json!({"path":"missing.csv"}))]),
        Value::Null,
    );
    p["needs"] = json!(["backend:fake", "blood"]);
    let r = frames(&f, &flags, &[p.clone()]).remove(0);
    assert_eq!(r["data"]["needed_servers"], json!(["fake"]), "{r}");
    assert_eq!(r["data"]["needed_blood_tools"], json!(["csv"]));
    p["steps"] = json!([{"op":"parallel","id":"p","steps":[backend]}]);
    assert_eq!(frames(&f, &flags, &[p])[0]["error"]["code"], "denied");
}

fn sentinel() -> Value {
    call(
        "save",
        "write",
        json!({"path":"sentinel","content":"unexpected","apply":true}),
    )
}

fn rejected(f: &Fixture, p: &Value, code: &str) -> String {
    let r = frames(f, &[FLAG, "--allow-write", "plan"], std::slice::from_ref(p)).remove(0);
    assert!(!f.0.path().join("sentinel").exists(), "{p}");
    assert_eq!(r["error"]["code"], code, "{p} => {r}");
    r["error"]["message"].as_str().unwrap().into()
}

#[test]
fn control_step_references_fail_before_the_first_write() {
    let f = Fixture::new();
    f.file("a", "hello");
    let mut p = plan(
        json!([
            sentinel(),
            {"op":"parallel","id":"p","steps":[call("h","hash",json!({"path":"a"}))]},
            {"op":"if","id":"branch","cond":true,"then":[call("short","read",json!({"path":"a"}))]},
            {"op":"exit_if","id":"stop","cond":false,"output":null}
        ]),
        Value::Null,
    );
    p["needs"] = json!(["read", "write"]);
    for (reference, hint) in [
        (
            "p.h",
            r#"Reference child step "h" directly, for example h.data"#,
        ),
        (
            "branch.short",
            r#"Reference child step "short" directly, for example short.data"#,
        ),
        ("p", r#"Step "p" is a parallel block and binds no value"#),
        (
            "stop",
            r#"Step "stop" is a exit_if block and binds no value"#,
        ),
    ] {
        p["output"] = json!({"$ref":reference});
        let message = rejected(&f, &p, "invalid_argument");
        assert!(message.contains(hint), "{reference}: {message}");
    }
}

#[test]
fn every_path_alternative_is_checked_before_the_first_write() {
    let f = Fixture::new();
    f.file("a.txt", "A");
    f.file("b.txt", "B");
    let mut p = plan(
        json!([
            call("source","read",json!({"path":"a.txt"})),
            {"id":"names","op":"let","expr":["a.txt","b.txt"]},
            call("first","read",json!({"path":{"$ref":"names[0]"}})),
            {"id":"rows","op":"for_each","over":{"$ref":"names"},"item":"file","max_iters":2,
            "steps":[call("r","read",json!({"path":{"$ref":"file"}}))],"collect":{"$ref":"r.data.text"}}
        ]),
        json!([{"$ref":"first.data.text"},{"$ref":"rows"}]),
    );
    p["scope"] = json!({"paths":["sentinel","a.txt","b.txt"]});
    assert_eq!(run(&f, &p)["data"]["output"], json!(["A", ["A", "B"]]));
    p["needs"] = json!(["read", "write"]);
    p["steps"].as_array_mut().unwrap().insert(0, sentinel());
    for names in [
        json!(["a.txt", "../escape"]),
        json!(["a.txt", "outside.txt"]),
        json!([{"$ref":"source.data.text"}]),
    ] {
        p["steps"][2]["expr"] = names;
        assert!(rejected(&f, &p, "denied").contains("first"));
        let mut loop_only = p.clone();
        loop_only["steps"].as_array_mut().unwrap().remove(3);
        loop_only["output"] = Value::Null;
        assert!(rejected(&f, &loop_only, "denied").contains("rows"));
    }
}

#[test]
fn filtered_grep_hits_keep_path_provenance() {
    let f = Fixture::new();
    f.file("logs/a", "needle");
    f.file("logs/b", "needle two");
    let mut p = plan(
        json!([
            call("g","grep",json!({"path":"logs","pattern":"needle"})),
            {"op":"let","id":"hits","expr":{"$filter_eq":[{"$ref":"g.data"},"path","logs/b"]}},
            call("r","read",json!({"path":{"$ref":"hits[0].path"}}))
        ]),
        json!({"$ref":"r.data.text"}),
    );
    p["scope"] = json!({"paths":["logs/**"]});
    assert_eq!(run(&f, &p)["data"]["output"], "needle two");
}

#[test]
fn invalid_field_combinations_precede_any_writes_or_external_tools() {
    let f = Fixture::new();
    for (tool, args, field) in [
        ("jsonl", json!({"path":"a","count":true,"skip":1}), "skip"),
        ("jsonl", json!({"path":"a","count":true,"limit":1}), "limit"),
        (
            "jsonl",
            json!({"path":"a","count":true,"pointer":"/x"}),
            "pointer",
        ),
        ("jsonl", json!({"path":"a","eq":"1"}), "where"),
        ("jsonl", json!({"path":"a","equals_json":"1"}), "where"),
        (
            "jsonl",
            json!({"path":"a","where":"/x","eq":"1","equals_json":"1"}),
            "equals_json",
        ),
        (
            "jsonl",
            json!({"path":"a","where":"/x","equals_json":"[oops"}),
            "equals_json",
        ),
        ("csv", json!({"path":"a","action":"stats"}), "column"),
        ("csv", json!({"path":"a","action":"select"}), "column"),
        ("csv", json!({"path":"a","action":"filter"}), "column"),
        (
            "csv",
            json!({"path":"a","action":"filter","column":"x","op":"=="}),
            "value",
        ),
        (
            "csv",
            json!({"path":"a","action":"filter","column":"x","value":"1"}),
            "op",
        ),
        (
            "markdown",
            json!({"path":"a","action":"section"}),
            "heading",
        ),
        ("array", json!({"path":"a","action":"group"}), "field"),
        ("array", json!({"path":"a","action":"pluck"}), "field"),
        ("edit", json!({"path":"a","old":"","new":"x"}), "old"),
        ("scrape", json!({"url":"file:///x"}), "url"),
        (
            "browse",
            json!({"url":"https://example.invalid/a b"}),
            "url",
        ),
        (
            "scrape",
            json!({"url":"https://example.invalid/\u{7f}"}),
            "url",
        ),
    ] {
        let mut p = plan(json!([sentinel(), call("bad", tool, args)]), Value::Null);
        p["needs"] = json!(["read", "write", "net", "blood"]);
        let msg = rejected(&f, &p, "invalid_argument");
        assert!(
            msg.contains("bad") && msg.contains(tool) && msg.contains(field),
            "{msg}"
        );
    }
}

#[test]
fn diagnostics_name_the_repair_and_comparisons_keep_unsigned_precision() {
    let f = Fixture::new();
    let error = |p: &Value| run(&f, p)["error"]["message"].as_str().unwrap().to_owned();
    for (field, value, range) in [
        ("timeout_ms", 10, "100..=30000"),
        ("max_calls", 65, "1..=64"),
        ("max_output_bytes", 131073, "1..=131072"),
    ] {
        let mut p = plan(json!([]), Value::Null);
        p["limits"] = json!({(field):value});
        let msg = error(&p);
        assert!(
            msg.contains(&format!("limits.{field}"))
                && msg.contains(&value.to_string())
                && msg.contains(range),
            "{msg}"
        );
    }
    for (cap, flag) in [
        ("write", "--allow-write"),
        ("git", "--allow-git"),
        ("system", "--allow-system"),
        ("net", "--firecrawl FILE"),
        ("backend:none", "--catalog FILE"),
    ] {
        let mut p = plan(json!([]), Value::Null);
        p["needs"] = json!([cap]);
        assert!(error(&p).contains(flag));
        p["needs"] = json!([cap, cap]);
        assert!(error(&p).contains(&format!("Duplicate capability \"{cap}\"")));
    }
    let msg = error(&plan(
        json!([{"id":"compute","op":"let","expr":{"$ref":"later"}}]),
        Value::Null,
    ));
    assert!(msg.contains("compute") && msg.contains("later") && msg.contains("out of scope"));
    for root in ["", ".a", "[0]"] {
        assert!(error(&plan(json!([]), json!({"$ref":root}))).contains("nonempty root"));
    }
    for (expr, op, hint) in [
        (json!({"$trim":1}), "$trim", "string, got integer"),
        (json!({"$div":[3,0]}), "$div", "Division by zero"),
        (json!({"$mod":[3,0]}), "$mod", "Modulo by zero"),
        (json!({"$add":[i64::MAX,1]}), "$add", "overflow"),
    ] {
        let msg = error(&plan(json!([]), expr));
        assert!(msg.contains(op) && msg.contains(hint), "{msg}");
    }
    let max = u64::MAX;
    let p = plan(
        json!([]),
        json!([{"$lt":[max-1,max]},{"$lte":[max,max-1]},{"$gt":[max,max-1]},{"$gte":[max-1,max]}]),
    );
    assert_eq!(
        run(&f, &p)["data"]["output"],
        json!([true, false, true, false])
    );
}

#[test]
fn paths_follow_host_separator_and_name_rules() {
    let f = Fixture::new();
    let config = PlanConfig::new(f.0.path(), None).unwrap();
    let check = |path: &str, grant: &str| {
        parse_and_verify(
            &config,
            scoped("read", json!({"path":path}), grant)
                .to_string()
                .as_bytes(),
        )
        .is_ok()
    };
    for path in [
        "/outside",
        r"\outside",
        "C:relative",
        "../file",
        ".GIT/config",
        "a\0b",
        "a\rb",
        "a\nb",
    ] {
        assert!(!check(path, "**"));
    }
    #[cfg(windows)]
    {
        for path in [
            "LPT1",
            "dir/CON.txt",
            "file:stream",
            "dir/trailing ",
            "trailing.",
        ] {
            assert!(!check(path, "**"));
        }
        assert!(check(r"DÍR\File", "dír/file"));
        assert!(check(r"DÍR\File", "dír/*"));
    }
    #[cfg(not(windows))]
    {
        assert!(!check(r"dir\file", "**"));
        assert!(!check("dir/File", "dir/file"));
    }
}

fn backend_plan() -> Value {
    let mut p = plan(
        json!([call("inspect", "demo__check", json!({}))]),
        Value::Null,
    );
    p["needs"] = json!(["backend:demo"]);
    p
}

fn backend_reply(p: Value, result: Value, delay_ms: u64, timeout_ms: u64) -> Value {
    let f = Fixture::new();
    let outside = Fixture::new();
    let dir = outside.0.path();
    let exe = dir.join(format!("peer{}", env::consts::EXE_SUFFIX));
    let tool = json!({"name":"check","inputSchema":{"type":"object"}});
    let replies = [
        json!({"serverInfo":{"name":"fixture","version":"1"},"protocolVersion":"2025-06-18","capabilities":{"tools":{}}}),
        json!({"tools":[tool]}),
        result,
    ];
    let mut peer = String::from("fn main() { let mut lines = std::io::stdin().lines();");
    for (i, result) in replies.iter().enumerate() {
        let response = json!({"jsonrpc":"2.0","id":i+1,"result":result}).to_string();
        peer.push_str("lines.next().unwrap().unwrap();");
        if i == 2 {
            peer.push_str(&format!(
                "std::thread::sleep(std::time::Duration::from_millis({delay_ms}));"
            ));
        }
        peer.push_str(&format!("println!(\"{{}}\", {response:?});"));
        if i == 0 {
            peer.push_str("lines.next().unwrap().unwrap();");
        }
    }
    peer.push('}');
    outside.file("peer.rs", peer);
    assert!(
        std::process::Command::new("rustc")
            .current_dir(dir)
            .arg("peer.rs")
            .arg("-o")
            .arg(&exe)
            .status()
            .unwrap()
            .success()
    );
    outside.file(
        "catalog.json",
        json!({"version":1,"servers":{"demo":{
            "server_name":"fixture","command":exe,"cwd":dir,"allow":["check"],"tools":{"check":tool},
            "timeout_ms":timeout_ms
        }}})
        .to_string(),
    );
    frames(
        &f,
        &[
            FLAG,
            "--allow-write",
            "--catalog",
            dir.join("catalog.json").to_str().unwrap(),
            "plan",
        ],
        &[p],
    )
    .remove(0)
}

#[test]
fn backend_errors_include_only_a_bounded_single_line_excerpt() {
    let r = backend_reply(
        backend_plan(),
        json!({"isError":true,"content":[{"type":"text","text":format!("Missing\ncolumn {} END","é".repeat(300))}]}),
        0,
        5000,
    );
    assert_eq!(r["error"]["code"], "backend_error", "{r}");
    let msg = r["error"]["message"].as_str().unwrap();
    assert!(
        msg.contains("Missing column") && !msg.contains("END") && !msg.contains('\n'),
        "{msg}"
    );
    assert_eq!(msg[msg.find("Missing").unwrap()..].chars().count(), 240);
}

#[test]
fn late_backend_success_is_reported_before_timeout() {
    let mut p = backend_plan();
    p["steps"]
        .as_array_mut()
        .unwrap()
        .push(json!({"id":"next","op":"let","expr":1}));
    p["limits"] = json!({"timeout_ms":150});
    let r = backend_reply(
        p,
        json!({"content":[{"type":"text","text":"done"}]}),
        250,
        5000,
    );
    let err = &r["error"];
    assert_eq!(err["code"], "timeout", "{r}");
    assert_eq!(err["outcome_unknown"], true, "{r}");
    let msg = err["message"].as_str().unwrap();
    assert!(
        msg.contains("Step next: Plan exceeded limits.timeout_ms")
            && msg.contains("[inspect]")
            && !msg.contains("increase timeout_ms"),
        "{msg}"
    );
}

#[test]
fn backend_timeout_after_write_preserves_both_steps() {
    let mut p = plan(
        json!([
            call(
                "a",
                "write",
                json!({"path":"saved","content":"done","apply":true})
            ),
            call("b", "demo__check", json!({}))
        ]),
        Value::Null,
    );
    p["needs"] = json!(["write", "backend:demo"]);
    p["limits"] = json!({"timeout_ms":5000});
    let r = backend_reply(p, json!({"content":[]}), 350, 150);
    let err = &r["error"];
    assert_eq!(err["code"], "timeout", "{r}");
    assert_eq!(err["outcome_unknown"], true, "{r}");
    let msg = err["message"].as_str().unwrap();
    assert!(
        msg.contains("Step b")
            && msg.contains("Backend timed out.")
            && msg.contains("outcome is unknown")
            && !msg.contains("limits.timeout_ms")
            && msg.contains("Completed side-effect steps: [a]"),
        "{msg}"
    );
}

#[test]
fn errors_after_applied_writes_identify_completed_steps() {
    let preview = call("preview", "write", json!({"path":"other","content":"test"}));
    let missing = call("missing", "read", json!({"path":"absent"}));
    for (steps, output, code) in [
        (json!([preview, sentinel()]), json!("large"), "limit"),
        (json!([sentinel()]), json!({"$div":[1,0]}), "arithmetic"),
        (json!([sentinel(), missing]), Value::Null, "not_found"),
    ] {
        let f = Fixture::new();
        let mut p = plan(steps, output);
        p["needs"] = json!(["write", "read"]);
        p["limits"] = json!({"max_output_bytes":4});
        let r = frames(&f, &[FLAG, "--allow-write", "plan"], &[p]).remove(0);
        assert!(f.0.path().join("sentinel").exists(), "{r}");
        assert_eq!(r["error"]["code"], code, "{r}");
        assert_eq!(r["error"]["outcome_unknown"], true, "{r}");
        assert!(
            r["error"]["message"].as_str().unwrap().contains("[save]"),
            "{r}"
        );
    }
}

fn witness_plan(tool: &str) -> Value {
    let args = match tool {
        "scrape" => json!({"url":"https://example.invalid/"}),
        "write" => json!({"path":"x","content":"x"}),
        _ => json!({"path":"x"}),
    };
    plan(
        json!([{"op":"if","id":"b","cond":false,"then":[call("x",tool,args)]}]),
        Value::Null,
    )
}
#[test]
fn witness_emits_all_effects_and_distinct_indexed_services() {
    let p = Plan::parse(witness_plan("scrape").to_string().as_bytes()).unwrap();
    let allowed = [
        Effect::Read,
        Effect::Backend("a-b".into()),
        Effect::Backend("a.b".into()),
    ]
    .into_iter()
    .collect();
    let text = emit_blood_module(&p, &allowed);
    for service in [
        "FsRead",
        "BloodData",
        "FsWrite",
        "Git",
        "System",
        "Net",
        "Backend_0_a_b",
        "Backend_1_a_b",
    ] {
        assert!(text.contains(&format!("pub service {service} ")));
    }
    assert!(text.contains("Net.invoke("));
    assert!(text.contains("needs { FsRead, Backend_0_a_b, Backend_1_a_b }"));
}
#[test]
fn real_blood_agrees_on_effect_rows_when_available() {
    let compiler = env::var_os("BLOODY_TOOLS_TEST_BLOOD")
        .map(PathBuf::from)
        .or_else(|| {
            let home = env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })?;
            let exe = PathBuf::from(home)
                .join(".blood/bin")
                .join(format!("blood{}", env::consts::EXE_SUFFIX));
            exe.is_file().then_some(exe)
        });
    let Some(exe) = compiler else { return };
    let row = [Effect::Read].into_iter().collect();
    let f = Fixture::new();
    let config = PlanConfig::new(f.0.path(), None).unwrap();
    let safe = witness_plan("read");
    parse_and_verify(&config, safe.to_string().as_bytes()).unwrap();
    let flags = [
        FLAG,
        "--plan-blood-check",
        exe.to_str().unwrap(),
        "plan",
        "--check",
        "--stdin",
    ];
    let pure = json!({"version":1,"needs":[],"steps":[],"output":42});
    let module = emit_blood_module(
        &Plan::parse(pure.to_string().as_bytes()).unwrap(),
        &Default::default(),
    );
    assert!(module.contains("plan_main(branch_flag: bool) -> str {"));
    assert_eq!(
        frames(&f, &flags, &[pure])[0]["data"]["inferred_needs"],
        json!([])
    );
    let hidden = Plan::parse(safe.to_string().as_bytes()).unwrap();
    let err = verify_with_blood(&exe, &hidden, &Default::default()).unwrap_err();
    assert!(
        err.message.contains("service_wiring") && err.message.contains("plan.blood:"),
        "{err:?}"
    );
    assert!(!err.message.contains("peak_rss_bytes") && err.message.chars().count() <= 480);
    let r = frames(&f, &flags, &[safe]);
    assert_eq!(r[0]["data"]["inferred_needs"], json!(["read"]), "{r:?}");
    for tool in ["scrape", "write"] {
        let bytes = serde_json::to_vec(&witness_plan(tool)).unwrap();
        let rust = parse_and_verify(&config, &bytes).err().unwrap();
        assert_eq!(rust.code, "capability_denied");
        let e = verify_with_blood(&exe, &Plan::parse(&bytes).unwrap(), &row).unwrap_err();
        assert_eq!(e.code, "blood_check");
        assert!(e.message.contains("service_wiring"), "{e:?}");
    }
}

#[test]
fn deadline_includes_hooks_and_parallel_errors_name_the_failed_step() {
    struct SlowHook;
    impl bloody_tools::plan::PlanHooks for SlowHook {
        fn on_compiled(&mut self, _: &bloody_tools::plan::PlanManifest) {
            std::thread::sleep(std::time::Duration::from_millis(120));
        }
    }
    let f = Fixture::new();
    f.file("a", "data");
    let mut p = plan(
        json!([{"id":"batch","op":"parallel","steps":[
            call("missing","read",json!({"path":"missing"})),call("s","stat",json!({"path":"a"}))
        ]}]),
        Value::Null,
    );
    p["scope"] = json!({"paths":["missing","a"]});
    let cfg = PlanConfig::new(f.0.path(), None).unwrap();
    let verified = parse_and_verify(&cfg, p.to_string().as_bytes()).unwrap();
    let mut trace = TraceHooks::default();
    let error = execute_plan(&verified, &mut trace).unwrap_err();
    assert_eq!(error.code, "not_found");
    assert!(error.message.contains("Step missing"));
    assert_eq!(
        trace
            .finished
            .iter()
            .map(|(_, ok, _)| *ok)
            .collect::<Vec<_>>(),
        [false, true, false]
    );
    p["limits"] = json!({"timeout_ms":100});
    let verified = parse_and_verify(&cfg, p.to_string().as_bytes()).unwrap();
    assert_eq!(
        execute_plan(&verified, &mut SlowHook).unwrap_err().code,
        "timeout"
    );
}

#[test]
fn large_string_arrays_are_data_but_cannot_supply_paths() {
    let f = Fixture::new();
    let names: Vec<_> = (0..300).map(|i| format!("file{i}")).collect();
    let mut p = plan(
        json!([{"id":"names","op":"let","expr":names}]),
        json!({"$count":{"$ref":"names"}}),
    );
    let r = run(&f, &p);
    assert_eq!(r["data"]["output"], 300, "{r}");
    p["steps"].as_array_mut().unwrap().push(call(
        "inspect",
        "read",
        json!({"path":{"$ref":"names[0]"}}),
    ));
    let r = frames(&f, &[FLAG, "plan", "--check"], &[p]).remove(0);
    assert_eq!(r["error"]["code"], "denied", "{r}");
    assert!(
        r["error"]["message"]
            .as_str()
            .unwrap()
            .contains("Untrusted dynamic args.path"),
        "{r}"
    );

    let groups = vec![&names[..256]; 5];
    let p = plan(json!([]), json!({"$count":groups}));
    let r = run(&f, &p);
    assert_eq!(r["data"]["output"], 5, "{r}");
}

#[test]
fn check_bounds_folded_literals_arrays_and_path_alternatives() {
    let f = Fixture::new();
    let names: Vec<_> = (0..256).map(|i| format!("file{i}")).collect();
    let mut folded = vec![json!({"op":"let","id":"s0","expr":"x".repeat(16384)})];
    for i in 1..=3 {
        let prev = json!({"$ref":format!("s{}",i-1)});
        folded.push(json!({"op":"let","id":format!("s{i}"),"expr":{"$concat":[prev,prev]}}));
    }
    let mut paths = vec![json!({"op":"let","id":"prefix","expr":"a".repeat(4094)})];
    for i in 0..32 {
        paths.push(call(
            &format!("read{i}"),
            "read",
            json!({"path":{"$concat":[{"$ref":"prefix"},format!("{i:02}")]}}),
        ));
    }
    let set = json!({"$coalesce":names});
    for (case, p) in [
        ("folded", plan(json!(folded), Value::Null)),
        ("array", plan(json!([]), json!(vec![0; 1025]))),
        ("nodes", plan(json!([]), json!(vec![vec![0; 1024]; 4]))),
        (
            "alternatives",
            plan(json!([]), json!({"$coalesce":[set,"more"]})),
        ),
        ("total", plan(json!([]), json!(vec![set.clone(); 5]))),
        (
            "path",
            scoped("read", json!({"path":"a".repeat(4097)}), "**"),
        ),
        (
            "static paths",
            plan(
                json!([
                    call("a", "read", json!({"path":set})),
                    call("b", "read", json!({"path":"more"}))
                ]),
                Value::Null,
            ),
        ),
        ("manifest", plan(json!(paths), Value::Null)),
    ] {
        let r = frames(&f, &[FLAG, "plan", "--check", "--stdin"], &[p]).remove(0);
        assert_eq!(r["error"]["code"], "limit", "{case}: {}", r["error"]);
        assert!(r.to_string().len() < 1024, "{case}");
    }
}

#[test]
fn verification_shares_regex_limits_across_grep_and_expressions() {
    let f = Fixture::new();
    for (count, width) in [(16, 1), (2, 4096)] {
        let grep = call("g", "grep", json!({"pattern":"x","regex":true}));
        let expr = json!({"$regex_extract":["x","a".repeat(width)]});
        let mut p = plan(json!([]), json!(vec![expr; count]));
        let boundary = frames(
            &f,
            &[FLAG, "plan", "--check", "--stdin"],
            std::slice::from_ref(&p),
        )
        .remove(0);
        assert_eq!(boundary["ok"], true, "{boundary}");
        p["steps"] = json!([grep]);
        let r = frames(&f, &[FLAG, "plan", "--check", "--stdin"], &[p]).remove(0);
        assert_eq!(r["error"]["code"], "limit", "{r}");
    }
}

#[test]
fn nested_expression_copies_share_byte_and_retained_unit_limits() {
    let f = Fixture::new();
    for (seed, copies) in [(json!("x".repeat(65536)), 8), (json!(vec![0; 1024]), 32)] {
        let group = vec![json!({"$ref":"seed"}); copies];
        let p = plan(
            json!([{"op":"let","id":"seed","expr":seed},
                   {"op":"let","id":"group","expr":group}]),
            json!({"$len":[[{"$ref":"group"},{"$ref":"group"}],[{"$ref":"group"},{"$ref":"group"}]]}),
        );
        let r = run(&f, &p);
        assert_eq!(r["error"]["code"], "limit", "{r}");
        assert!(
            r["error"]["message"]
                .as_str()
                .unwrap()
                .contains("Expression"),
            "{r}"
        );
    }
}

#[test]
fn dense_values_are_bounded_across_bindings_and_loop_iterations() {
    let f = Fixture::new();
    let seed = json!({"op":"let","id":"seed","expr":vec![0;1024]});
    let group = json!({"op":"let","id":"group","expr":vec![json!({"$ref":"seed"});32]});
    let copy = |id| json!({"op":"let","id":id,"expr":{"$ref":"group"}});
    let rows = json!({"op":"for_each","id":"rows","item":"i","max_iters":4,
        "over":[1,2,3,4],"steps":[copy("row")]});
    for (steps, label) in [
        (
            json!([seed, group, copy("a"), copy("b"), copy("c")]),
            "bindings",
        ),
        (json!([seed, group, rows]), "Loop collection"),
    ] {
        let r = run(&f, &plan(steps, Value::Null));
        assert_eq!(r["error"]["code"], "limit", "{r}");
        assert!(
            r["error"]["message"].as_str().unwrap().contains(label),
            "{r}"
        );
    }
}

#[cfg(windows)]
#[test]
fn scoped_read_checks_the_long_name_of_a_short_path() {
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use windows_sys::Win32::Storage::FileSystem::GetShortPathNameW;
    let f = Fixture::new();
    let name = "secretpage.html";
    f.file(name, "private");
    let file = f.0.path().join(name);
    let full: Vec<_> = file.as_os_str().encode_wide().chain([0]).collect();
    let mut short = vec![0u16; 32768];
    // The path is NUL-terminated and the buffer length is in UTF-16 code units.
    let len = unsafe { GetShortPathNameW(full.as_ptr(), short.as_mut_ptr(), short.len() as u32) };
    assert!((1..32768).contains(&len));
    let path = PathBuf::from(std::ffi::OsString::from_wide(&short[..len as usize]));
    let alias = path.file_name().unwrap().to_str().unwrap();
    if alias.eq_ignore_ascii_case(name) {
        eprintln!("Skipping short-name check because this volume did not create an 8.3 alias");
        return;
    }
    assert!(alias.to_ascii_lowercase().ends_with(".htm"));
    let p = scoped("read", json!({"path":alias}), "*.htm");
    assert_eq!(run(&f, &p)["error"]["code"], "denied");
}

#[test]
fn scope_paths_caps_pattern_count_and_size() {
    let f = Fixture::new();
    let cfg = PlanConfig::new(f.0.path(), None).unwrap();

    let mut too_many = plan(json!([]), Value::Null);
    too_many["scope"] =
        json!({"paths": (0..65).map(|i| format!("src/file_{i}.rs")).collect::<Vec<_>>()});
    let err = parse_and_verify(&cfg, too_many.to_string().as_bytes())
        .err()
        .unwrap();
    assert_eq!(err.code, "limit");
    assert!(err.message.contains("patterns"), "{err:?}");

    let mut too_long = plan(json!([]), Value::Null);
    too_long["scope"] = json!({"paths": ["a".repeat(1025)]});
    let err = parse_and_verify(&cfg, too_long.to_string().as_bytes())
        .err()
        .unwrap();
    assert_eq!(err.code, "limit");
    assert!(err.message.contains("pattern"), "{err:?}");

    let mut boundary = plan(json!([]), Value::Null);
    boundary["scope"] = json!({"paths": ["a".repeat(1024)]});
    assert!(parse_and_verify(&cfg, boundary.to_string().as_bytes()).is_ok());
}
