//! Tests for changing settings files and undoing it.
use crate::sandbox::Sandbox;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    env, fs,
    io::Write,
    path::Path,
    process::{Command, Stdio},
};

fn peer_exe() -> String {
    env::current_exe().unwrap().to_str().unwrap().to_owned()
}

fn brisk_exe() -> String {
    env::var("BRISK_TEST_BIN").unwrap_or_else(|_| env!("CARGO_BIN_EXE_brisk").into())
}

fn peer(name: &str, modes: &[&str]) -> Value {
    let mut args = vec!["--peer".to_owned(), name.to_owned()];
    args.extend(modes.iter().map(|m| (*m).to_owned()));
    json!({"command": peer_exe(), "args": args})
}

fn hash_hex(text: &str) -> String {
    Sha256::digest(text.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn write_claude(sandbox: &Sandbox, value: &Value) {
    fs::write(sandbox.path("claude/.claude.json"), value.to_string()).unwrap();
}

fn write_codex(sandbox: &Sandbox, text: &str) {
    fs::write(sandbox.path("codex/config.toml"), text).unwrap();
}

fn claude(sandbox: &Sandbox) -> Value {
    serde_json::from_slice(&fs::read(sandbox.path("claude/.claude.json")).unwrap()).unwrap()
}

fn codex(sandbox: &Sandbox) -> toml::Value {
    toml::from_str(&fs::read_to_string(sandbox.path("codex/config.toml")).unwrap()).unwrap()
}

fn snapshot(sandbox: &Sandbox) -> (Vec<u8>, Vec<u8>) {
    (
        fs::read(sandbox.path("claude/.claude.json")).unwrap(),
        fs::read(sandbox.path("codex/config.toml")).unwrap(),
    )
}

fn switch_yes(sandbox: &Sandbox, extra: &[&str]) -> (std::process::Output, Value) {
    let output = sandbox.run(&[&["switch", "--yes", "--json"][..], extra].concat(), "");
    let value: Value = serde_json::from_slice(&output.stdout).unwrap_or_else(|_| {
        panic!(
            "switch --yes --json: {:?}",
            String::from_utf8_lossy(&output.stdout)
        )
    });
    (output, value)
}

fn place<'a>(report: &'a Value, client: &str, where_: &str) -> &'a Value {
    report["places"]
        .as_array()
        .unwrap()
        .iter()
        .find(|place| place["client"] == client && place["where"] == where_)
        .unwrap_or_else(|| panic!("missing {client} {where_} in {report}"))
}

fn moved_names(place: &Value) -> Vec<String> {
    place["move"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|v| v.as_str().map(str::to_owned))
        .collect()
}

fn stayed(place: &Value, name: &str) -> Option<String> {
    place["stay"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["name"] == name)
        .and_then(|row| row["reason"].as_str().map(str::to_owned))
}

fn events(sandbox: &Sandbox) -> String {
    fs::read_to_string(sandbox.path("work/events")).unwrap_or_default()
}

fn keys(servers: &serde_json::Map<String, Value>) -> Vec<String> {
    servers.keys().cloned().collect()
}

fn entry_args(entry: &Value) -> Vec<String> {
    match entry {
        Value::Object(map) => map
            .get("args")
            .and_then(Value::as_array)
            .map(|args| {
                args.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default(),
        _ => Vec::new(),
    }
}

/// Starts the exact command of a settings entry and calls the named tools.
fn call_entry(command: &str, args: &[String], env: &[(String, String)], root: &Path, tools: &[&str]) {
    let mut child = Command::new(command);
    child
        .args(args)
        .current_dir(root)
        .envs(env.iter().map(|(k, v)| (k.as_str(), v.as_str())))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut child = child.spawn().unwrap();
    let mut input = String::new();
    input.push_str(
        &json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"switch-test","version":"1"}}})
            .to_string(),
    );
    input.push('\n');
    input.push_str(&json!({"jsonrpc":"2.0","method":"notifications/initialized"}).to_string());
    input.push('\n');
    input.push_str(&json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}).to_string());
    input.push('\n');
    for (index, name) in tools.iter().enumerate() {
        input.push_str(
            &json!({"jsonrpc":"2.0","id":3 + index as i64,"method":"tools/call",
                "params":{"name": name, "arguments":{"text":"hi"}}})
            .to_string(),
        );
        input.push('\n');
    }
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.as_bytes())
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success(), "{output:?}");
    let messages: Vec<Value> = String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect();
    let listed = messages
        .iter()
        .find(|m| m["id"] == 2)
        .and_then(|m| m["result"]["tools"].as_array())
        .unwrap_or_else(|| panic!("no tools list: {messages:?}"));
    for name in tools {
        assert!(
            listed.iter().any(|tool| tool["name"] == *name),
            "missing {name} in {listed:?}"
        );
    }
    for (index, _) in tools.iter().enumerate() {
        let id = 3 + index as i64;
        let answer = messages
            .iter()
            .find(|m| m["id"] == id)
            .unwrap_or_else(|| panic!("no answer {id}: {messages:?}"));
        assert!(answer.get("error").is_none(), "{answer}");
    }
}

fn entry_env(entry: &Value) -> Vec<(String, String)> {
    entry["env"]
        .as_object()
        .map(|env| {
            env.iter()
                .filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_owned())))
                .collect()
        })
        .unwrap_or_default()
}

fn codex_entry(doc: &toml::Value) -> (String, Vec<String>, Vec<(String, String)>) {
    let entry = &doc["mcp_servers"]["brisk"];
    let command = entry["command"].as_str().unwrap().to_owned();
    let args = entry["args"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|v| v.as_str().map(str::to_owned))
        .collect();
    let env = entry["env"]
        .as_table()
        .map(|table| {
            table
                .iter()
                .filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_owned())))
                .collect()
        })
        .unwrap_or_default();
    (command, args, env)
}

fn one_yes_moves_and_undo_restores_bytes() {
    let sandbox = Sandbox::new();
    let root = sandbox.path("work");
    let mut github = peer("github", &["keys"]);
    github["env"] = json!({"API_KEY": "SENTINEL-github"});
    let mut local = peer("local", &["keys"]);
    local["env"] = json!({"API_KEY": "SENTINEL-local"});
    write_claude(
        &sandbox,
        &json!({
            "mcpServers": {"github": github, "web": {"url": "https://example.invalid"}},
            "projects": {root.to_str().unwrap(): {"mcpServers": {"local": local}}},
            "numStartups": 1
        }),
    );
    write_codex(
        &sandbox,
        &format!(
            "[mcp_servers.docs]\ncommand = {}\nargs = [\"--peer\", \"docs\", \"keys\"]\nenv = {{ API_KEY = \"SENTINEL-docs\" }}\n",
            json!(peer_exe())
        ),
    );
    let before = snapshot(&sandbox);
    let (out, report) = switch_yes(&sandbox, &[]);
    assert_eq!(out.status.code(), Some(0), "{report}");
    assert_eq!(report["ok"], true, "{report}");
    assert_eq!(report["changed"], true, "{report}");
    assert_eq!(report["undo"]["command"], "brisk switch --undo", "{report}");
    let folder = report["undo"]["private_copy"].as_str().unwrap();
    assert!(Path::new(folder).is_dir(), "{folder}");
    let user = place(&report, "Claude Code", "all projects");
    assert_eq!(moved_names(user), vec!["github".to_owned()], "{user}");
    assert_eq!(stayed(user, "web").as_deref(), Some("it is a web server, and Brisk runs programs on this computer only"), "{user}");
    let project = place(&report, "Claude Code", "this project");
    assert_eq!(moved_names(project), vec!["local".to_owned()], "{project}");
    let codex_place = place(&report, "Codex", "all projects");
    assert_eq!(moved_names(codex_place), vec!["docs".to_owned()], "{codex_place}");

    let after = claude(&sandbox);
    assert_eq!(
        keys(after["mcpServers"].as_object().unwrap()),
        vec!["brisk", "web"]
    );
    assert_eq!(
        keys(
            after["projects"][root.to_str().unwrap()]["mcpServers"]
                .as_object()
                .unwrap()
        ),
        vec!["brisk-project"]
    );
    let after_codex = codex(&sandbox);
    assert_eq!(
        after_codex["mcp_servers"]
            .as_table()
            .unwrap()
            .keys()
            .cloned()
            .collect::<Vec<_>>(),
        vec!["brisk"]
    );

    let user_entry = after["mcpServers"]["brisk"].clone();
    let project_entry =
        after["projects"][root.to_str().unwrap()]["mcpServers"]["brisk-project"].clone();
    if after["mcpServers"]["brisk"]["command"].is_string() {
        call_entry(
            user_entry["command"].as_str().unwrap(),
            &entry_args(&user_entry),
            &entry_env(&user_entry),
            &root,
            &["github__echo"],
        );
        call_entry(
            project_entry["command"].as_str().unwrap(),
            &entry_args(&project_entry),
            &entry_env(&project_entry),
            &root,
            &["local__echo"],
        );
    }
    let (command, args, env) = codex_entry(&after_codex);
    call_entry(&command, &args, &env, &root, &["docs__echo"]);

    let log = events(&sandbox);
    let mut blocks: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut current = String::new();
    for line in log.lines() {
        if let Some(name) = line.strip_prefix("start ") {
            current = name.to_owned();
        } else if !current.is_empty() {
            blocks
                .entry(current.clone())
                .or_default()
                .push(line.to_owned());
        }
    }
    for (name, key) in [
        ("github", "SENTINEL-github"),
        ("local", "SENTINEL-local"),
        ("docs", "SENTINEL-docs"),
    ] {
        let lines = blocks.get(name).unwrap_or_else(|| panic!("{name}: {log}"));
        let expected = format!("env API_KEY {}", hash_hex(key));
        assert!(lines.iter().any(|l| l == &expected), "{name}: {log}");
        for other in ["SENTINEL-github", "SENTINEL-local", "SENTINEL-docs"] {
            if other != key {
                assert!(
                    !lines.iter().any(|l| l.contains(&hash_hex(other))),
                    "{name}: {log}"
                );
            }
        }
    }

    let undo = sandbox.run(&["switch", "--undo", "--json"], "");
    let undone: Value = serde_json::from_slice(&undo.stdout).unwrap();
    assert!(undo.status.success(), "{undone}");
    assert_eq!(undone["ok"], true, "{undone}");
    assert_eq!(undone["changed"], true, "{undone}");
    assert_eq!(undone["exact"], true, "{undone}");
    let restored: Vec<&str> = undone["restored"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect();
    for name in ["github", "local", "docs"] {
        assert!(restored.contains(&name), "{undone}");
    }
    assert_eq!(snapshot(&sandbox), before);
}

pub fn run() {
    one_yes_moves_and_undo_restores_bytes();
    without_yes_nothing_is_written();
    a_deny_rule_for_one_tool_keeps_the_server();
    an_allow_rule_is_reported();
    settings_that_change_while_servers_start();
}

fn without_yes_nothing_is_written() {
    let sandbox = Sandbox::new();
    write_claude(
        &sandbox,
        &json!({"mcpServers": {"github": peer("github", &[]), "web": {"url": "https://example.invalid"}}}),
    );
    write_codex(
        &sandbox,
        &format!("[mcp_servers.docs]\ncommand = {}\n", json!(peer_exe())),
    );
    let before = snapshot(&sandbox);
    let output = sandbox.run(&["switch", "--json"], "");
    assert!(output.status.success(), "{output:?}");
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["ok"], true, "{report}");
    assert_eq!(report["changed"], false, "{report}");
    assert_eq!(report["undo"], Value::Null, "{report}");
    assert_eq!(snapshot(&sandbox), before);
    assert!(!sandbox.path("Brisk").exists(), "output folder written");
    let text = sandbox.run(&["switch"], "y\n");
    assert!(text.status.success(), "{text:?}");
    assert_eq!(snapshot(&sandbox), before);
    assert!(!sandbox.path("Brisk").exists(), "output folder written");
    assert!(!sandbox.path("work/events").exists(), "a server started");
}

fn rule_keeps_server(label: &str, rules: Value, reason: &str, other_moves: bool) {
    let sandbox = Sandbox::new();
    let settings = json!({"mcpServers": {
        "github": peer("github", &["delete"]),
        "other": peer("other", &[])
    }});
    write_claude(&sandbox, &settings);
    fs::write(sandbox.path("claude/settings.json"), rules.to_string()).unwrap();
    let (out, report) = switch_yes(&sandbox, &[]);
    assert_eq!(out.status.code(), Some(0), "{label}: {report}");
    let user = place(&report, "Claude Code", "all projects");
    let why = stayed(user, "github").unwrap_or_else(|| panic!("{label}: {report}"));
    assert!(why.contains(reason), "{label}: {why}");
    let after = claude(&sandbox);
    assert!(after["mcpServers"]["github"].is_object(), "{label}: {after}");
    if other_moves {
        assert!(moved_names(user).contains(&"other".to_owned()), "{label}: {report}");
        assert!(after["mcpServers"]["other"].is_null(), "{label}: {after}");
        assert!(after["mcpServers"]["brisk"].is_object(), "{label}: {after}");
    } else {
        assert!(!moved_names(user).contains(&"other".to_owned()), "{label}: {report}");
        assert!(after["mcpServers"]["other"].is_object(), "{label}: {after}");
    }
}

fn a_deny_rule_for_one_tool_keeps_the_server() {
    rule_keeps_server(
        "deny",
        json!({"permissions": {"deny": ["mcp__github__delete_repo"]}}),
        "deny rule",
        true,
    );
    rule_keeps_server(
        "ask",
        json!({"permissions": {"ask": ["mcp__github__*"]}}),
        "ask rule",
        true,
    );
    rule_keeps_server(
        "hook",
        json!({"hooks": {"PreToolUse": [{
            "matcher": "mcp__github__delete_repo",
            "hooks": [{"type": "command", "command": "true"}]
        }]}}),
        "hook in settings.json",
        true,
    );
    rule_keeps_server(
        "allow brisk",
        json!({"permissions": {"allow": ["mcp__brisk"]}}),
        "allow rule",
        false,
    );
}

fn an_allow_rule_is_reported() {
    let sandbox = Sandbox::new();
    write_claude(
        &sandbox,
        &json!({"mcpServers": {"github": peer("github", &[])}}),
    );
    fs::write(
        sandbox.path("claude/settings.json"),
        json!({"permissions": {"allow": ["mcp__github__*"]}}).to_string(),
    )
    .unwrap();
    let output = sandbox.run(&["switch", "--yes"], "");
    assert!(output.status.success(), "{output:?}");
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(
        text.contains("Claude Code will ask again before it uses github."),
        "{text}"
    );
    let after = claude(&sandbox);
    assert!(after["mcpServers"]["github"].is_null(), "{after}");
    assert!(after["mcpServers"]["brisk"].is_object(), "{after}");
}

fn settings_that_change_while_servers_start() {
    let sandbox = Sandbox::new();
    write_claude(
        &sandbox,
        &json!({
            "mcpServers": {"github": peer("github", &["save"])},
            "numStartups": 1
        }),
    );
    let (out, report) = switch_yes(&sandbox, &[]);
    assert_eq!(out.status.code(), Some(0), "{report}");
    assert_eq!(report["changed"], true, "{report}");
    let after = claude(&sandbox);
    assert_eq!(after["numStartups"], 2, "{after}");
    assert_eq!(
        keys(after["mcpServers"].as_object().unwrap()),
        vec!["brisk"]
    );

    let sandbox = Sandbox::new();
    write_claude(
        &sandbox,
        &json!({"mcpServers": {"github": peer("github", &["change:github"])}}),
    );
    let (out, report) = switch_yes(&sandbox, &[]);
    assert_eq!(out.status.code(), Some(2), "{report}");
    assert_eq!(report["ok"], false, "{report}");
    let after = claude(&sandbox);
    assert!(after["mcpServers"]["github"].is_object(), "{after}");
    assert_eq!(after["mcpServers"]["github"]["env"]["TOUCH"], "1", "{after}");
    assert!(after["mcpServers"]["brisk"].is_null(), "{after}");
    if let Ok(entries) = fs::read_dir(sandbox.path("Brisk")) {
        for entry in entries {
            let name = entry.unwrap().file_name().to_string_lossy().to_string();
            assert!(!name.starts_with("manifest-"), "{name}");
            assert!(!name.starts_with("catalog-"), "{name}");
        }
    }
}
