//! Tests for what `bloody-tools switch` lists.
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

fn switch(s: &Sandbox, args: &[&str]) -> Value {
    let before = snapshot(s);
    let output = s.run(&[&["switch", "--json"][..], args].concat(), "");
    let value: Value = serde_json::from_slice(&output.stdout)
        .unwrap_or_else(|_| panic!("switch --json {args:?}: {output:?}"));
    assert!(output.status.success(), "{value}");
    assert_eq!(value["ok"], true, "{value}");
    assert_eq!(value["changed"], false, "{value}");
    assert_eq!(value["undo"], Value::Null, "{value}");
    let text = s.run(&[&["switch"][..], args].concat(), "");
    assert!(text.status.success(), "{text:?}");
    let text_out = String::from_utf8(text.stdout).unwrap();
    assert!(
        text_out.contains("Nothing was changed."),
        "missing unchanged line: {text_out}"
    );
    let after = snapshot(s);
    assert_eq!(after.0, before.0, "Claude file changed");
    assert_eq!(after.1, before.1, "Codex file changed");
    value
}

fn switch_error(s: &Sandbox, args: &[&str]) -> Value {
    let before = snapshot(s);
    let output = s.run(&[&["switch", "--json"][..], args].concat(), "");
    assert!(!output.status.success(), "{output:?}");
    let value: Value =
        serde_json::from_slice(&output.stdout).unwrap_or_else(|_| panic!("{output:?}"));
    assert_eq!(value["ok"], false, "{value}");
    let text = s.run(&[&["switch"][..], args].concat(), "");
    assert!(!text.status.success(), "{text:?}");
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

fn lists_all_three_places() {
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
        &format!("[mcp_servers.codexone]\ncommand = {}\n", json!(exe_path())),
    );
    let report = switch(&sandbox, &[]);
    assert_eq!(report["places"].as_array().unwrap().len(), 3, "{report}");
    let user = place(&report, "Claude Code", "all projects");
    assert!(moved(user, "github"), "{user}");
    assert_eq!(user["blocked"], Value::Null);
    let project = place(&report, "Claude Code", "this project");
    assert!(moved(project, "local"), "{project}");
    let codex = place(&report, "Codex", "all projects");
    assert!(moved(codex, "codexone"), "{codex}");
}

fn explains_project_servers_saved_for_another_folder() {
    let sandbox = Sandbox::new();
    let parent = sandbox.0.path().to_str().unwrap();
    write_claude(
        &sandbox,
        &json!({
            "mcpServers": {"shared": server()},
            "projects": {parent: {"mcpServers": {"parent_only": server()}}}
        }),
    );
    let report = switch(&sandbox, &[]);
    let user = place(&report, "Claude Code", "all projects");
    assert!(moved(user, "shared"));
    assert_eq!(report["places"].as_array().unwrap().len(), 1);
    let hint = "bloody-tools --root DIR switch";
    let text = String::from_utf8(sandbox.run(&["switch"], "").stdout).unwrap();
    assert!(text.contains(hint), "{text}");
    assert!(!text.contains("parent_only"));
    assert!(!report.to_string().contains("parent_only"));
    assert!(report["warning"].as_str().is_some_and(|s| s.contains(hint)));
    assert!(switch(&sandbox, &["--only", "codex"])["warning"].is_null());

    let here = sandbox.path("work");
    write_claude(
        &sandbox,
        &json!({"projects": {
            parent: {"mcpServers": {"parent_only": server()}},
            here.to_str().unwrap(): {"mcpServers": {}}
        }}),
    );
    let empty = switch(&sandbox, &[]);
    assert!(empty["places"].as_array().unwrap().is_empty());
    assert!(empty["warning"].as_str().is_some_and(|s| s.contains(hint)));

    write_claude(
        &sandbox,
        &json!({"projects": {
            parent: {"mcpServers": {"parent_only": server()}},
            here.to_str().unwrap(): {"mcpServers": {"local": server()}}
        }}),
    );
    let report = switch(&sandbox, &[]);
    let project = place(&report, "Claude Code", "this project");
    assert!(moved(project, "local"));
    assert!(report["warning"].is_null());

    write_claude(
        &sandbox,
        &json!({"projects": {parent: {"mcpServers": {
            "bloody-tools-project": {"command": "bloody-tools", "args": ["mcp"]}
        }}}}),
    );
    assert!(switch(&sandbox, &[])["warning"].is_null());
    let text = String::from_utf8(sandbox.run(&["switch"], "").stdout).unwrap();
    assert!(!text.contains(hint), "{text}");
}

fn switch_rejects_options_it_cannot_carry_over() {
    let sandbox = Sandbox::new();
    for flag in [
        "--allow-write",
        "--allow-git",
        "--allow-system",
        "--allow-browser",
        "--browser=missing",
        "--blood=missing",
        "--catalog=missing",
    ] {
        let error = switch_error(&sandbox, &[flag]);
        let message = error["error"]["message"].as_str().unwrap();
        assert!(message.contains("switch"), "{message}");
        assert!(
            message.contains(flag.split('=').next().unwrap()),
            "{message}"
        );
    }
}

fn stays_with_a_reason() {
    let sandbox = Sandbox::new();
    let mut servers = json!({
        "web": {"url": "https://example.invalid/?key=SENTINEL-url"},
        "webtype": {"command": exe_path(), "type": "http"},
        "off": server(),
        "unknown": {"command": exe_path(), "timeout": "SENTINEL-timeout"},
        "varvalue": {"command": exe_path(), "env": {"TOKEN": "prefix-${SENTINEL-var}"}},
        "numvalue": {"command": exe_path(), "env": {"COUNT": 3}},
        "pathvalue": {"command": exe_path(), "env": {"PATH": "SENTINEL-path"}},
        "playwright": {"command": exe_path(), "args": ["-y", "@playwright/mcp@latest"]},
        "chromedev": {"command": exe_path(), "args": ["chrome-devtools-mcp"]},
        "kept": server()
    });
    if cfg!(windows) {
        servers["pathcase"] = json!({"command": exe_path(), "env": {"Path": "SENTINEL-Path"}});
    }
    write_claude(
        &sandbox,
        &json!({
            "mcpServers": servers,
            "projects": {
                "C:\\unrelated": {
                    "mcpServers": {},
                    "disabledMcpServers": ["off"]
                }
            }
        }),
    );
    write_codex(
        &sandbox,
        &format!(
            r#"
[mcp_servers.turnedoff]
command = {}
enabled = false
[mcp_servers.badsetting]
command = {}
enabled_tools = ["SENTINEL-tools"]
[mcp_servers.sharedhome]
command = {}
env_vars = ["HOME"]
"#,
            json!(exe_path()),
            json!(exe_path()),
            json!(exe_path())
        ),
    );
    let report = switch(&sandbox, &["--keep", "kept"]);
    let user = place(&report, "Claude Code", "all projects");
    let web = "it is a web server, and Bloody Tools runs programs on this computer only";
    assert_eq!(stayed(user, "web").as_deref(), Some(web));
    assert_eq!(stayed(user, "webtype").as_deref(), Some(web));
    assert_eq!(stayed(user, "off").as_deref(), Some("it is turned off"));
    assert_eq!(
        stayed(user, "unknown").as_deref(),
        Some("it uses the setting `timeout`, which Bloody Tools cannot carry over")
    );
    assert_eq!(
        stayed(user, "varvalue").as_deref(),
        Some("it sets TOKEN, and its value uses a variable Bloody Tools cannot fill in")
    );
    assert_eq!(
        stayed(user, "numvalue").as_deref(),
        Some("it sets COUNT, and its value is not text")
    );
    assert_eq!(
        stayed(user, "pathvalue").as_deref(),
        Some("it sets PATH, which every server would then get")
    );
    if cfg!(windows) {
        assert_eq!(
            stayed(user, "pathcase").as_deref(),
            Some("it sets Path, which every server would then get")
        );
    }
    let browser = "it keeps a browser open, and Bloody Tools closes idle servers";
    assert_eq!(stayed(user, "playwright").as_deref(), Some(browser));
    assert_eq!(stayed(user, "chromedev").as_deref(), Some(browser));
    assert_eq!(
        stayed(user, "kept").as_deref(),
        Some("you asked to keep it")
    );
    let codex = place(&report, "Codex", "all projects");
    assert_eq!(
        stayed(codex, "turnedoff").as_deref(),
        Some("it is turned off")
    );
    assert_eq!(
        stayed(codex, "badsetting").as_deref(),
        Some("it uses the setting `enabled_tools`, which Bloody Tools cannot carry over")
    );
    assert_eq!(
        stayed(codex, "sharedhome").as_deref(),
        Some("it sets HOME, which every server would then get")
    );
}

fn only_one_client() {
    let sandbox = Sandbox::new();
    fs::write(sandbox.path("claude/.claude.json"), "{broken").unwrap();
    write_codex(
        &sandbox,
        &format!("[mcp_servers.codexone]\ncommand = {}\n", json!(exe_path())),
    );
    let report = switch(&sandbox, &["--only", "codex"]);
    let places = report["places"].as_array().unwrap();
    assert_eq!(places.len(), 1, "{report}");
    assert_eq!(places[0]["client"], "Codex");
    assert!(moved(&places[0], "codexone"));

    let sandbox = Sandbox::new();
    write_claude(&sandbox, &json!({"mcpServers": {"github": server()}}));
    fs::write(sandbox.path("codex/config.toml"), "not = [").unwrap();
    let report = switch(&sandbox, &["--only=claude"]);
    let places = report["places"].as_array().unwrap();
    assert_eq!(places.len(), 1, "{report}");
    assert_eq!(places[0]["client"], "Claude Code");
    assert!(moved(&places[0], "github"));

    let sandbox = Sandbox::new();
    write_claude(&sandbox, &json!({"mcpServers": {"github": server()}}));
    let error = switch_error(&sandbox, &["--only", "other"]);
    let message = error["error"]["message"].as_str().unwrap();
    assert!(
        message.contains("claude") && message.contains("codex"),
        "{error}"
    );
}

fn piped_yes_changes_nothing() {
    let sandbox = Sandbox::new();
    write_claude(&sandbox, &json!({"mcpServers": {"github": server()}}));
    let before = snapshot(&sandbox);
    let output = sandbox.run(&["switch"], "y\n");
    assert!(output.status.success(), "{output:?}");
    assert_eq!(output.status.code(), Some(0));
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(text.contains("Claude Code, all projects"), "{text}");
    assert!(text.contains("Can move"), "{text}");
    assert!(text.contains("github"), "{text}");
    assert!(text.contains("Nothing was changed."), "{text}");
    assert_eq!(snapshot(&sandbox), before);
    let report = switch(&sandbox, &[]);
    assert!(moved(
        place(&report, "Claude Code", "all projects"),
        "github"
    ));
}

fn official_memory_is_listed_as_itself() {
    let sandbox = Sandbox::new();
    let bin = sandbox.path("bin");
    fs::create_dir_all(&bin).unwrap();
    let exe = env::current_exe().unwrap();
    #[cfg(windows)]
    {
        fs::copy(&exe, bin.join("npx.exe")).unwrap();
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let target = bin.join("npx");
        fs::copy(&exe, &target).unwrap();
        fs::set_permissions(&target, fs::Permissions::from_mode(0o755)).unwrap();
    }
    write_claude(
        &sandbox,
        &json!({"mcpServers": {
            "memory": {
                "command": "npx",
                "args": ["-y", "@modelcontextprotocol/server-memory"]
            }
        }}),
    );
    let report = switch(&sandbox, &[]);
    let user = place(&report, "Claude Code", "all projects");
    assert!(moved(user, "memory"), "{user}");
    assert!(stayed(user, "memory").is_none(), "{user}");
}

fn project_bloody_tools_blocks_user_place() {
    let sandbox = Sandbox::new();
    let root = sandbox.path("work");
    write_claude(
        &sandbox,
        &json!({
            "mcpServers": {"github": server()},
            "projects": {
                root.to_str().unwrap(): {"mcpServers": {"local": server()}},
                "C:\\elsewhere\\other-project": {"mcpServers": {"bloody-tools": server()}}
            }
        }),
    );
    let report = switch(&sandbox, &[]);
    let user = place(&report, "Claude Code", "all projects");
    let blocked = user["blocked"].as_str().unwrap_or_else(|| panic!("{user}"));
    assert!(blocked.contains("other-project"), "{blocked}");
    assert!(!moved(user, "github"), "{user}");
    assert_eq!(
        stayed(user, "github").as_deref(),
        Some("nothing here can move")
    );
    let project = place(&report, "Claude Code", "this project");
    assert_eq!(project["blocked"], Value::Null, "{project}");
    assert!(moved(project, "local"), "{project}");
}

fn settings_that_cannot_be_edited_exactly_block_the_place() {
    let sandbox = Sandbox::new();
    write_codex(
        &sandbox,
        &format!(
            "mcp_servers.bloody-tools.command = \"bloody-tools\"\nmcp_servers.bloody-tools.args = [\"mcp\"]\n\n[mcp_servers.docs]\ncommand = {}\n",
            json!(exe_path())
        ),
    );
    let report = switch(&sandbox, &[]);
    let codex = place(&report, "Codex", "all projects");
    let blocked = codex["blocked"]
        .as_str()
        .unwrap_or_else(|| panic!("{codex}"));
    assert!(blocked.contains("cannot be edited exactly"), "{blocked}");
    assert!(blocked.contains("bloody-tools setup"), "{blocked}");
    assert!(!moved(codex, "docs"), "{codex}");
}

fn an_entry_named_bloody_tools_may_be_another_program() {
    let sandbox = Sandbox::new();
    write_claude(
        &sandbox,
        &json!({"mcpServers": {"bloody-tools": {"command": exe_path()}, "github": server()}}),
    );
    let report = switch(&sandbox, &[]);
    let user = place(&report, "Claude Code", "all projects");
    assert_eq!(
        user["blocked"], "its entry `bloody-tools` runs another program",
        "{user}"
    );
    assert!(!moved(user, "github"), "{user}");

    write_claude(
        &sandbox,
        &json!({"mcpServers": {"bloody-tools": {"command": "bloody-toolset", "args": ["mcp"]}, "github": server()}}),
    );
    let report = switch(&sandbox, &[]);
    let user = place(&report, "Claude Code", "all projects");
    assert_eq!(
        user["blocked"], "its entry `bloody-tools` runs another program",
        "{user}"
    );

    write_claude(
        &sandbox,
        &json!({"mcpServers": {"bloody-tools": {"command": "bloody-tools", "args": ["mcp"]}}}),
    );
    let report = switch(&sandbox, &[]);
    assert_eq!(
        report["places"],
        json!([]),
        "nothing but Bloody Tools itself"
    );
}

fn same_name_in_another_project_stays() {
    let sandbox = Sandbox::new();
    let root = sandbox.path("work");
    write_claude(
        &sandbox,
        &json!({
            "mcpServers": {"github": server()},
            "projects": {root.to_str().unwrap(): {"mcpServers": {"github": server()}}}
        }),
    );
    let report = switch(&sandbox, &[]);
    let user = place(&report, "Claude Code", "all projects");
    assert!(!moved(user, "github"), "{user}");
    assert_eq!(
        stayed(user, "github").as_deref(),
        Some("another project has its own server with the same name")
    );
    let project = place(&report, "Claude Code", "this project");
    assert!(!moved(project, "github"), "{project}");
    assert_eq!(
        stayed(project, "github").as_deref(),
        Some("you also have a server with the same name for all projects")
    );
}

fn a_bloody_tools_that_is_turned_off_takes_no_servers() {
    let sandbox = Sandbox::new();
    write_claude(
        &sandbox,
        &json!({
            "mcpServers": {"github": server()},
            "projects": {"C:\\unrelated": {"disabledMcpServers": ["bloody-tools"]}}
        }),
    );
    write_codex(
        &sandbox,
        &format!(
            "[mcp_servers.bloody-tools]\ncommand = \"bloody-tools\"\nargs = [\"mcp\"]\nenabled = false\n[mcp_servers.github]\ncommand = {}\n",
            json!(exe_path())
        ),
    );
    let report = switch(&sandbox, &[]);
    let user = place(&report, "Claude Code", "all projects");
    assert_eq!(user["blocked"], "`bloody-tools` is turned off in a project");
    let codex = place(&report, "Codex", "all projects");
    assert_eq!(codex["blocked"], "its Bloody Tools entry is turned off");
    for place in [user, codex] {
        assert!(!moved(place, "github"), "{place}");
    }
}

pub fn run() {
    lists_all_three_places();
    explains_project_servers_saved_for_another_folder();
    switch_rejects_options_it_cannot_carry_over();
    stays_with_a_reason();
    only_one_client();
    piped_yes_changes_nothing();
    official_memory_is_listed_as_itself();
    project_bloody_tools_blocks_user_place();
    settings_that_cannot_be_edited_exactly_block_the_place();
    an_entry_named_bloody_tools_may_be_another_program();
    a_bloody_tools_that_is_turned_off_takes_no_servers();
    same_name_in_another_project_stays();
    foreign_catalog_or_root_blocks_place();
    unreadable_settings_block_only_that_client();
    unsafe_file_blocks_only_that_client();
    not_available_to_agents();
    keep_with_an_unknown_name_is_an_error();
    settings_values_never_appear();
    project_path_through_link_matches_workspace();
    duplicate_catalog_or_missing_mcp_or_remote_env_blocks_place();
    browser_server_command_and_package_flag_stay();
    a_remote_type_in_a_bloody_tools_entry_blocks_the_place();
}

fn foreign_catalog_or_root_blocks_place() {
    let sandbox = Sandbox::new();
    write_claude(
        &sandbox,
        &json!({"mcpServers": {
            "bloody-tools": {"command": exe_path(), "args": ["--catalog", "/elsewhere.json", "mcp"]},
            "github": server()
        }}),
    );
    let report = switch(&sandbox, &[]);
    let user = place(&report, "Claude Code", "all projects");
    let blocked = user["blocked"].as_str().unwrap_or_else(|| panic!("{user}"));
    assert!(blocked.contains("catalog"), "{blocked}");
    assert_eq!(
        stayed(user, "github").as_deref(),
        Some("nothing here can move")
    );

    let sandbox = Sandbox::new();
    write_claude(
        &sandbox,
        &json!({"mcpServers": {
            "bloody-tools": {"command": exe_path(), "args": ["--root", "/elsewhere", "mcp"]},
            "github": server()
        }}),
    );
    let report = switch(&sandbox, &[]);
    let user = place(&report, "Claude Code", "all projects");
    let blocked = user["blocked"].as_str().unwrap_or_else(|| panic!("{user}"));
    assert!(blocked.contains("--root"), "{blocked}");

    let sandbox = Sandbox::new();
    write_codex(
        &sandbox,
        &format!(
            r#"
[mcp_servers.bloody-tools]
command = {}
args = ["mcp"]
default_tools_approval_mode = "never"
[mcp_servers.github]
command = {}
"#,
            json!(exe_path()),
            json!(exe_path())
        ),
    );
    let report = switch(&sandbox, &[]);
    let codex = place(&report, "Codex", "all projects");
    let blocked = codex["blocked"]
        .as_str()
        .unwrap_or_else(|| panic!("{codex}"));
    assert!(blocked.contains("default_tools_approval_mode"), "{blocked}");
    assert_eq!(
        stayed(codex, "github").as_deref(),
        Some("nothing here can move")
    );
}

fn a_remote_type_in_a_bloody_tools_entry_blocks_the_place() {
    let sandbox = Sandbox::new();
    write_claude(
        &sandbox,
        &json!({"mcpServers": {
            "bloody-tools": {"type": "http", "command": exe_path(), "args": ["mcp"]},
            "github": server()
        }}),
    );
    let report = switch(&sandbox, &[]);
    let user = place(&report, "Claude Code", "all projects");
    let blocked = user["blocked"].as_str().unwrap_or_else(|| panic!("{user}"));
    assert!(blocked.contains("stdio"), "{blocked}");
    assert!(!moved(user, "github"), "{user}");
    assert_eq!(
        stayed(user, "github").as_deref(),
        Some("nothing here can move")
    );
}

fn unreadable_settings_block_only_that_client() {
    let sandbox = Sandbox::new();
    write_claude(&sandbox, &json!({"mcpServers": {"github": server()}}));
    write_codex(&sandbox, "not = [");
    let report = switch(&sandbox, &[]);
    let codex = place(&report, "Codex", "all projects");
    let blocked = codex["blocked"]
        .as_str()
        .unwrap_or_else(|| panic!("{codex}"));
    assert!(blocked.contains("Codex stays as it is"), "{blocked}");
    assert!(blocked.contains("bloody-tools setup"), "{blocked}");
    let user = place(&report, "Claude Code", "all projects");
    assert!(moved(user, "github"), "{user}");

    let sandbox = Sandbox::new();
    write_claude(&sandbox, &json!({"mcpServers": {"github": server()}}));
    fs::write(sandbox.path("claude/.claude.json"), "{broken").unwrap();
    write_codex(
        &sandbox,
        &format!("[mcp_servers.codexone]\ncommand = {}\n", json!(exe_path())),
    );
    let report = switch(&sandbox, &[]);
    let user = place(&report, "Claude Code", "all projects");
    let blocked = user["blocked"].as_str().unwrap_or_else(|| panic!("{user}"));
    assert!(blocked.contains("Claude Code stays as it is"), "{blocked}");
    assert!(blocked.contains("bloody-tools setup"), "{blocked}");
    let codex = place(&report, "Codex", "all projects");
    assert!(moved(codex, "codexone"), "{codex}");
}

fn unsafe_file_blocks_only_that_client() {
    let sandbox = Sandbox::new();
    write_claude(&sandbox, &json!({"mcpServers": {"github": server()}}));
    write_codex(
        &sandbox,
        &format!("[mcp_servers.codexone]\ncommand = {}\n", json!(exe_path())),
    );
    let codex_file = sandbox.path("codex/config.toml");
    let original = fs::metadata(&codex_file).unwrap().permissions();
    let mut readonly = original.clone();
    readonly.set_readonly(true);
    fs::set_permissions(&codex_file, readonly).unwrap();
    let report = switch(&sandbox, &[]);
    fs::set_permissions(&codex_file, original).unwrap();
    let codex = place(&report, "Codex", "all projects");
    let blocked = codex["blocked"]
        .as_str()
        .unwrap_or_else(|| panic!("{codex}"));
    assert!(blocked.contains("read-only"), "{blocked}");
    assert!(blocked.contains("bloody-tools setup"), "{blocked}");
    let user = place(&report, "Claude Code", "all projects");
    assert!(moved(user, "github"), "{user}");

    #[cfg(unix)]
    {
        let sandbox = Sandbox::new();
        write_claude(&sandbox, &json!({"mcpServers": {"github": server()}}));
        write_codex(
            &sandbox,
            &format!("[mcp_servers.codexone]\ncommand = {}\n", json!(exe_path())),
        );
        fs::hard_link(
            sandbox.path("codex/config.toml"),
            sandbox.path("codex/config-second.toml"),
        )
        .unwrap();
        let report = switch(&sandbox, &[]);
        let codex = place(&report, "Codex", "all projects");
        let blocked = codex["blocked"]
            .as_str()
            .unwrap_or_else(|| panic!("{codex}"));
        assert!(blocked.contains("bloody-tools setup"), "{blocked}");
        let user = place(&report, "Claude Code", "all projects");
        assert!(moved(user, "github"), "{user}");
    }
}

fn not_available_to_agents() {
    let sandbox = Sandbox::new();
    let out = sandbox.run(&["rpc"], "{\"tool\":\"switch\"}\n");
    let error: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(error["ok"], false);
    let out = sandbox.run(&["call"], "{\"tool\":\"switch\"}\n");
    let error: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(error["ok"], false);
    let input = r#"{"jsonrpc":"2.0","method":"initialize","id":1,"params":{"protocolVersion":"2025-11-25"}}
{"jsonrpc":"2.0","method":"notifications/initialized"}
{"jsonrpc":"2.0","method":"tools/list","id":2}
{"jsonrpc":"2.0","method":"tools/call","id":3,"params":{"name":"switch","arguments":{}}}
{"jsonrpc":"2.0","method":"tools/call","id":4,"params":{"name":"bloody_tools_run","arguments":{"tool":"switch"}}}
"#;
    let out = sandbox.run(&["mcp", "--full"], input);
    let rows: Vec<Value> = String::from_utf8(out.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert!(rows[1]["result"]["tools"].is_array());
    assert!(!rows[1].to_string().contains("switch"));
    for row in [&rows[2], &rows[3]] {
        assert!(row["error"].is_object() || row["result"]["isError"] == true);
    }
}

fn keep_with_an_unknown_name_is_an_error() {
    let sandbox = Sandbox::new();
    write_claude(&sandbox, &json!({"mcpServers": {"my server": server()}}));
    // Bloody Tools' own short name is not the name in the settings.
    switch_error(&sandbox, &["--keep", "my-server"]);
    let error = switch_error(&sandbox, &["--keep", "missing"]);
    let message = error["error"]["message"].as_str().unwrap();
    assert!(message.contains("No server is named"), "{message}");
    assert!(message.contains("missing"), "{message}");
}

fn settings_values_never_appear() {
    let sandbox = Sandbox::new();
    write_claude(
        &sandbox,
        &json!({
            "mcpServers": {
                "moving": {"command": exe_path(), "args": ["--peer", "SENTINEL-arg"], "env": {"API_KEY": "SENTINEL-key"}},
                "hiddenvalue": {"command": exe_path(), "timeout": "SENTINEL-timeout"},
                "badvalue": {"command": exe_path(), "env": {"TOKEN": "prefix-${SENTINEL-var}"}},
                "web": {"url": "https://example.invalid/?key=SENTINEL-url"}
            }
        }),
    );
    write_codex(
        &sandbox,
        &format!(
            r#"
[mcp_servers.codexmove]
command = {}
env = {{ CODEX_KEY = "SENTINEL-codex" }}
"#,
            json!(exe_path())
        ),
    );
    let before = snapshot(&sandbox);
    let report = switch(&sandbox, &[]);
    let user = place(&report, "Claude Code", "all projects");
    assert!(moved(user, "moving"), "{user}");
    let codex = place(&report, "Codex", "all projects");
    assert!(moved(codex, "codexmove"), "{codex}");
    assert_eq!(snapshot(&sandbox), before);
}

fn link_folder(from: &std::path::Path, to: &std::path::Path) {
    #[cfg(unix)]
    std::os::unix::fs::symlink(to, from).unwrap();
    #[cfg(windows)]
    assert!(
        std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .args([from, to])
            .output()
            .unwrap()
            .status
            .success()
    );
}

fn project_path_through_link_matches_workspace() {
    let sandbox = Sandbox::new();
    let work = sandbox.path("work");
    let link = sandbox.path("work-link");
    link_folder(&link, &work);
    write_claude(
        &sandbox,
        &json!({
            "projects": {link.to_str().unwrap(): {"mcpServers": {"local": server()}}}
        }),
    );
    let report = switch(&sandbox, &[]);
    let project = place(&report, "Claude Code", "this project");
    assert!(moved(project, "local"), "{project}");
}

fn duplicate_catalog_or_missing_mcp_or_remote_env_blocks_place() {
    let sandbox = Sandbox::new();
    let out = sandbox.out();
    fs::create_dir_all(&out).unwrap();
    let own = out.join("catalog-1.json");
    fs::write(out.join("manifest-1.json"), r#"{"version":1,"servers":{}}"#).unwrap();
    fs::write(&own, r#"{"version":1,"servers":{}}"#).unwrap();
    write_claude(
        &sandbox,
        &json!({"mcpServers": {
            "bloody-tools": {
                "command": exe_path(),
                "args": ["--catalog", "/foreign.json", "--catalog", own.to_str().unwrap(), "mcp"]
            },
            "github": server()
        }}),
    );
    let report = switch(&sandbox, &[]);
    let user = place(&report, "Claude Code", "all projects");
    assert!(user["blocked"].is_string(), "{user}");

    let sandbox = Sandbox::new();
    write_claude(
        &sandbox,
        &json!({"mcpServers": {
            "bloody-tools": {"command": "bloody-tools", "args": []},
            "github": server()
        }}),
    );
    let report = switch(&sandbox, &[]);
    let user = place(&report, "Claude Code", "all projects");
    assert!(user["blocked"].is_string(), "{user}");

    let sandbox = Sandbox::new();
    write_codex(
        &sandbox,
        &format!(
            "[mcp_servers.bloody-tools]\ncommand = \"bloody-tools\"\nargs = [\"mcp\"]\nenv_vars = [{{ name = \"TOKEN\", source = \"remote\" }}]\n[mcp_servers.github]\ncommand = {}\n",
            json!(exe_path())
        ),
    );
    let report = switch(&sandbox, &[]);
    let codex = place(&report, "Codex", "all projects");
    assert!(codex["blocked"].is_string(), "{codex}");
}

fn browser_server_command_and_package_flag_stay() {
    let sandbox = Sandbox::new();
    let bin = sandbox.path("bin");
    fs::create_dir_all(&bin).unwrap();
    let exe = env::current_exe().unwrap();
    #[cfg(windows)]
    let cmd_name = "chrome-devtools-mcp.exe";
    #[cfg(unix)]
    let cmd_name = "chrome-devtools-mcp";
    let cmd_path = bin.join(cmd_name);
    fs::copy(&exe, &cmd_path).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&cmd_path, fs::Permissions::from_mode(0o755)).unwrap();
    }
    write_claude(
        &sandbox,
        &json!({"mcpServers": {
            "devtools": {"command": "chrome-devtools-mcp"},
            "pw": {"command": exe_path(), "args": ["--package=@playwright/mcp@latest"]}
        }}),
    );
    let report = switch(&sandbox, &[]);
    let user = place(&report, "Claude Code", "all projects");
    let browser = "it keeps a browser open, and Bloody Tools closes idle servers";
    assert_eq!(stayed(user, "devtools").as_deref(), Some(browser));
    assert_eq!(stayed(user, "pw").as_deref(), Some(browser));
}
