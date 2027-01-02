use bloody_tools::plan::{
    Plan, PlanConfig, TraceHooks, blood_witness::verify_with_blood, check_only, execute_plan,
    parse_and_verify,
};
use serde_json::json;
use std::{env, fs, path::PathBuf};

fn main() {
    let args: Vec<_> = env::args_os().skip(1).collect();
    let compiler = match args.as_slice() {
        [] => None,
        [flag, path] if flag == "--blood-compiler" => Some(PathBuf::from(path)),
        _ => panic!("usage: plan_spike [--blood-compiler PATH]"),
    };
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let neighbor = format!("{} NEXT", "x".repeat(400));
    fs::write(root.join("faults.txt"), format!("F.7\n{neighbor}\n")).unwrap();
    fs::write(root.join("press.log"), "first\nlast\n \n\n").unwrap();
    fs::write(root.join("injected"), "press.log").unwrap();
    let config = PlanConfig::new(root, compiler.as_deref()).unwrap();
    let next = json!({"$add":[{"$ref":"fault.data[0].line"},1]});
    let safe = json!({"version":1,"needs":["read"],"scope":{"paths":["faults.txt","press.log"]},
        "steps":[
            {"id":"batch","op":"parallel","steps":[
                {"op":"call","id":"tail","tool":"read","args":{"path":"press.log"}},
                {"op":"call","id":"fault","tool":"grep","args":{"pattern":"F.7","path":"faults.txt","context":1}},
                {"op":"call","id":"digest","tool":"hash","args":{"path":"press.log"}}
            ]},
            {"op":"if","id":"clipped","cond":{"$eq":[{"$ref":"fault.data[0].context_clipped"},true]},
             "then":[{"op":"call","id":"after","tool":"read","args":{"path":"faults.txt","start":next,"end":next}}]}
        ],
        "output":{"last":{"$last":{"$nonblank_lines":{"$ref":"tail.data.text"}}},
           "next":{"$regex_extract":[{"$coalesce":[{"$ref":"after.data.text"},{"$ref":"fault.data[0].after[0]"}]},"(NEXT)"]},
           "digest":{"$ref":"digest.data"}}});
    let verified = parse_and_verify(&config, safe.to_string().as_bytes()).unwrap();
    println!("manifest {}", json!(check_only(&verified)));
    let mut hooks = TraceHooks::default();
    let reply = execute_plan(&verified, &mut hooks).unwrap();
    assert_eq!(reply.stats.tool_calls, 4);
    assert_eq!(reply.output["last"], "last");
    assert_eq!(reply.output["next"], "NEXT");
    assert!(reply.output["digest"].is_string());
    println!("{}", json!(reply));

    let net =
        json!({"op":"call","id":"net","tool":"scrape","args":{"url":"https://example.invalid/"}});
    let write = json!({"op":"call","id":"write","tool":"write","args":{"path":"sentinel","content":"bad","apply":true}});
    for (label, step, code) in [
        (
            "hidden net",
            json!({"id":"hidden","op":"if","cond":false,"then":[net]}),
            "capability_denied",
        ),
        ("write", write, "capability_denied"),
        (
            "traversal",
            json!({"id":"escape","op":"call","tool":"read","args":{"path":"../outside"}}),
            "denied",
        ),
        (
            "injection",
            json!({"id":"smuggle","op":"call","tool":"read","args":{"path":{"$ref":"source.data.text"}}}),
            "denied",
        ),
    ] {
        let bad = json!({"version":1,"needs":["read"],"steps":[
            {"id":"source","op":"call","tool":"read","args":{"path":"injected"}},step],"output":null});
        let bytes = serde_json::to_vec(&bad).unwrap();
        let mut hooks = TraceHooks::default();
        let err = parse_and_verify(&config, &bytes)
            .and_then(|p| execute_plan(&p, &mut hooks))
            .unwrap_err();
        assert_eq!(err.code, code);
        assert!(hooks.manifest.is_none() && hooks.started.is_empty());
        assert!(!root.join("sentinel").exists());
        println!("{label}: {} (0 steps)", err.message);
        if let Some(exe) = compiler.as_deref()
            && code == "capability_denied"
        {
            let plan = Plan::parse(&bytes).unwrap();
            let err =
                verify_with_blood(exe, &plan, &plan.needs.iter().cloned().collect()).unwrap_err();
            assert!(err.message.contains("service_wiring"), "{err:?}");
            println!("Blood: service_wiring");
        }
    }
}
