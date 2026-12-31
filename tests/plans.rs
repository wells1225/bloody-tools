mod support;
use bloody_tools::plan::{
    Effect, Plan, PlanConfig, TraceHooks,
    blood_witness::{emit_blood_module, verify_with_blood},
    execute_plan, parse_and_verify,
};
use serde_json::{Value, json};
use std::{env, fs, path::PathBuf};
use support::Fixture;

const FLAG: &str = "--experimental-plans";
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
        ("ls", json!({}), json!(["*"])),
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
