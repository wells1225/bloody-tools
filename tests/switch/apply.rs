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
fn call_entry(
    command: &str,
    args: &[String],
    env: &[(String, String)],
    root: &Path,
    tools: &[&str],
) {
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
    let entry = &doc["mcp_servers"]["bloody-tools"];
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
    let command = report["undo"]["command"].as_str().unwrap();
    assert!(command.ends_with(" switch --undo"), "{command}");
    let folder = report["undo"]["private_copy"].as_str().unwrap();
    assert!(Path::new(folder).is_dir(), "{folder}");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        for path in [Path::new(folder), Path::new(folder).parent().unwrap()] {
            let mode = fs::metadata(path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o700, "{}", path.display());
        }
    }
    let user = place(&report, "Claude Code", "all projects");
    assert_eq!(moved_names(user), vec!["github".to_owned()], "{user}");
    assert_eq!(
        stayed(user, "web").as_deref(),
        Some("it is a web server, and Bloody Tools runs programs on this computer only"),
        "{user}"
    );
    let project = place(&report, "Claude Code", "this project");
    assert_eq!(moved_names(project), vec!["local".to_owned()], "{project}");
    let codex_place = place(&report, "Codex", "all projects");
    assert_eq!(
        moved_names(codex_place),
        vec!["docs".to_owned()],
        "{codex_place}"
    );

    let after = claude(&sandbox);
    assert_eq!(
        keys(after["mcpServers"].as_object().unwrap()),
        vec!["bloody-tools", "web"]
    );
    assert_eq!(
        keys(
            after["projects"][root.to_str().unwrap()]["mcpServers"]
                .as_object()
                .unwrap()
        ),
        vec!["bloody-tools-project"]
    );
    let after_codex = codex(&sandbox);
    assert_eq!(
        after_codex["mcp_servers"]
            .as_table()
            .unwrap()
            .keys()
            .cloned()
            .collect::<Vec<_>>(),
        vec!["bloody-tools"]
    );

    let user_entry = after["mcpServers"]["bloody-tools"].clone();
    let project_entry =
        after["projects"][root.to_str().unwrap()]["mcpServers"]["bloody-tools-project"].clone();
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
    partial_codex_switch_preserves_root_settings_after_dotted_keys();
    without_yes_nothing_is_written();
    a_deny_rule_for_one_tool_keeps_the_server();
    markdown_hooks_are_checked_before_moving_a_server();
    unrelated_agent_tools_allow_both_servers_to_move();
    an_allow_rule_is_reported();
    settings_that_change_while_servers_start();
    one_client_fails_the_other_is_put_back();
    a_later_server_joins();
    a_server_whose_program_is_in_the_workspace_stays();
    servers_in_one_bloody_tools_get_only_their_own_key();
    codex_keeps_an_earlier_key_out_of_env_vars();
    a_new_key_does_not_replace_one_from_the_shell();
    a_codex_hook_pattern_keeps_the_server();
    undo_reports_uneditable_dotted_keys();
    undo_reports_malformed_claude_project();
    undo_only_changes_the_settings_in_use();
    undo_refuses_a_damaged_private_copy();
    plain_text_says_what_to_do_next();
    an_unfinished_switch_is_found_first();
    undo_without_a_switch();
    undo_finds_another_folder();
    keys_only_where_they_belong();
    help_points_to_switch();
}

fn partial_codex_switch_preserves_root_settings_after_dotted_keys() {
    for mode in [
        "mcp_servers.b.args = [\"--peer\", \"b\", \"dead\"]",
        "mcp_servers.b.enabled = false",
    ] {
        let sandbox = Sandbox::new();
        let exe = json!(peer_exe());
        let kept =
            format!("mcp_servers.b.command = {exe}\n{mode}\n# Keep my model\nmodel = \"gpt-5\"\n");
        let before = format!(
            "mcp_servers.a.command = {exe}\nmcp_servers.a.args = [\"--peer\", \"a\"]\n{kept}"
        );
        write_codex(&sandbox, &before);
        let (out, report) = switch_yes(&sandbox, &[]);
        assert!(out.status.success(), "{report}");
        let row = place(&report, "Codex", "all projects");
        assert_eq!(moved_names(row), ["a"], "{row}");
        assert!(stayed(row, "b").is_some(), "{row}");
        let settings = codex(&sandbox);
        assert_eq!(settings["model"].as_str(), Some("gpt-5"));
        assert!(settings["mcp_servers"]["bloody-tools"]["command"].is_str());
        let path = sandbox.path("codex/config.toml");
        assert!(fs::read_to_string(&path).unwrap().starts_with(&kept));
        let undo = sandbox.run(&["switch", "--undo", "--json"], "");
        assert!(undo.status.success());
        assert_eq!(fs::read_to_string(path).unwrap(), before);
    }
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
    assert!(!sandbox.out().exists(), "output folder written");
    let text = sandbox.run(&["switch"], "y\n");
    assert!(text.status.success(), "{text:?}");
    assert_eq!(snapshot(&sandbox), before);
    assert!(!sandbox.out().exists(), "output folder written");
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
    assert!(
        after["mcpServers"]["github"].is_object(),
        "{label}: {after}"
    );
    if other_moves {
        assert!(
            moved_names(user).contains(&"other".to_owned()),
            "{label}: {report}"
        );
        assert!(after["mcpServers"]["other"].is_null(), "{label}: {after}");
        assert!(
            after["mcpServers"]["bloody-tools"].is_object(),
            "{label}: {after}"
        );
    } else {
        assert!(
            !moved_names(user).contains(&"other".to_owned()),
            "{label}: {report}"
        );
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
        "allow bloody-tools",
        json!({"permissions": {"allow": ["mcp__bloody-tools"]}}),
        "allow rule",
        false,
    );
    rule_keeps_server(
        "deny specifier",
        json!({"permissions": {"deny": ["mcp__g*__delete_repo(*)"]}}),
        "deny rule",
        true,
    );
    rule_keeps_server(
        "allow bloody-tools specifier",
        json!({"permissions": {"allow": ["mcp__bloody-tools__*(*)"]}}),
        "allow rule",
        false,
    );
}

fn markdown_hooks_are_checked_before_moving_a_server() {
    for (file, pattern, moves) in [
        ("agents/deploy.md", "mcp__.*", true),
        ("commands/run.md", "mcp__(?!bloody-tools).*", false),
        ("skills/review/SKILL.md", r"mcp__git\\w+__.*", false),
    ] {
        let sandbox = Sandbox::new();
        let settings = json!({"mcpServers": {"github": peer("github", &["delete"])}});
        write_claude(&sandbox, &settings);
        let path = sandbox.path("claude").join(file);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(
            path,
            format!("---\nhooks:\n  PreToolUse:\n    - matcher: \"{pattern}\"\n---\n"),
        )
        .unwrap();
        let (out, report) = switch_yes(&sandbox, &[]);
        assert!(out.status.success(), "{pattern}: {report}");
        let user = place(&report, "Claude Code", "all projects");
        assert_eq!(report["changed"], moves, "{pattern}: {user}");
        if moves {
            assert_eq!(moved_names(user), ["github"]);
        } else {
            assert!(stayed(user, "github").is_some_and(|why| why.contains(file)));
            assert_eq!(claude(&sandbox), settings);
        }
    }
}

fn unrelated_agent_tools_allow_both_servers_to_move() {
    for line in [
        "tools: [Read, mcp__chrome-devtools__click]",
        "allowed-tools: Bash(*), mcp__linear__list",
        "allowed-tools: Read(**/*.md), mcp__linear__list",
        "description: >\n  Search issues (see mcp__linear__list).",
        "description: |\n  Search (mcp__linear__list, mcp__linear__get)",
        "allowed-tools: mcp__linear__list(*)",
    ] {
        let sandbox = Sandbox::new();
        let settings = json!({"mcpServers": {
            "github": peer("github", &["delete"]),
            "files": peer("files", &[])
        }});
        write_claude(&sandbox, &settings);
        let agents = sandbox.path("claude/agents");
        fs::create_dir_all(&agents).unwrap();
        fs::write(agents.join("browser.md"), format!("---\n{line}\n---\n")).unwrap();
        let (out, report) = switch_yes(&sandbox, &[]);
        assert!(out.status.success(), "{line}: {report}");
        let user = place(&report, "Claude Code", "all projects");
        let mut moved = moved_names(user);
        moved.sort();
        assert_eq!(moved, ["files", "github"], "{line}: {user}");
        assert_eq!(
            keys(claude(&sandbox)["mcpServers"].as_object().unwrap()),
            ["bloody-tools"],
            "{line}"
        );
    }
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
        text.contains("github (Claude Code will ask again before using it)"),
        "{text}"
    );
    let after = claude(&sandbox);
    assert!(after["mcpServers"]["github"].is_null(), "{after}");
    assert!(after["mcpServers"]["bloody-tools"].is_object(), "{after}");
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
        vec!["bloody-tools"]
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
    assert_eq!(
        after["mcpServers"]["github"]["env"]["TOUCH"], "1",
        "{after}"
    );
    assert!(after["mcpServers"]["bloody-tools"].is_null(), "{after}");
    if let Ok(entries) = fs::read_dir(sandbox.out()) {
        for entry in entries {
            let name = entry.unwrap().file_name().to_string_lossy().to_string();
            assert!(!name.starts_with("manifest-"), "{name}");
            assert!(!name.starts_with("catalog-"), "{name}");
        }
    }
}

fn one_client_fails_the_other_is_put_back() {
    let sandbox = Sandbox::new();
    write_claude(
        &sandbox,
        &json!({"mcpServers": {"github": peer("github", &[])}}),
    );
    write_codex(
        &sandbox,
        &format!(
            "[mcp_servers.docs]\ncommand = {}\nargs = [\"--peer\", \"docs\", \"change-codex:docs\"]\n",
            json!(peer_exe())
        ),
    );
    let before = snapshot(&sandbox);
    let (out, report) = switch_yes(&sandbox, &[]);
    assert_eq!(out.status.code(), Some(2), "{report}");
    assert_eq!(report["ok"], false, "{report}");
    let message = report["error"]["message"].as_str().unwrap();
    assert!(message.starts_with("Nothing was moved."), "{message}");
    let after = snapshot(&sandbox);
    assert_eq!(after.0, before.0, "Claude file not put back");
    let codex = codex(&sandbox);
    assert_eq!(
        codex["mcp_servers"]["docs"]["enabled"],
        toml::Value::Boolean(true),
        "{codex:?}"
    );
    assert!(
        codex["mcp_servers"].get("bloody-tools").is_none(),
        "{codex:?}"
    );
    if let Ok(entries) = fs::read_dir(sandbox.out()) {
        for entry in entries {
            let name = entry.unwrap().file_name().to_string_lossy().to_string();
            assert!(!name.starts_with("manifest-"), "{name}");
            assert!(!name.starts_with("catalog-"), "{name}");
        }
    }
}

fn a_later_server_joins() {
    let sandbox = Sandbox::new();
    write_claude(
        &sandbox,
        &json!({"mcpServers": {"github": peer("github", &["keys"])}}),
    );
    write_codex(&sandbox, "");
    let (out, report) = switch_yes(&sandbox, &[]);
    assert_eq!(out.status.code(), Some(0), "{report}");
    let first_starts = events(&sandbox).matches("start github").count();
    assert!(first_starts >= 1, "{}", events(&sandbox));

    let mut settings = claude(&sandbox);
    assert_eq!(
        keys(settings["mcpServers"].as_object().unwrap()),
        vec!["bloody-tools"]
    );
    settings["mcpServers"]["linear"] = peer("linear", &[]);
    write_claude(&sandbox, &settings);
    let before_second = fs::read(sandbox.path("claude/.claude.json")).unwrap();

    let (out, report) = switch_yes(&sandbox, &[]);
    assert_eq!(out.status.code(), Some(0), "{report}");
    let user = place(&report, "Claude Code", "all projects");
    assert_eq!(moved_names(user), vec!["linear".to_owned()], "{user}");
    assert_eq!(
        events(&sandbox).matches("start github").count(),
        first_starts,
        "{}",
        events(&sandbox)
    );
    let catalog_path = user["catalog"].as_str().unwrap();
    let catalog: Value = serde_json::from_slice(&fs::read(catalog_path).unwrap()).unwrap();
    assert!(catalog["servers"]["github"].is_object(), "{catalog}");
    assert!(catalog["servers"]["linear"].is_object(), "{catalog}");
    assert_eq!(
        keys(claude(&sandbox)["mcpServers"].as_object().unwrap()),
        vec!["bloody-tools"]
    );

    let one = sandbox.run(&["switch", "--undo", "--json"], "");
    let undone: Value = serde_json::from_slice(&one.stdout).unwrap();
    assert!(one.status.success(), "{undone}");
    assert_eq!(undone["exact"], true, "{undone}");
    assert_eq!(
        fs::read(sandbox.path("claude/.claude.json")).unwrap(),
        before_second
    );
    assert_eq!(
        keys(claude(&sandbox)["mcpServers"].as_object().unwrap()),
        vec!["bloody-tools", "linear"]
    );

    let two = sandbox.run(&["switch", "--undo", "--json"], "");
    let undone: Value = serde_json::from_slice(&two.stdout).unwrap();
    assert!(two.status.success(), "{undone}");
    assert_eq!(undone["changed"], true, "{undone}");
    let after = claude(&sandbox);
    assert!(after["mcpServers"]["github"].is_object(), "{after}");
    assert!(after["mcpServers"]["linear"].is_object(), "{after}");
    assert!(after["mcpServers"]["bloody-tools"].is_null(), "{after}");
}

fn copy_folder(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for entry in fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        fs::copy(entry.path(), to.join(entry.file_name())).unwrap();
    }
}

fn a_server_whose_program_is_in_the_workspace_stays() {
    let sandbox = Sandbox::new();
    let inside = sandbox.path(&format!("work/peer{}", env::consts::EXE_SUFFIX));
    fs::copy(peer_exe(), &inside).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut permissions = fs::metadata(&inside).unwrap().permissions();
        permissions.set_mode(0o755);
        fs::set_permissions(&inside, permissions).unwrap();
    }
    write_claude(
        &sandbox,
        &json!({"mcpServers": {
            "inside": {"command": inside, "args": ["--peer", "inside"]},
            "outside": peer("outside", &[])
        }}),
    );
    let (out, report) = switch_yes(&sandbox, &[]);
    assert_eq!(out.status.code(), Some(0), "{report}");
    let user = place(&report, "Claude Code", "all projects");
    assert!(
        moved_names(user).contains(&"outside".to_owned()),
        "{report}"
    );
    let why = stayed(user, "inside").unwrap_or_else(|| panic!("{report}"));
    assert!(why.contains("--trust-workspace-programs"), "{why}");
    let after = claude(&sandbox);
    assert!(after["mcpServers"]["inside"].is_object(), "{after}");
    assert!(after["mcpServers"]["outside"].is_null(), "{after}");
}

fn servers_in_one_bloody_tools_get_only_their_own_key() {
    let sandbox = Sandbox::new();
    let mut servers = serde_json::Map::new();
    for name in ["a", "b"] {
        let mut server = peer(name, &["keys"]);
        let key = format!("KEY_{}", name.to_uppercase());
        server["env"] = json!({key: format!("SENTINEL-{name}")});
        servers.insert(name.into(), server);
    }
    write_claude(&sandbox, &json!({"mcpServers": servers}));
    let (out, report) = switch_yes(&sandbox, &[]);
    assert_eq!(out.status.code(), Some(0), "{report}");
    fs::remove_file(sandbox.path("work/events")).unwrap();
    let entry = claude(&sandbox)["mcpServers"]["bloody-tools"].clone();
    call_entry(
        entry["command"].as_str().unwrap(),
        &entry_args(&entry),
        &entry_env(&entry),
        &sandbox.path("work"),
        &["a__echo", "b__echo"],
    );
    let mut seen = Vec::new();
    let mut server = "";
    let log = events(&sandbox);
    for line in log.lines() {
        if let Some(name) = line.strip_prefix("start ") {
            server = name;
        } else if let Some(key) = line.strip_prefix("env KEY_") {
            seen.push(format!("{server} {key}"));
        }
    }
    seen.sort();
    let expected = [("a", "A"), ("b", "B")]
        .map(|(name, key)| format!("{name} {key} {}", hash_hex(&format!("SENTINEL-{name}"))));
    assert_eq!(seen, expected, "{log}");
}

fn codex_keeps_an_earlier_key_out_of_env_vars() {
    let sandbox = Sandbox::new();
    let server = |name: &str| {
        format!(
            "[mcp_servers.{name}]\ncommand = {}\nargs = ['--peer', '{name}']\n",
            json!(peer_exe())
        )
    };
    let with_key = |name: &str| format!("{}env_vars = ['DEMO_API_KEY']\n", server(name));
    write_codex(&sandbox, &with_key("old"));
    let (_, report) = switch_yes(&sandbox, &[]);
    let catalog = place(&report, "Codex", "all projects")["catalog"]
        .as_str()
        .unwrap();
    let catalog: Value = serde_json::from_slice(&fs::read(catalog).unwrap()).unwrap();
    assert_eq!(
        catalog["servers"]["old"]["pass_env"],
        json!(["DEMO_API_KEY"])
    );

    let path = sandbox.path("codex/config.toml");
    let mut settings: toml_edit::DocumentMut = fs::read_to_string(&path).unwrap().parse().unwrap();
    settings["mcp_servers"]["bloody-tools"]
        .as_table_mut()
        .unwrap()
        .remove("env_vars")
        .unwrap();
    write_codex(
        &sandbox,
        &format!("{settings}\n{}{}", with_key("new"), server("free")),
    );
    let (out, report) = switch_yes(&sandbox, &[]);
    assert!(out.status.success(), "{report}");
    let row = place(&report, "Codex", "all projects");
    assert_eq!(moved_names(row), ["free"], "{row}");
    assert_eq!(
        stayed(row, "new").as_deref(),
        Some("adding DEMO_API_KEY to Bloody Tools could change what another server receives")
    );
    let servers = &codex(&sandbox)["mcp_servers"];
    assert_eq!(servers["new"]["env_vars"][0].as_str(), Some("DEMO_API_KEY"));
    assert!(servers["bloody-tools"].get("env_vars").is_none());
}

/// Setup prints an entry without the key when the key is only set in the shell.
fn a_new_key_does_not_replace_one_from_the_shell() {
    let sandbox = Sandbox::new();
    let with_key = |name: &str, key: &str, value: &str| {
        let mut server = peer(name, &["keys"]);
        server["env"] = json!({key: value});
        server
    };
    let old = with_key("old", "DEMO_API_KEY", "SENTINEL-old");
    write_claude(&sandbox, &json!({"mcpServers": {"old": old}}));
    let (_, report) = switch_yes(&sandbox, &[]);
    assert_eq!(report["changed"], true, "{report}");
    let mut settings = claude(&sandbox);
    let servers = settings["mcpServers"].as_object_mut().unwrap();
    servers["bloody-tools"]
        .as_object_mut()
        .unwrap()
        .remove("env");
    let new = with_key("new", "DEMO_API_KEY", "SENTINEL-new");
    servers.insert("new".into(), new);
    let free = with_key("free", "FREE_KEY", "SENTINEL-free");
    servers.insert("free".into(), free);
    write_claude(&sandbox, &settings);

    let (out, report) = switch_yes(&sandbox, &[]);
    assert_eq!(out.status.code(), Some(0), "{report}");
    let user = place(&report, "Claude Code", "all projects");
    assert_eq!(moved_names(user), ["free"], "{user}");
    assert_eq!(
        stayed(user, "new").as_deref(),
        Some("adding DEMO_API_KEY to Bloody Tools could change what another server receives")
    );
    let after = claude(&sandbox);
    assert_eq!(after["mcpServers"]["new"], settings["mcpServers"]["new"]);
    assert!(after["mcpServers"]["bloody-tools"]["env"]["DEMO_API_KEY"].is_null());
}

fn a_codex_hook_pattern_keeps_the_server() {
    let sandbox = Sandbox::new();
    let server = |name: &str| {
        let server = peer(name, &["delete"]);
        let (command, args) = (&server["command"], &server["args"]);
        format!("[mcp_servers.{name}]\ncommand = {command}\nargs = {args}\n")
    };
    write_codex(&sandbox, &(server("github") + &server("other")));
    let hooks = json!({"hooks": {"PreToolUse": [{"matcher": "^mcp__(github|gitlab)__delete"}]}});
    fs::write(sandbox.path("codex/hooks.json"), hooks.to_string()).unwrap();
    let (out, report) = switch_yes(&sandbox, &[]);
    assert_eq!(out.status.code(), Some(0), "{report}");
    let place = place(&report, "Codex", "all projects");
    assert_eq!(moved_names(place), ["other"], "{place}");
    let why = stayed(place, "github").unwrap_or_else(|| panic!("{place}"));
    assert_eq!(why, "a hook in hooks.json is written for its old name");
    let after = codex(&sandbox);
    assert!(after["mcp_servers"].get("github").is_some());
}

fn undo_reports_uneditable_dotted_keys() {
    let sandbox = Sandbox::new();
    write_codex(
        &sandbox,
        &format!(
            "[mcp_servers.bloody-tools]\ncommand = 'bloody-tools'\nargs = ['mcp']\n\
             [mcp_servers.docs]\ncommand = {}\nargs = ['--peer', 'docs']\n",
            json!(peer_exe())
        ),
    );
    let (_, report) = switch_yes(&sandbox, &[]);
    assert_eq!(report["changed"], true, "{report}");
    let entry = &codex(&sandbox)["mcp_servers"]["bloody-tools"];
    let dotted = format!(
        "mcp_servers.bloody-tools.command = {}\nmcp_servers.bloody-tools.args = {}\n",
        json!(entry["command"]),
        json!(entry["args"])
    );
    for (settings, why) in [
        (dotted.as_str(), "this server cannot be edited exactly"),
        ("mcp_servers = 1\n", "mcp_servers is not a table"),
    ] {
        write_codex(&sandbox, settings);
        let undo = sandbox.run(&["switch", "--undo", "--json"], "");
        assert_eq!(undo.status.code(), Some(2), "{undo:?}");
        let text = String::from_utf8_lossy(&undo.stdout);
        assert!(
            text.contains(&format!(
                "Bloody Tools could not edit the settings because {why}."
            )),
            "{text}"
        );
        assert!(!text.contains("Your settings changed"), "{text}");
        assert_eq!(
            fs::read_to_string(sandbox.path("codex/config.toml")).unwrap(),
            settings
        );
    }
}

fn undo_reports_malformed_claude_project() {
    let sandbox = Sandbox::new();
    let root = sandbox.path("work");
    let project = root.to_str().unwrap();
    let settings = sandbox.path("claude/.claude.json");
    write_claude(
        &sandbox,
        &json!({"projects": {project: {"mcpServers": {"local": peer("local", &[])}}}}),
    );
    let original = fs::read(&settings).unwrap();
    let (_, report) = switch_yes(&sandbox, &[]);
    assert_eq!(report["changed"], true, "{report}");
    let switched = fs::read(&settings).unwrap();
    let folder = Path::new(report["undo"]["private_copy"].as_str().unwrap());
    let record = folder.join("journal.json");
    let journal = fs::read(&record).unwrap();

    for (broken, why) in [
        (
            json!({"projects": 1}).to_string(),
            "projects is not an object",
        ),
        (
            json!({"projects": {project: {"mcpServers": 1}}}).to_string(),
            "mcpServers is not an object",
        ),
        ("{".to_owned(), "the file is not valid JSON"),
    ] {
        fs::write(&settings, &broken).unwrap();
        let undo = sandbox.run(&["switch", "--undo", "--json"], "");
        assert_eq!(undo.status.code(), Some(2), "{undo:?}");
        let text = String::from_utf8_lossy(&undo.stdout);
        assert!(
            text.contains(&format!(
                "Bloody Tools could not edit the settings because {why}."
            )),
            "{text}"
        );
        assert!(!text.contains("Your settings changed"), "{text}");
        assert_eq!(fs::read_to_string(&settings).unwrap(), broken);
        assert_eq!(fs::read(&record).unwrap(), journal);
    }

    fs::write(&settings, switched).unwrap();
    let undo = sandbox.run(&["switch", "--undo", "--json"], "");
    assert!(undo.status.success(), "{undo:?}");
    assert_eq!(fs::read(&settings).unwrap(), original);
}

fn undo_only_changes_the_settings_in_use() {
    let sandbox = Sandbox::new();
    write_claude(
        &sandbox,
        &json!({"mcpServers": {"github": peer("github", &[])}}),
    );
    let (_, report) = switch_yes(&sandbox, &[]);
    let folder = Path::new(report["undo"]["private_copy"].as_str().unwrap());
    let record = folder.join("journal.json");
    let good = fs::read(&record).unwrap();
    let victim = sandbox.path("victim.txt");
    fs::copy(sandbox.path("claude/.claude.json"), &victim).unwrap();
    let before = fs::read(&victim).unwrap();
    let mut journal: Value = serde_json::from_slice(&good).unwrap();
    journal["files"][0]["path"] = json!(victim.to_str().unwrap());
    fs::write(&record, journal.to_string()).unwrap();
    let output = sandbox.run(&["switch", "--undo", "--json"], "");
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    let text = String::from_utf8_lossy(&output.stderr) + String::from_utf8_lossy(&output.stdout);
    assert!(text.contains("CLAUDE_CONFIG_DIR"), "{text}");
    assert_eq!(fs::read(&victim).unwrap(), before);

    journal["files"][0]["slots"] = json!([]);
    fs::write(&record, journal.to_string()).unwrap();
    let output = sandbox.run(&["switch", "--undo", "--json"], "");
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    assert!(String::from_utf8_lossy(&output.stdout).contains("cannot be read"));
    assert_eq!(fs::read(&victim).unwrap(), before);

    fs::write(&record, good).unwrap();
    let output = sandbox.run(&["switch", "--undo", "--json"], "");
    assert!(output.status.success(), "{output:?}");
    assert!(claude(&sandbox)["mcpServers"]["github"].is_object());
}

fn undo_refuses_a_damaged_private_copy() {
    let sandbox = Sandbox::new();
    write_claude(
        &sandbox,
        &json!({"mcpServers": {"github": peer("github", &[])}}),
    );
    let (_, report) = switch_yes(&sandbox, &[]);
    let switched = fs::read(sandbox.path("claude/.claude.json")).unwrap();
    let folder = Path::new(report["undo"]["private_copy"].as_str().unwrap());
    let copy = folder.join("file-1");
    let good = fs::read(&copy).unwrap();
    fs::write(&copy, b"{\"tampered\":true}").unwrap();
    let output = sandbox.run(&["switch", "--undo", "--json"], "");
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    assert!(
        String::from_utf8_lossy(&output.stdout).contains("private copy"),
        "{output:?}"
    );
    assert_eq!(
        fs::read(sandbox.path("claude/.claude.json")).unwrap(),
        switched
    );
    fs::write(&copy, good).unwrap();
    let output = sandbox.run(&["switch", "--undo", "--json"], "");
    assert!(output.status.success(), "{output:?}");
    assert!(claude(&sandbox)["mcpServers"]["github"].is_object());

    let sandbox = Sandbox::new();
    write_claude(
        &sandbox,
        &json!({"mcpServers": {"github": peer("github", &[])}}),
    );
    write_codex(
        &sandbox,
        &format!(
            "[mcp_servers.docs]\ncommand = {}\nargs = [\"--peer\", \"docs\"]\n",
            json!(peer_exe())
        ),
    );
    let (_, report) = switch_yes(&sandbox, &[]);
    let switched_claude = fs::read(sandbox.path("claude/.claude.json")).unwrap();
    let folder = Path::new(report["undo"]["private_copy"].as_str().unwrap());
    let second = folder.join("file-2");
    let good = fs::read(&second).unwrap();
    fs::write(&second, b"tampered").unwrap();
    let output = sandbox.run(&["switch", "--undo", "--json"], "");
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    assert_eq!(
        fs::read(sandbox.path("claude/.claude.json")).unwrap(),
        switched_claude,
        "first settings file changed before the damaged copy was found"
    );
    fs::write(&second, good).unwrap();
    let output = sandbox.run(&["switch", "--undo", "--json"], "");
    assert!(output.status.success(), "{output:?}");
    assert!(claude(&sandbox)["mcpServers"]["github"].is_object());

    let sandbox = Sandbox::new();
    write_claude(
        &sandbox,
        &json!({"mcpServers": {"github": peer("github", &[])}}),
    );
    let codex_text = format!(
        "[mcp_servers.docs]\ncommand = {}\nargs = [\"--peer\", \"docs\"]\n",
        json!(peer_exe())
    );
    write_codex(&sandbox, &codex_text);
    let (_, report) = switch_yes(&sandbox, &[]);
    let folder = Path::new(report["undo"]["private_copy"].as_str().unwrap());
    fs::remove_file(folder.join("file-2")).unwrap();
    write_codex(&sandbox, &codex_text);
    let output = sandbox.run(&["switch", "--undo", "--json"], "");
    assert!(output.status.success(), "{output:?}");
    assert!(claude(&sandbox)["mcpServers"]["github"].is_object());
    assert_eq!(
        fs::read_to_string(sandbox.path("codex/config.toml")).unwrap(),
        codex_text
    );
}

fn plain_text_says_what_to_do_next() {
    let sandbox = Sandbox::new();
    write_claude(
        &sandbox,
        &json!({"mcpServers": {"github": peer("github", &[])}}),
    );
    let output = sandbox.run(&["switch", "--yes"], "");
    assert!(output.status.success(), "{output:?}");
    let text = String::from_utf8(output.stdout).unwrap();
    for part in [
        "Moved into Bloody Tools\n  github\n",
        "\nRestart Claude Code.\nTo undo, run\n",
        " switch --undo\n",
        "It contains keys. Delete it when you no longer need to undo.",
    ] {
        assert!(text.contains(part), "missing {part:?} in {text}");
    }
}

fn an_unfinished_switch_is_found_first() {
    let sandbox = Sandbox::new();
    write_claude(
        &sandbox,
        &json!({"mcpServers": {"github": peer("github", &[])}}),
    );
    write_codex(&sandbox, "");
    let before = snapshot(&sandbox);
    let (out, report) = switch_yes(&sandbox, &[]);
    assert_eq!(out.status.code(), Some(0), "{report}");
    let folder = Path::new(report["undo"]["private_copy"].as_str().unwrap());
    let copied = folder.parent().unwrap().join("switch-2");
    copy_folder(folder, &copied);
    let mut journal: Value =
        serde_json::from_slice(&fs::read(copied.join("journal.json")).unwrap()).unwrap();
    assert_eq!(journal["state"], "applied", "{journal}");
    journal["state"] = json!("prepared");
    fs::write(copied.join("journal.json"), journal.to_string()).unwrap();
    let switched = snapshot(&sandbox);
    let starts = events(&sandbox).matches("start github").count();

    let list = sandbox.run(&["switch", "--json"], "");
    assert!(list.status.success(), "{list:?}");
    let report: Value = serde_json::from_slice(&list.stdout).unwrap();
    assert_eq!(report["unfinished"], true, "{report}");
    assert_eq!(report["changed"], false, "{report}");
    assert_eq!(snapshot(&sandbox), switched);

    // `--yes` agrees to a move, not to an undo.
    let (refused, report) = switch_yes(&sandbox, &["--only", "codex"]);
    assert_eq!(refused.status.code(), Some(2), "{report}");
    assert_eq!(report["ok"], false, "{report}");
    assert_eq!(report["unfinished"], true, "{report}");
    assert_eq!(snapshot(&sandbox), switched);

    let put_back = sandbox.run(&["switch", "--undo", "--json"], "");
    assert!(put_back.status.success(), "{put_back:?}");
    let report: Value = serde_json::from_slice(&put_back.stdout).unwrap();
    assert_eq!(report["changed"], true, "{report}");
    assert_eq!(report["ok"], true, "{report}");
    assert_eq!(snapshot(&sandbox), before);
    assert_eq!(events(&sandbox).matches("start github").count(), starts);
}

fn undo_without_a_switch() {
    let sandbox = Sandbox::new();
    let output = sandbox.run(&["switch", "--undo"], "");
    assert!(output.status.success(), "{output:?}");
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(text.contains("There is no switch to undo."), "{text}");
    let json = sandbox.run(&["switch", "--undo", "--json"], "");
    assert!(json.status.success(), "{json:?}");
    let value: Value = serde_json::from_slice(&json.stdout).unwrap();
    assert_eq!(value["ok"], true, "{value}");
    assert_eq!(value["changed"], false, "{value}");
    assert_eq!(value["restored"], json!([]), "{value}");
    assert_eq!(value["left"], json!([]), "{value}");
    assert_eq!(value["exact"], true, "{value}");
    assert!(!sandbox.out().exists(), "output folder written");
}

fn undo_finds_another_folder() {
    let sandbox = Sandbox::new();
    write_claude(
        &sandbox,
        &json!({"mcpServers": {"github": peer("github", &[])}}),
    );
    write_codex(&sandbox, "");
    let before = snapshot(&sandbox);
    let folder = sandbox.path("my lists");
    let folder = folder.to_str().unwrap();
    let (out, report) = switch_yes(&sandbox, &["--out", folder]);
    assert_eq!(out.status.code(), Some(0), "{report}");
    let command = report["undo"]["command"].as_str().unwrap();
    let (_, words) = command.split_once(" switch --undo --out ").unwrap();
    assert!(words.contains("my lists"), "{command}");
    assert!(!sandbox.out().exists(), "output folder written");

    let nothing = sandbox.run(&["switch", "--undo"], "");
    let text = String::from_utf8(nothing.stdout).unwrap();
    assert!(text.contains("There is no switch to undo."), "{text}");
    let undo = sandbox.run(&["switch", "--undo", "--out", folder], "");
    let text = String::from_utf8(undo.stdout).unwrap();
    assert_eq!(undo.status.code(), Some(0), "{text}");
    assert!(text.contains("Put back: github"), "{text}");
    assert!(text.contains("Restart Claude Code."), "{text}");
    assert_eq!(snapshot(&sandbox), before);
}

fn walk(dir: &Path, found: &mut Vec<std::path::PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries {
        let entry = entry.unwrap();
        let path = entry.path();
        if path.is_dir() {
            walk(&path, found);
        } else {
            found.push(path);
        }
    }
}

fn keys_only_where_they_belong() {
    let sandbox = Sandbox::new();
    let mut github = peer("github", &["keys"]);
    github["env"] = json!({"API_KEY": "SENTINEL-github"});
    write_claude(&sandbox, &json!({"mcpServers": {"github": github}}));
    write_codex(
        &sandbox,
        &format!(
            "[mcp_servers.docs]\ncommand = {}\nargs = [\"--peer\", \"docs\", \"keys\"]\nenv = {{ API_KEY = \"SENTINEL-docs\" }}\n",
            json!(peer_exe())
        ),
    );
    let (out, report) = switch_yes(&sandbox, &[]);
    assert_eq!(out.status.code(), Some(0), "{report}");
    let undo = sandbox.run(&["switch", "--undo", "--json"], "");
    assert!(undo.status.success(), "{undo:?}");

    let allowed_settings = [
        sandbox.path("claude/.claude.json"),
        sandbox.path("codex/config.toml"),
    ];
    let mut files = Vec::new();
    walk(sandbox.0.path(), &mut files);
    for path in files {
        if allowed_settings.iter().any(|allowed| allowed == &path) {
            continue;
        }
        let private_copy = path
            .parent()
            .and_then(|parent| parent.file_name())
            .is_some_and(|name| name.to_string_lossy().starts_with("switch-"))
            && path
                .file_name()
                .is_some_and(|name| name.to_string_lossy().starts_with("file-"));
        if private_copy {
            continue;
        }
        let bytes = fs::read(&path).unwrap();
        assert!(
            !bytes.windows(8).any(|w| w == b"SENTINEL"),
            "a key leaked into {}",
            path.display()
        );
    }

    let log = events(&sandbox);
    let expected = [
        format!("args {}", hash_hex("github\0keys")),
        format!("args {}", hash_hex("docs\0keys")),
    ];
    let args_lines: Vec<&str> = log
        .lines()
        .filter(|line| line.starts_with("args "))
        .collect();
    assert!(!args_lines.is_empty(), "{log}");
    for line in args_lines {
        assert!(expected.iter().any(|e| e == line), "{log}");
    }
}

fn help_points_to_switch() {
    let sandbox = Sandbox::new();
    let top = sandbox.run(&["--help"], "");
    assert!(top.status.success(), "{top:?}");
    let text = String::from_utf8(top.stdout).unwrap();
    assert!(text.contains("bloody-tools setup"), "{text}");
    assert!(text.contains("switch"), "{text}");
    for args in [&["switch", "--help"][..], &["help", "switch"][..]] {
        let output = sandbox.run(args, "");
        assert!(output.status.success(), "{output:?}");
        let text = String::from_utf8(output.stdout).unwrap();
        for word in [
            "--keep",
            "--only",
            "--yes",
            "--json",
            "--undo",
            "bloody-tools switch",
        ] {
            assert!(text.contains(word), "{args:?}: {text}");
        }
    }
}
