//! Tests for starting servers, the catalog and the new entry.
use crate::sandbox::Sandbox;
use serde_json::value::RawValue;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, env, fs, path::PathBuf, sync::Mutex};

static TRACKED: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

fn track(sandbox: &Sandbox) {
    TRACKED.lock().unwrap().push(sandbox.path("work"));
}

fn bloody_tools_exe() -> String {
    env::var("BLOODY_TOOLS_TEST_BIN").unwrap_or_else(|_| env!("CARGO_BIN_EXE_bloody-tools").into())
}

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

fn no_key_in_out(sandbox: &Sandbox) {
    let dir = sandbox.out();
    let mut stack = vec![dir];
    while let Some(path) = stack.pop() {
        let Ok(entries) = fs::read_dir(&path) else {
            continue;
        };
        for entry in entries {
            let entry = entry.unwrap();
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if path
                .components()
                .any(|c| c.as_os_str().to_string_lossy().starts_with("switch-"))
            {
                continue;
            } else {
                let bytes = fs::read(&path).unwrap();
                assert!(
                    !bytes.windows(8).any(|w| w == b"SENTINEL"),
                    "a key leaked into {}",
                    path.display()
                );
            }
        }
    }
}

fn catalog_text(report: &Value, client: &str, where_: &str) -> Option<String> {
    let place = place(report, client, where_);
    let path = place["catalog"].as_str()?;
    Some(fs::read_to_string(path).unwrap_or_else(|_| panic!("missing catalog {path}")))
}

fn raw_servers(text: &str) -> BTreeMap<String, String> {
    #[derive(serde::Deserialize)]
    struct Doc {
        servers: BTreeMap<String, Box<RawValue>>,
    }
    let doc: Doc = serde_json::from_str(text).unwrap();
    doc.servers
        .into_iter()
        .map(|(k, v)| (k, v.get().to_owned()))
        .collect()
}

fn write_previous(
    sandbox: &Sandbox,
    count: usize,
    tools_each: usize,
    extra_resources: bool,
) -> PathBuf {
    let out = sandbox.out();
    fs::create_dir_all(&out).unwrap();
    let exe = peer_exe();
    let mut catalog_servers = BTreeMap::new();
    let mut manifest_servers = BTreeMap::new();
    for s in 0..count {
        let alias = format!("old{s}");
        let tools: Vec<String> = (0..tools_each).map(|t| format!("t{t}")).collect();
        let mut tool_map = serde_json::Map::new();
        for tool in &tools {
            tool_map.insert(
                tool.clone(),
                json!({"name": tool, "description": "Old",
                    "inputSchema": {"type": "object"},
                    "annotations": {"readOnlyHint": true}}),
            );
        }
        let mut server = json!({
            "server_name": alias, "command": exe, "args": ["--peer", alias],
            "allow": tools, "tools": tool_map,
            "timeout_ms": 15000, "idle_ms": 5000, "pass_env": [],
        });
        let mut source = json!({
            "server_name": alias, "command": exe, "args": ["--peer", alias],
            "allow": tools, "tools": {},
            "timeout_ms": 15000, "idle_ms": 5000, "pass_env": [],
        });
        if extra_resources {
            server["extras"] = json!(true);
            server["offered"] = json!({
                "resources": {"file:///a.txt": {"uri": "file:///a.txt", "name": "a"}}
            });
            source["extras"] = json!(true);
        }
        catalog_servers.insert(alias.clone(), server);
        manifest_servers.insert(alias, source);
    }
    let catalog = out.join("catalog-1.json");
    let manifest = out.join("manifest-1.json");
    fs::write(
        &catalog,
        json!({"version": 1, "servers": catalog_servers}).to_string(),
    )
    .unwrap();
    fs::write(
        &manifest,
        json!({"version": 1, "servers": manifest_servers}).to_string(),
    )
    .unwrap();
    catalog
}
fn with_bloody_tools_entry(_sandbox: &Sandbox, catalog: &str, env: Option<Value>) -> Value {
    let mut entry = json!({"type": "stdio", "command": bloody_tools_exe(),
        "args": ["--catalog", catalog, "mcp"]});
    if let Some(env) = env {
        entry["env"] = env;
    }
    json!({"mcpServers": {"bloody-tools": entry}})
}

fn server_gets_its_own_key_only() {
    let sandbox = Sandbox::new();
    track(&sandbox);
    let mut a = peer("a", &["keys"]);
    a["env"] = json!({"KEY_A": "SENTINEL-a"});
    let mut b = peer("b", &["keys"]);
    b["env"] = json!({"KEY_B": "SENTINEL-b"});
    write_claude(&sandbox, &json!({"mcpServers": {"a": a, "b": b}}));
    let (out, report) = switch_yes(&sandbox, &[]);
    assert_eq!(out.status.code(), Some(0), "{report}");
    let user = place(&report, "Claude Code", "all projects");
    assert_eq!(moved_names(user).len(), 2, "{user}");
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
    let a_lines = blocks.get("a").unwrap_or_else(|| panic!("{log}"));
    let b_lines = blocks.get("b").unwrap_or_else(|| panic!("{log}"));
    let ha = hash_hex("SENTINEL-a");
    let hb = hash_hex("SENTINEL-b");
    assert!(
        a_lines.iter().any(|l| l == &format!("env KEY_A {ha}")),
        "{log}"
    );
    assert!(!a_lines.iter().any(|l| l.contains("KEY_B")), "{log}");
    assert!(
        b_lines.iter().any(|l| l == &format!("env KEY_B {hb}")),
        "{log}"
    );
    assert!(!b_lines.iter().any(|l| l.contains("KEY_A")), "{log}");
    no_key_in_out(&sandbox);
}

fn same_key_name_two_values() {
    let sandbox = Sandbox::new();
    track(&sandbox);
    let mut a = peer("a", &["keys"]);
    a["env"] = json!({"API_KEY": "SENTINEL-a"});
    let mut b = peer("b", &["keys"]);
    b["env"] = json!({"API_KEY": "SENTINEL-b"});
    let mut c = peer("c", &["keys"]);
    c["env"] = json!({"API_KEY": "SENTINEL-a"});
    write_claude(&sandbox, &json!({"mcpServers": {"a": a, "b": b, "c": c}}));
    let (out, report) = switch_yes(&sandbox, &[]);
    assert_eq!(out.status.code(), Some(0), "{report}");
    let user = place(&report, "Claude Code", "all projects");
    assert!(moved_names(user).contains(&"a".to_owned()), "{user}");
    assert!(moved_names(user).contains(&"c".to_owned()), "{user}");
    assert_eq!(
        stayed(user, "b").as_deref(),
        Some("another server uses API_KEY with a different value"),
        "{user}"
    );
    let log = events(&sandbox);
    assert!(log.contains("start a"), "{log}");
    assert!(!log.contains("start b"), "{log}");
    no_key_in_out(&sandbox);

    let sandbox = Sandbox::new();
    track(&sandbox);
    let catalog = write_previous(&sandbox, 1, 1, false);
    let mut settings = with_bloody_tools_entry(
        &sandbox,
        catalog.to_str().unwrap(),
        Some(json!({"API_KEY": "SENTINEL-old"})),
    );
    let mut new = peer("newserver", &["keys"]);
    new["env"] = json!({"API_KEY": "SENTINEL-new"});
    settings["mcpServers"]["newserver"] = new;
    write_claude(&sandbox, &settings);
    let (out, report) = switch_yes(&sandbox, &[]);
    assert_eq!(out.status.code(), Some(0), "{report}");
    let user = place(&report, "Claude Code", "all projects");
    assert_eq!(
        stayed(user, "newserver").as_deref(),
        Some("another server uses API_KEY with a different value"),
        "{user}"
    );
    assert!(!events(&sandbox).contains("start newserver"));
    no_key_in_out(&sandbox);
}

fn one_dead_server_does_not_stop_the_rest() {
    let sandbox = Sandbox::new();
    track(&sandbox);
    write_claude(
        &sandbox,
        &json!({"mcpServers": {
            "dead": peer("dead", &["dead"]),
            "empty": peer("empty", &["no-tools"]),
            "alive": peer("alive", &[])
        }}),
    );
    let (out, report) = switch_yes(&sandbox, &[]);
    assert_eq!(out.status.code(), Some(0), "{report}");
    let user = place(&report, "Claude Code", "all projects");
    assert_eq!(
        stayed(user, "dead").as_deref(),
        Some("it did not start"),
        "{user}"
    );
    assert_eq!(
        stayed(user, "empty").as_deref(),
        Some("it has no tools"),
        "{user}"
    );
    assert_eq!(moved_names(user), vec!["alive".to_owned()], "{user}");
    let catalog = catalog_text(&report, "Claude Code", "all projects").unwrap();
    let servers: Value = serde_json::from_str(&catalog).unwrap();
    assert!(servers["servers"]["alive"].is_object(), "{catalog}");
    assert!(servers["servers"]["dead"].is_null(), "{catalog}");
    no_key_in_out(&sandbox);
}

fn leaky_server_does_not_leak() {
    let sandbox = Sandbox::new();
    track(&sandbox);
    let mut server = peer("leaky", &["leaky"]);
    server["env"] = json!({"API_KEY": "SENTINEL-leak"});
    write_claude(&sandbox, &json!({"mcpServers": {"leaky": server}}));
    let (out, report) = switch_yes(&sandbox, &[]);
    assert_eq!(out.status.code(), Some(0), "{report}");
    let user = place(&report, "Claude Code", "all projects");
    assert_eq!(
        stayed(user, "leaky").as_deref(),
        Some("it did not start"),
        "{user}"
    );
    no_key_in_out(&sandbox);
}

fn moved_servers_get_long_limits() {
    let sandbox = Sandbox::new();
    track(&sandbox);
    write_claude(&sandbox, &json!({"mcpServers": {"a": peer("a", &[])}}));
    let (out, report) = switch_yes(&sandbox, &[]);
    assert_eq!(out.status.code(), Some(0), "{report}");
    let catalog = PathBuf::from(
        place(&report, "Claude Code", "all projects")["catalog"]
            .as_str()
            .unwrap(),
    );
    let manifest = catalog.parent().unwrap().join(
        catalog
            .file_name()
            .unwrap()
            .to_str()
            .unwrap()
            .replace("catalog-", "manifest-"),
    );
    let manifest: Value = serde_json::from_str(&fs::read_to_string(manifest).unwrap()).unwrap();
    assert_eq!(manifest["servers"]["a"]["timeout_ms"], 300000);
    assert_eq!(manifest["servers"]["a"]["idle_ms"], 60000);
    no_key_in_out(&sandbox);
}

fn earlier_servers_are_kept_and_not_started() {
    let sandbox = Sandbox::new();
    track(&sandbox);
    write_claude(&sandbox, &json!({"mcpServers": {"old": peer("old", &[])}}));
    let (out, report) = switch_yes(&sandbox, &[]);
    assert_eq!(out.status.code(), Some(0), "{report}");
    let first_catalog = catalog_text(&report, "Claude Code", "all projects").unwrap();
    let old_raw = raw_servers(&first_catalog)["old"].clone();
    let before = events(&sandbox);
    assert!(before.contains("start old"), "{before}");
    let catalog_path = place(&report, "Claude Code", "all projects")["catalog"]
        .as_str()
        .unwrap()
        .to_owned();
    let mut settings = with_bloody_tools_entry(&sandbox, &catalog_path, None);
    settings["mcpServers"]["fresh"] = peer("fresh", &[]);
    write_claude(&sandbox, &settings);
    let (out, report) = switch_yes(&sandbox, &[]);
    assert_eq!(out.status.code(), Some(0), "{report}");
    let user = place(&report, "Claude Code", "all projects");
    assert_eq!(moved_names(user), vec!["fresh".to_owned()], "{user}");
    let second_catalog = catalog_text(&report, "Claude Code", "all projects").unwrap();
    assert_eq!(raw_servers(&second_catalog)["old"], old_raw);
    let after = events(&sandbox);
    assert_eq!(
        after.matches("start old").count(),
        before.matches("start old").count()
    );
    assert!(after.contains("start fresh"), "{after}");
    no_key_in_out(&sandbox);
}

fn list_settings_are_kept() {
    let sandbox = Sandbox::new();
    track(&sandbox);
    let catalog = write_previous(&sandbox, 1, 1, false);
    let manifest = catalog.with_file_name("manifest-1.json");
    for path in [&catalog, &manifest] {
        let mut list: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
        list["max_live"] = json!(3);
        fs::write(path, list.to_string()).unwrap();
    }
    let mut settings = with_bloody_tools_entry(&sandbox, catalog.to_str().unwrap(), None);
    settings["mcpServers"]["fresh"] = peer("fresh", &[]);
    write_claude(&sandbox, &settings);
    let (out, report) = switch_yes(&sandbox, &[]);
    assert_eq!(out.status.code(), Some(0), "{report}");
    let new = place(&report, "Claude Code", "all projects")["catalog"]
        .as_str()
        .unwrap();
    for path in [new.to_owned(), new.replace("catalog-", "manifest-")] {
        let list: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
        assert_eq!(list["max_live"], 3, "{list}");
        assert!(list["servers"]["old0"].is_object(), "{list}");
        assert!(list["servers"]["fresh"].is_object(), "{list}");
    }
}

fn full_list_keeps_the_rest_out() {
    let sandbox = Sandbox::new();
    track(&sandbox);
    let catalog = write_previous(&sandbox, 15, 8, false);
    let mut settings = with_bloody_tools_entry(&sandbox, catalog.to_str().unwrap(), None);
    settings["mcpServers"]["big"] = peer("big", &["many"]);
    write_claude(&sandbox, &settings);
    let (out, report) = switch_yes(&sandbox, &[]);
    assert_eq!(out.status.code(), Some(0), "{report}");
    let user = place(&report, "Claude Code", "all projects");
    assert_eq!(
        stayed(user, "big").as_deref(),
        Some("Bloody Tools' list is full"),
        "{user}"
    );
    assert_eq!(user["catalog"], Value::Null, "{user}");
    no_key_in_out(&sandbox);

    let sandbox = Sandbox::new();
    track(&sandbox);
    let catalog = write_previous(&sandbox, 16, 1, false);
    let mut settings = with_bloody_tools_entry(&sandbox, catalog.to_str().unwrap(), None);
    settings["mcpServers"]["one-more"] = peer("one-more", &[]);
    write_claude(&sandbox, &settings);
    let (out, report) = switch_yes(&sandbox, &[]);
    assert_eq!(out.status.code(), Some(0), "{report}");
    let user = place(&report, "Claude Code", "all projects");
    assert_eq!(
        stayed(user, "one-more").as_deref(),
        Some("Bloody Tools' list is full"),
        "{user}"
    );
    no_key_in_out(&sandbox);
}

fn extras_move_and_bad_names_stay() {
    let sandbox = Sandbox::new();
    track(&sandbox);
    write_claude(
        &sandbox,
        &json!({"mcpServers": {
            "extras": peer("extras", &["extras"]),
            "badprompt": peer("badprompt", &["bad-prompt"]),
            "spacetool": peer("spacetool", &["bad-tool"]),
            "longtool": peer("longtool", &["long-tool"]),
        }}),
    );
    let (out, report) = switch_yes(&sandbox, &[]);
    assert_eq!(out.status.code(), Some(0), "{report}");
    let user = place(&report, "Claude Code", "all projects");
    assert_eq!(moved_names(user), vec!["extras".to_owned()], "{user}");
    let catalog = catalog_text(&report, "Claude Code", "all projects").unwrap();
    let servers: Value = serde_json::from_str(&catalog).unwrap();
    let entry = &servers["servers"]["extras"];
    assert_eq!(entry["extras"], true, "{catalog}");
    assert!(
        entry["offered"]["prompts"]["hello"].is_object(),
        "{catalog}"
    );
    assert!(
        entry["offered"]["resources"]["file:///a.txt"].is_object(),
        "{catalog}"
    );
    let reason = stayed(user, "badprompt").unwrap();
    assert!(
        reason.contains("prompt") || reason.contains("Invalid"),
        "{reason}"
    );
    let reason = stayed(user, "spacetool").unwrap();
    assert!(reason.contains("bad tool"), "{reason}");
    let reason = stayed(user, "longtool").unwrap();
    assert!(reason.contains("128"), "{reason}");
    no_key_in_out(&sandbox);

    let sandbox = Sandbox::new();
    track(&sandbox);
    let catalog = write_previous(&sandbox, 1, 1, true);
    let mut settings = with_bloody_tools_entry(&sandbox, catalog.to_str().unwrap(), None);
    settings["mcpServers"]["clash"] = peer("clash", &["extras"]);
    write_claude(&sandbox, &settings);
    let (out, report) = switch_yes(&sandbox, &[]);
    assert_eq!(out.status.code(), Some(0), "{report}");
    let user = place(&report, "Claude Code", "all projects");
    let reason = stayed(user, "clash").unwrap();
    assert!(reason.contains("file:///a.txt"), "{reason}");
    no_key_in_out(&sandbox);
}

fn new_entry_is_tested_first() {
    let sandbox = Sandbox::new();
    track(&sandbox);
    let settings = json!({"mcpServers": {
        "bloody-tools": {
            "type": "stdio",
            "command": bloody_tools_exe(),
            "args": ["mcp"],
            "env": {"BAD=NAME": "SENTINEL-env"}
        },
        "mover": peer("mover", &[])
    }});
    write_claude(&sandbox, &settings);
    let before = fs::read(sandbox.path("claude/.claude.json")).unwrap();
    let (out, report) = switch_yes(&sandbox, &[]);
    assert_eq!(out.status.code(), Some(2), "{report}");
    let user = place(&report, "Claude Code", "all projects");
    assert_eq!(user["failed"], true, "{user}");
    assert_eq!(
        user["blocked"], "the new Bloody Tools entry did not pass its test",
        "{user}"
    );
    assert_eq!(user["catalog"], Value::Null, "{user}");
    assert_eq!(
        fs::read(sandbox.path("claude/.claude.json")).unwrap(),
        before
    );
    let out_dir = sandbox.out();
    if let Ok(entries) = fs::read_dir(&out_dir) {
        for entry in entries {
            let name = entry.unwrap().file_name().to_string_lossy().to_string();
            assert!(!name.starts_with("manifest-"), "{name}");
            assert!(!name.starts_with("catalog-"), "{name}");
        }
    }
    no_key_in_out(&sandbox);
}

fn the_catalog_has_no_key_values() {
    let sandbox = Sandbox::new();
    track(&sandbox);
    let mut server = peer("secret", &["keys"]);
    server["env"] = json!({"API_KEY": "SENTINEL-secret-value"});
    write_claude(&sandbox, &json!({"mcpServers": {"secret": server}}));
    let (out, report) = switch_yes(&sandbox, &[]);
    assert_eq!(out.status.code(), Some(0), "{report}");
    let catalog = catalog_text(&report, "Claude Code", "all projects").unwrap();
    assert!(!catalog.contains("SENTINEL"), "{catalog}");
    assert!(!out.stdout.windows(8).any(|w| w == b"SENTINEL"));
    no_key_in_out(&sandbox);
}

fn codex_env_vars_are_forwarded() {
    let sandbox = Sandbox::new();
    track(&sandbox);
    write_codex(
        &sandbox,
        &format!(
            "[mcp_servers.cx]\ncommand = {}\nargs = [\"--peer\", \"cx\", \"keys\"]\nenv_vars = [\"DEMO_API_KEY\"]\n",
            json!(peer_exe())
        ),
    );
    let (out, report) = switch_yes(&sandbox, &[]);
    assert_eq!(out.status.code(), Some(0), "{report}");
    let codex = place(&report, "Codex", "all projects");
    assert_eq!(moved_names(codex), vec!["cx".to_owned()], "{codex}");
    let log = events(&sandbox);
    assert!(
        log.contains(&format!("env DEMO_API_KEY {}", hash_hex("SENTINEL-other"))),
        "{log}"
    );
    no_key_in_out(&sandbox);
}

fn no_tool_is_ever_called() {
    let dirs = TRACKED.lock().unwrap().clone();
    assert!(!dirs.is_empty());
    for dir in dirs {
        let path = dir.join("events");
        if let Ok(log) = fs::read_to_string(path) {
            assert!(
                !log.lines().any(|line| line.starts_with("call ")),
                "a tool was called: {log}"
            );
        }
    }
}

pub fn run() {
    server_gets_its_own_key_only();
    same_key_name_two_values();
    one_dead_server_does_not_stop_the_rest();
    leaky_server_does_not_leak();
    earlier_servers_are_kept_and_not_started();
    moved_servers_get_long_limits();
    list_settings_are_kept();
    full_list_keeps_the_rest_out();
    extras_move_and_bad_names_stay();
    new_entry_is_tested_first();
    the_catalog_has_no_key_values();
    codex_env_vars_are_forwarded();
    no_tool_is_ever_called();
}
