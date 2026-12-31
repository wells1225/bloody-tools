//! Tests for rules, hooks and files that keep a server in place.
use crate::sandbox::Sandbox;
use serde_json::{Value, json};
use std::{env, fs};

fn exe_path() -> String {
    env::current_exe().unwrap().to_str().unwrap().to_owned()
}

fn server() -> Value {
    json!({"command": exe_path()})
}

fn write_claude(s: &Sandbox, value: &Value) {
    fs::write(s.path("claude/.claude.json"), value.to_string()).unwrap();
}

fn write_codex(s: &Sandbox, text: &str) {
    fs::write(s.path("codex/config.toml"), text).unwrap();
}

fn snapshot(s: &Sandbox) -> (Option<Vec<u8>>, Option<Vec<u8>>) {
    (
        fs::read(s.path("claude/.claude.json")).ok(),
        fs::read(s.path("codex/config.toml")).ok(),
    )
}

fn switch(s: &Sandbox) -> Value {
    let before = snapshot(s);
    let output = s.run(&["switch", "--json"], "");
    let value: Value = serde_json::from_slice(&output.stdout)
        .unwrap_or_else(|_| panic!("switch --json: {output:?}"));
    assert!(output.status.success(), "{value}");
    assert_eq!(value["ok"], true, "{value}");
    assert_eq!(value["changed"], false, "{value}");
    assert_eq!(value["undo"], Value::Null, "{value}");
    let after = snapshot(s);
    assert_eq!(after.0, before.0, "Claude file changed");
    assert_eq!(after.1, before.1, "Codex file changed");
    value
}

fn place<'a>(report: &'a Value, client: &str, location: &str) -> &'a Value {
    report["places"]
        .as_array()
        .unwrap()
        .iter()
        .find(|place| place["client"] == client && place["where"] == location)
        .unwrap_or_else(|| panic!("missing {client} {location} in {report}"))
}

fn moved(place: &Value, name: &str) -> bool {
    place["move"]
        .as_array()
        .unwrap()
        .iter()
        .any(|value| value == name)
}

fn stayed(place: &Value, name: &str) -> Option<String> {
    place["stay"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["name"] == name)
        .and_then(|row| row["reason"].as_str().map(str::to_owned))
}

fn an_agent_file_that_names_the_server_keeps_it() {
    let sandbox = Sandbox::new();
    write_claude(&sandbox, &json!({"mcpServers": {"github": server()}}));
    fs::create_dir_all(sandbox.path("claude/agents")).unwrap();
    fs::write(
        sandbox.path("claude/agents/deploy.md"),
        "always use mcp__github__delete_repo carefully",
    )
    .unwrap();
    let report = switch(&sandbox);
    let user = place(&report, "Claude Code", "all projects");
    assert!(!moved(user, "github"), "{user}");
    let reason = stayed(user, "github").unwrap_or_else(|| panic!("{user}"));
    assert!(reason.contains("agents/deploy.md"), "{reason}");
    assert!(reason.contains("names it"), "{reason}");
}

fn rules_in_another_listed_project_count() {
    let sandbox = Sandbox::new();
    let root = sandbox.path("work");
    let other = sandbox.path("other");
    let mut projects = serde_json::Map::new();
    projects.insert(root.to_str().unwrap().to_owned(), json!({}));
    projects.insert(other.to_str().unwrap().to_owned(), json!({}));
    write_claude(
        &sandbox,
        &json!({"mcpServers": {"github": server()}, "projects": projects}),
    );
    let report = switch(&sandbox);
    assert!(moved(
        place(&report, "Claude Code", "all projects"),
        "github"
    ));

    fs::create_dir_all(other.join(".claude")).unwrap();
    fs::write(other.join(".claude").join("settings.json"), "{broken").unwrap();
    let report = switch(&sandbox);
    let user = place(&report, "Claude Code", "all projects");
    let blocked = user["blocked"].as_str().unwrap_or_else(|| panic!("{user}"));
    assert!(blocked.contains("settings.json"), "{blocked}");
    assert!(blocked.contains("other"), "{blocked}");
    assert!(!moved(user, "github"), "{user}");
}

#[cfg(windows)]
fn an_unchecked_network_project_blocks_only_shared_servers() {
    let sandbox = Sandbox::new();
    let root = sandbox.path("work").canonicalize().unwrap();
    // The NUL keeps even a broken build from making a real network request.
    for remote in [
        "\\\\bloody-tools-check.invalid\\share\\project\0",
        "//wsl.localhost/distro/project\0",
        "\\\\?\\UNC\\bloody-tools-check.invalid\\share\\project\0",
    ] {
        write_claude(
            &sandbox,
            &json!({
                "mcpServers": {"shared": server()},
                "projects": {
                    (remote): {},
                    (root.to_str().unwrap()): {"mcpServers": {"local": server()}}
                }
            }),
        );
        write_codex(
            &sandbox,
            &format!(
                "[mcp_servers.shared]\ncommand = {}\n[projects.{}]\ntrust_level = \"trusted\"\n",
                json!(exe_path()),
                json!(remote)
            ),
        );
        let report = switch(&sandbox);
        for client in ["Claude Code", "Codex"] {
            let shared = place(&report, client, "all projects");
            assert_eq!(shared["move"], json!([]), "{shared}");
            assert!(
                shared["blocked"]
                    .as_str()
                    .is_some_and(|why| why.contains("network")),
                "{shared}"
            );
        }
        assert!(moved(
            place(&report, "Claude Code", "this project"),
            "local"
        ));
        assert!(!report.to_string().contains("bloody-tools-check.invalid"));
    }
    write_claude(
        &sandbox,
        &json!({"mcpServers": {"shared": server()}, "projects": {(root.to_str().unwrap()): {}}}),
    );
    let report = switch(&sandbox);
    assert!(moved(
        place(&report, "Claude Code", "all projects"),
        "shared"
    ));
}

fn codex_hooks_that_name_the_server_keep_it() {
    let sandbox = Sandbox::new();
    write_codex(
        &sandbox,
        &format!("[mcp_servers.github]\ncommand = {}\n", json!(exe_path())),
    );
    fs::write(
        sandbox.path("codex/hooks.json"),
        r#"{"hooks":{"PreToolUse":[{"matcher":"mcp__github__*"}]}}"#,
    )
    .unwrap();
    let report = switch(&sandbox);
    let codex = place(&report, "Codex", "all projects");
    assert!(!moved(codex, "github"), "{codex}");
    let reason = stayed(codex, "github").unwrap_or_else(|| panic!("{codex}"));
    assert!(reason.contains("hooks.json"), "{reason}");
    assert!(reason.contains("names it"), "{reason}");
}

fn a_project_file_with_the_same_name_keeps_it() {
    let sandbox = Sandbox::new();
    write_claude(
        &sandbox,
        &json!({"mcpServers": {"github": server(), "other": server()}}),
    );
    fs::write(
        sandbox.path("work/.mcp.json"),
        json!({"mcpServers": {"github": server()}}).to_string(),
    )
    .unwrap();
    let report = switch(&sandbox);
    let user = place(&report, "Claude Code", "all projects");
    assert!(!moved(user, "github"), "{user}");
    let reason = stayed(user, "github").unwrap_or_else(|| panic!("{user}"));
    assert_eq!(
        reason,
        "the project file .mcp.json has a server with the same name"
    );
    assert!(moved(user, "other"), "{user}");
}

fn a_project_file_with_its_own_bloody_tools_blocks_the_place() {
    let sandbox = Sandbox::new();
    let root = sandbox.path("work");
    write_claude(
        &sandbox,
        &json!({
            "mcpServers": {"github": server()},
            "projects": {root.to_str().unwrap(): {"mcpServers": {"local": server()}}}
        }),
    );
    write_codex(
        &sandbox,
        &format!("[mcp_servers.docs]\ncommand = {}\n", json!(exe_path())),
    );
    fs::write(
        sandbox.path("work/.mcp.json"),
        json!({"mcpServers": {"bloody-tools": server()}}).to_string(),
    )
    .unwrap();
    fs::create_dir(sandbox.path("work/.codex")).unwrap();
    fs::write(
        sandbox.path("work/.codex/config.toml"),
        "[mcp_servers.bloody-tools]\ncommand = \"bloody-tools\"\n",
    )
    .unwrap();
    let report = switch(&sandbox);
    for (client, file) in [
        ("Claude Code", ".mcp.json"),
        ("Codex", ".codex/config.toml"),
    ] {
        let place = place(&report, client, "all projects");
        assert_eq!(
            place["blocked"],
            format!("the project file {file} has its own `bloody-tools` entry"),
            "{place}"
        );
        assert_eq!(place["move"], json!([]), "{place}");
    }
    let project = place(&report, "Claude Code", "this project");
    assert!(moved(project, "local"), "{project}");
}

fn other_servers_still_move() {
    let sandbox = Sandbox::new();
    write_claude(
        &sandbox,
        &json!({"mcpServers": {"named": server(), "free": server()}}),
    );
    fs::create_dir_all(sandbox.path("claude/commands")).unwrap();
    fs::write(
        sandbox.path("claude/commands/run.md"),
        "use mcp__named__tool here",
    )
    .unwrap();
    let report = switch(&sandbox);
    let user = place(&report, "Claude Code", "all projects");
    assert!(!moved(user, "named"), "{user}");
    assert_eq!(
        stayed(user, "named").as_deref(),
        Some("your file commands/run.md names it")
    );
    assert!(moved(user, "free"), "{user}");
}

pub fn run() {
    an_agent_file_that_names_the_server_keeps_it();
    rules_in_another_listed_project_count();
    #[cfg(windows)]
    an_unchecked_network_project_blocks_only_shared_servers();
    codex_hooks_that_name_the_server_keep_it();
    a_project_file_with_the_same_name_keeps_it();
    a_project_file_with_its_own_bloody_tools_blocks_the_place();
    other_servers_still_move();
}
