use super::{Fixture, event, frames, trace};
use serde_json::{Value, json};
use std::{
    fs,
    io::{self, BufRead},
};

pub(super) fn peer() {
    let mode = fs::read_to_string("mode").unwrap_or_default();
    if mode == "warm" {
        event("start");
    }
    for input in io::stdin().lock().lines() {
        let frame: Value = serde_json::from_str(&input.unwrap()).unwrap();
        let id = &frame["id"];
        let result = match frame["method"].as_str().unwrap() {
            "initialize" => {
                json!({"protocolVersion":"2024-11-05","serverInfo":{"name":"t3-tool-gateway"},"capabilities":{"tools":{}}})
            }
            "notifications/initialized" => continue,
            "tools/list" => json!({"tools":[
                {"name":"tool_search","inputSchema":{"type":"object","properties":{"category":{"enum":["a","b"]}}}},
                {"name":"tool_describe","inputSchema":{"type":"object"}},
                {"name":"tool_call","inputSchema":{"type":"object"}}
            ]}),
            "tools/call" => {
                let name = frame["params"]["name"].as_str().unwrap();
                event(name);
                let args = &frame["params"]["arguments"];
                let mut failed = false;
                let payload = match name {
                    "tool_search" => {
                        let range = if mode == "overflow" {
                            0..25
                        } else {
                            match args["category"].as_str() {
                                Some("a") => 0..20,
                                Some("b") => 20..27,
                                _ => 0..25,
                            }
                        };
                        let hits: Vec<_> = range
                            .map(|i| json!({"id":format!("pack.action{i}")}))
                            .collect();
                        json!({"hits":hits})
                    }
                    "tool_describe" => {
                        json!({"id":args["toolId"],"risk":if mode=="changed"{"write"}else{"read-only"},
                        "packId":if mode=="pack"{"other"}else{"test"},
                        "requiresPermissions":if mode=="permission"{vec!["screen"]}else{vec![]},
                        "approvalHint":if mode=="denied"{"Blocked"}else{"Dynamic policy"},
                        "summary":"Look up a local value","inputSchema":{"type":"object"}})
                    }
                    "tool_call" => {
                        assert_eq!(args["reason"], "testing");
                        assert_eq!(args["toolId"], "pack.action26");
                        failed = mode == "denied";
                        json!({"accepted":!failed})
                    }
                    _ => panic!(),
                };
                json!({"content":[{"type":"text","text":payload.to_string()}],"isError":failed})
            }
            _ => panic!(),
        };
        println!("{}", json!({"jsonrpc":"2.0","id":id,"result":result}));
    }
}

fn call(f: &Fixture, tool: &str, args: Value) -> Value {
    let request = json!({"tool":tool,"args":args});
    let r = f.run(
        &[
            "call",
            "--catalog",
            "catalog.json",
            "--trust-workspace-programs",
        ],
        request.to_string().as_bytes(),
    );
    serde_json::from_slice(&r.stdout).unwrap()
}

fn mcp(f: &Fixture, full: bool, tool: &str, args: Value) -> Vec<Value> {
    let cmds = [
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25"}}),
        json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
        json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}),
        json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":tool,"arguments":args}}),
    ];
    let stdin = cmds
        .iter()
        .map(Value::to_string)
        .collect::<Vec<_>>()
        .join("\n");
    let mut args = vec![
        "mcp",
        "--catalog",
        "catalog.json",
        "--trust-workspace-programs",
    ];
    if full {
        args.push("--full")
    }
    frames(&f.run(&args, stdin.as_bytes()).stdout)
}

pub(super) fn test() {
    let f = Fixture::new();
    f.file("work/x", "x");
    let manifest = json!({"version":1,"servers":{"gw":{
        "server_name":"t3-tool-gateway","command":std::env::current_exe().unwrap(),"cwd":f.0.path(),
        "args":["--gateway"],"cache_gateway":true,"allow":["tool_search","tool_describe","tool_call"]
    }}});
    f.file("servers.json", manifest.to_string());
    assert_eq!(
        f.value(&["index", "servers.json", "catalog.json"])["indexed"],
        30
    );
    assert_eq!(
        trace(&f).lines().filter(|s| *s == "tool_describe").count(),
        27
    );
    f.file("events", "");
    let action = "gw__pack.action26";
    let detail = f.run(
        &["--catalog", "catalog.json", "help", action, "--json"],
        b"",
    );
    let detail: Value = serde_json::from_slice(&detail.stdout).unwrap();
    assert_eq!(detail["requiresPermissions"], json!([]));
    assert_eq!(detail["via"], action);
    assert!(detail["arguments"].get("toolId").is_none());
    let found = mcp(&f, false, "bloody_tools_help", json!({"name":action}));
    let info: Value =
        serde_json::from_str(found[2]["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(info["via"], "gw__tool_call");
    assert_eq!(info["arguments"]["toolId"], "pack.action26");
    assert_eq!(
        info["inputSchema"]["properties"]["toolId"]["enum"][0],
        "pack.action26"
    );
    assert_eq!(found[1]["result"]["tools"].as_array().unwrap().len(), 5);
    assert_eq!(
        call(&f, action, json!({"args":{}}))["error"]["code"],
        "invalid_argument"
    );
    assert_eq!(
        call(
            &f,
            action,
            json!({"args":{},"reason":"testing","toolId":"other"})
        )["error"]["code"],
        "invalid_argument"
    );
    assert_eq!(trace(&f), "");
    let args = json!({"args":{},"reason":"testing"});
    let full = mcp(&f, true, action, args.clone());
    assert!(
        full[1]["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["name"] == action)
    );
    assert_eq!(full[2]["result"]["isError"], false);
    assert_eq!(trace(&f), "tool_describe\ntool_call\n");
    for mode in ["changed", "pack", "permission"] {
        f.file("mode", mode);
        f.file("events", "");
        assert_eq!(
            call(&f, action, args.clone())["error"]["code"],
            "catalog_changed",
            "{mode}"
        );
        assert_eq!(trace(&f), "tool_describe\n");
    }
    f.file("mode", "denied");
    let denied = mcp(
        &f,
        false,
        "gw__tool_call",
        json!({"args":{},"toolId":"pack.action26","reason":"testing"}),
    );
    assert_eq!(denied[2]["result"]["isError"], true);
    let unknown = call(
        &f,
        "gw__tool_call",
        json!({"args":{},"toolId":"new.action","reason":"testing"}),
    );
    assert_eq!(unknown["error"]["code"], "catalog_changed");
    f.file("mode", "overflow");
    assert_eq!(
        f.value(&["index", "servers.json", "overflow.json"])["error"]["code"],
        "limit"
    );
    assert!(!f.0.path().join("overflow.json").exists());

    let catalog = fs::read(f.0.path().join("catalog.json")).unwrap();
    let mut v: Value = serde_json::from_slice(&catalog).unwrap();
    v["servers"]["gw"]["args"] = json!(["--gateway", f.0.path().join("work/x")]);
    f.file("isolated.json", v.to_string());
    assert_eq!(
        f.value(&[
            "--root",
            "work",
            "rpc",
            "--catalog",
            "isolated.json",
            "--allow-write"
        ])["error"]["code"],
        "denied"
    );
    assert!(
        f.run(
            &[
                "--root",
                "work",
                "rpc",
                "--catalog",
                "catalog.json",
                "--allow-write"
            ],
            b""
        )
        .status
        .success()
    );
}
