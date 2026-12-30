//! A tool server for these tests. `--peer NAME [MODE ...]` picks its name and behavior.
use serde_json::{Value, json};
use std::io::{self, BufRead, Write};

/// Records an event in the folder where Brisk started the server.
pub fn event(text: &str) {
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open("events")
        .unwrap()
        .write_all(format!("{text}\n").as_bytes())
        .unwrap();
}

pub fn run() {
    let mut args = std::env::args().skip(2);
    let name = args.next().unwrap();
    let modes: Vec<String> = args.collect();
    let has = |mode: &str| modes.iter().any(|m| m == mode);
    event(&format!("start {name}"));
    if has("dead") {
        std::process::exit(1);
    }
    for input in io::stdin().lock().lines() {
        let message: Value = serde_json::from_str(&input.unwrap()).unwrap();
        let Some(id) = message.get("id") else {
            continue;
        };
        let result = match message["method"].as_str().unwrap() {
            "initialize" => json!({"protocolVersion":"2025-06-18","capabilities":{"tools":{}},
                "serverInfo":{"name":name,"version":"1"}}),
            "tools/list" => json!({"tools":[{"name":"echo","description":"Echo the input",
                "inputSchema":{"type":"object"},"annotations":{"readOnlyHint":true}}]}),
            "tools/call" => {
                event(&format!("call {name}"));
                json!({"content":[{"type":"text","text":name}]})
            }
            _ => {
                println!(
                    "{}",
                    json!({"jsonrpc":"2.0","id":id,"error":{"code":-32601,"message":"no"}})
                );
                continue;
            }
        };
        println!("{}", json!({"jsonrpc":"2.0","id":id,"result":result}));
    }
}
