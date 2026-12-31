#[path = "support/peer.rs"]
mod fixture;
#[allow(dead_code)]
#[path = "support/sandbox.rs"]
mod sandbox;

use sandbox::{Sandbox, check_safe, row};
use serde_json::{Value, json};
use std::{
    env, fs,
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
};

fn argument_screening() {
    let sandbox = Sandbox::new();
    let exe = env::current_exe().unwrap();
    let servers = json!({
        "paths":{"command":exe,"args":[
            "/Users/mickey/server.js", "/home/author/x.js", "/opt/keyboard-mcp/index.js",
            "/home/author/config=v2", "/opt/keyboard:dev/script", r"/home\author\script=v2"
        ]},
        "switch":{"command":exe,"args":["/token:SENTINEL-token"]},
        "assignment":{"command":exe,"args":["/password=SENTINEL-password"]},
        "flag":{"command":exe,"args":["--auth","SENTINEL-auth"]},
        "query":{"command":exe,"args":["https://example.invalid/?api_key=SENTINEL-query"]}
    });
    fs::write(
        sandbox.path("claude/.claude.json"),
        json!({"mcpServers":servers}).to_string(),
    )
    .unwrap();
    let report = sandbox.setup(&[]);
    assert_eq!(row(&report, "paths")["status"], "ready");
    for name in ["switch", "assignment", "flag", "query"] {
        assert_eq!(
            row(&report, name)["reason"],
            "arguments may contain a secret"
        );
    }
}

fn codex_entries() {
    let sandbox = Sandbox::new();
    let command = json!(env::current_exe().unwrap());
    let config = format!(
        r#"
[mcp_servers.bad]
command = {command}
args = "SENTINEL-invalid-args"
env = {{ OTHER = "SENTINEL-value" }}
[mcp_servers.local]
command = {command}
env_vars = ["A", {{ name = "B" }}, {{ name = "C", source = "local" }}]
[mcp_servers.malformed]
command = {command}
env_vars = [{{ source = "local" }}]
[mcp_servers.remote]
command = {command}
env_vars = [{{ name = "D", source = "remote" }}]
[mcp_servers.valid]
command = {command}
env = {{ E = "SENTINEL-codex" }}
"#
    );
    fs::write(sandbox.path("codex/config.toml"), config).unwrap();
    let report = sandbox.setup(&[]);
    for alias in ["bad", "malformed"] {
        assert_eq!(
            row(&report, alias)["reason"],
            "invalid server configuration"
        );
    }
    assert_eq!(row(&report, "local")["pass_env"], json!(["A", "B", "C"]));
    assert_eq!(row(&report, "valid")["pass_env"], json!(["E"]));
    assert_eq!(row(&report, "remote")["status"], "skipped");
    assert!(
        row(&report, "remote")["reason"]
            .as_str()
            .unwrap()
            .contains("remote")
    );
}

fn workspace_and_errors() {
    let sandbox = Sandbox::new();
    let config =
        json!({"mcpServers":{"demo":{"command":env::current_exe().unwrap(),"args":["--peer"]}}});
    fs::write(sandbox.path("claude/.claude.json"), config.to_string()).unwrap();
    let report = sandbox.setup(&[]);
    let root = report["root"].as_str().unwrap();
    assert!(Path::new(root).is_absolute());
    assert!(same_file::is_same_file(root, sandbox.path("work")).unwrap());

    let path = sandbox.path("merged.txt");
    let merged = fs::File::create(&path).unwrap();
    let status = sandbox
        .command()
        .args(["setup", "--pick", "demo=echo", "--out", "work/catalogs"])
        .stdin(Stdio::null())
        .stdout(merged.try_clone().unwrap())
        .stderr(merged)
        .status()
        .unwrap();
    assert!(!status.success());
    let output = fs::read_to_string(path).unwrap();
    assert!(
        output
            .lines()
            .any(|line| line.contains(root) && line.contains("--root"))
    );
    let (listing, error) = output.split_once("bloody-tools: denied:").unwrap();
    assert!(listing.contains("demo"));
    assert!(error.contains("--root PROJECT"));
}

fn workspace_program_stays_out_of_setup_catalog() {
    let sandbox = Sandbox::new();
    let inside = sandbox.path(&format!("work/peer{}", env::consts::EXE_SUFFIX));
    fs::copy(env::current_exe().unwrap(), &inside).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut permissions = fs::metadata(&inside).unwrap().permissions();
        permissions.set_mode(0o755);
        fs::set_permissions(&inside, permissions).unwrap();
    }
    let source = sandbox.path("client.json");
    fs::write(
        &source,
        json!({"mcpServers":{"local":{"command": inside, "args":["--peer","local"]}}}).to_string(),
    )
    .unwrap();
    let output = sandbox.run(
        &[
            "setup",
            "--json",
            "--from",
            source.to_str().unwrap(),
            "--pick",
            "local=echo",
        ],
        "",
    );
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["ok"], false, "{report}");
    let local = row(&report, "local");
    assert_eq!(local["status"], "failed", "{local}");
    assert!(
        local["reason"]
            .as_str()
            .unwrap()
            .contains("--trust-workspace-programs"),
        "{local}"
    );
    assert!(report["written"].is_null(), "{report}");
}

#[cfg(windows)]
fn cmd_launchers_fall_back_for_unsafe_paths() {
    let sandbox = Sandbox::new();
    fs::create_dir_all(sandbox.path("bin")).unwrap();
    fs::write(sandbox.path("bin/claude.cmd"), "").unwrap();
    fs::write(sandbox.path("bin/codex.cmd"), "").unwrap();
    let browser = sandbox.path("b&r.exe");
    fs::copy(env::current_exe().unwrap(), &browser).unwrap();
    let output = sandbox
        .command()
        .args(["setup", "--json", "--browser", browser.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    let entries = &report["standalone"];
    for name in ["claude_command", "codex_command"] {
        let command = entries[name]
            .as_str()
            .unwrap_or_else(|| panic!("missing {name}: {report}"));
        assert!(!command.contains("mcp add"), "{name}: {command}");
        assert!(!command.contains('&'), "{name}: {command}");
        assert!(command.contains("--json"), "{name}: {command}");
    }
}

#[cfg(windows)]
fn setup_creates_long_output_path() {
    let sandbox = Sandbox::new();
    let config =
        json!({"mcpServers":{"demo":{"command":env::current_exe().unwrap(),"args":["--peer"]}}});
    fs::write(sandbox.path("claude/.claude.json"), config.to_string()).unwrap();
    let out = sandbox.path(&"a".repeat(130)).join("b".repeat(130));
    let report = sandbox.setup(&["--pick", "demo=echo", "--out", out.to_str().unwrap()]);
    assert_eq!(report["ok"], true, "{report}");
    assert!(out.join("manifest-1.json").is_file());
    assert!(out.join("catalog-1.json").is_file());
    sandbox.0.close().unwrap();
}

fn noninteractive_choices() {
    let sandbox = Sandbox::new();
    let exe = env::current_exe().unwrap();
    fs::write(
        sandbox.path("claude/.claude.json"),
        json!({"mcpServers":{
            "away":{"url":"https://example.invalid"},
            "bloody-tools":{"command":"bloody-tools","args":["mcp"]},
            "everything":{"command":exe,"args":["--peer"]},
            "memory":{"command":exe,"args":["--peer","memory"]}
        }})
        .to_string(),
    )
    .unwrap();
    let output = sandbox.run(&["setup"], "1-2\n1\ny\n");
    assert!(output.status.success());
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(text.starts_with("Your agent keeps these 2 tool servers running."));
    assert!(text.contains("1. everything (Claude Code, user)\n2. memory (Claude Code, user)"));
    assert!(text.find("Skipped away").unwrap() > text.find("2. memory").unwrap());
    assert!(!text.contains("launch itself") && !text.contains(" -> "));
    assert!(text.contains("terminal") && text.contains("--pick NAME=TOOL"));
    assert!(!sandbox.path("work/events").exists());
}

fn text_descriptions() {
    let sandbox = Sandbox::new();
    let config =
        json!({"mcpServers":{"demo":{"command":env::current_exe().unwrap(),"args":["--peer"]}}});
    fs::write(sandbox.path("claude/.claude.json"), config.to_string()).unwrap();
    fs::write(sandbox.path("work/mode"), "long-description").unwrap();
    let output = sandbox.run(&["setup", "--inspect", "demo"], "");
    assert!(output.status.success());
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(
        text.lines()
            .any(|line| line.ends_with(&format!("Read {}…", "猫".repeat(95))))
    );
    let report = sandbox.setup(&["--inspect", "demo"]);
    let first = row(&report, "demo")["tools"][0]["name"].as_str().unwrap();
    assert!(text.contains(&format!("--pick demo={first}")));
    assert!(!text.contains("mcp add"));
    let echo = row(&report, "demo")["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|tool| tool["name"] == "echo")
        .unwrap();
    assert_eq!(
        echo["description"],
        format!("Read\n{} end", "猫".repeat(100))
    );
}

fn setup_and_use() {
    let sandbox = Sandbox::new();
    let exe = env::current_exe().unwrap();
    let project = sandbox.path("work");
    fs::create_dir(sandbox.path("outside")).unwrap();
    let claude = json!({
        "padding":"x".repeat(600_000),
        "mcpServers":{
            "My tools":{"command":exe,"args":["--peer","private-launch-argument"],"env":{"DEMO_NAME":"SENTINEL-env"}},
            "remote":{"url":"https://user:SENTINEL-url@host","headers":{"Authorization":"SENTINEL-header"}},
            "flag":{"command":exe,"args":["--api-key","SENTINEL-flag"]},
            "pair":{"command":exe,"args":["OAUTH_TOKEN=SENTINEL-pair"]},
            "prefix":{"command":exe,"args":["ghp_SENTINEL-prefix"]},
            "credentials":{"command":exe,"args":["https://user:SENTINEL-arg@host"]},
            "variable":{"command":exe,"args":["${VAR}"]},
            "recursive":{"command":env!("CARGO_BIN_EXE_bloody-tools")},
            "bad":{"command":exe,"args":["--bad"],"env":{"BLOODY_TOOLS_MISSING_TEST":"SENTINEL-missing"}},
        },
        "projects":{
            project.to_str().unwrap():{"mcpServers":{"My tools":{"command":exe,"args":["--peer","project"]}}},
            "unrelated":{"mcpServers":{"untrusted":{"command":exe}}}
        }
    }).to_string();
    let codex = format!(
        r#"
[mcp_servers.same]
command = {}
args = ["--peer", "private-launch-argument"]
env_vars = ["DEMO_NAME"]
startup_timeout_sec = 12
[mcp_servers.extra]
command = {}
args = ["--peer", "codex"]
cwd = {}
env_vars = ["B"]
[mcp_servers.extra.env]
A = "SENTINEL-table"
[mcp_servers.disabled]
enabled = false
command = "ignored"
[mcp_servers.http]
url = "https://user:SENTINEL-codex@host"
bearer_token_env_var = "NOT_FOR_STDIO"
"#,
        json!(exe),
        json!(exe),
        json!(sandbox.path("outside"))
    );
    let local =
        json!({"mcpServers":{"local":{"command":exe,"args":["--peer","local"]}}}).to_string();
    let inputs = [
        ("claude/.claude.json", claude),
        ("codex/config.toml", codex),
        ("work/.mcp.json", local),
        ("malformed.json", "{SENTINEL-bad".to_string()),
    ];
    for (path, data) in &inputs {
        fs::write(sandbox.path(path), data).unwrap();
    }
    let initial = sandbox.run(&["setup"], "1\n1\ny\n");
    assert!(initial.status.success());
    assert!(
        String::from_utf8(initial.stdout)
            .unwrap()
            .contains("--from")
    );
    let list = sandbox.setup(&["--from", "malformed.json", "--from", "absent.json"]);
    assert_eq!(list["notices"].as_array().unwrap().len(), 3);
    assert!(!list.to_string().contains("untrusted"));
    assert!(!list.to_string().contains("\"local\""));
    assert_eq!(
        row(&list, "My-tools")["origins"].as_array().unwrap().len(),
        2
    );
    assert_eq!(row(&list, "My-tools-2")["status"], "ready");
    assert_eq!(row(&list, "extra")["pass_env"], json!(["A", "B"]));
    for name in ["flag", "pair", "prefix", "credentials"] {
        assert_eq!(row(&list, name)["reason"], "arguments may contain a secret");
    }
    for name in ["remote", "http", "disabled", "recursive", "variable"] {
        assert_eq!(row(&list, name)["status"], "skipped");
    }
    assert_eq!(
        row(&sandbox.setup(&["--from", "work/.mcp.json"]), "local")["status"],
        "ready"
    );
    let refused = sandbox.setup(&["--pick", "My-tools=echo", "--out", "work/subdir"]);
    assert_eq!(refused["error"]["code"], "denied");
    assert!(!sandbox.path("work/subdir").exists());
    let events = sandbox.path("outside/events");
    assert!(!events.exists());
    let inspected = sandbox.setup(&["--inspect", "bad", "--inspect", "extra"]);
    assert_eq!(inspected["ok"], false);
    assert!(
        row(&inspected, "bad")["reason"]
            .as_str()
            .unwrap()
            .contains("BLOODY_TOOLS_MISSING_TEST")
    );
    assert_eq!(
        row(&inspected, "extra")["tools"].as_array().unwrap().len(),
        4
    );
    assert!(row(&inspected, "extra")["start_ms"].is_number());
    let hint = row(&inspected, "extra")["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|tool| tool["name"] == "unlisted")
        .unwrap();
    assert_eq!(hint["readOnlyHint"], true);
    assert_eq!(hint["destructiveHint"], false);
    assert_eq!(
        fs::read_to_string(&events)
            .unwrap()
            .matches("start")
            .count(),
        1
    );
    let args = [
        "--out",
        "output",
        "--pick",
        "My-tools=echo",
        "--pick",
        "extra=deny",
    ];
    let result = sandbox.setup(&args);
    assert_eq!(result["ok"], true, "{result}");
    let written = &result["written"];
    assert_eq!(written["indexed"], 2);
    assert_eq!(written["pass_env"], json!(["A", "B", "DEMO_NAME"]));
    let env = &written["claude"]["mcpServers"]["bloody-tools"]["env"];
    assert_eq!(env.as_object().unwrap().len(), 3);
    for name in ["A", "B", "DEMO_NAME"] {
        assert_eq!(env[name], "<copy from the original entry>");
    }
    let advice = written["codex"].as_str().unwrap();
    assert!(
        advice.contains("where Codex runs") && advice.contains("[mcp_servers.bloody-tools.env]")
    );
    assert!(
        written["steps"][2]
            .as_str()
            .unwrap()
            .contains("private copy")
    );
    let snippet: toml::Table = toml::from_str(written["codex"].as_str().unwrap()).unwrap();
    assert_eq!(
        snippet["mcp_servers"]["bloody-tools"]["args"][0].as_str(),
        Some("--root")
    );
    let catalog = written["catalog"].as_str().unwrap();
    assert!(Path::new(catalog).is_absolute());
    assert_eq!(
        written["claude"]["mcpServers"]["bloody-tools"]["args"][3],
        catalog
    );
    let mut original_files = Vec::new();
    for key in ["catalog", "manifest"] {
        let path = written[key].as_str().unwrap();
        let bytes = fs::read(path).unwrap();
        assert!(!String::from_utf8_lossy(&bytes).contains("SENTINEL"));
        let config: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(config["servers"]["My-tools"]["server_name"], "test-peer");
        assert_eq!(
            config["servers"]["My-tools"]["pass_env"],
            json!(["DEMO_NAME"])
        );
        assert_eq!(config["servers"]["My-tools"]["allow"], json!(["echo"]));
        original_files.push((path, bytes));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            for item in [Path::new(path), Path::new(path).parent().unwrap()] {
                assert_eq!(fs::metadata(item).unwrap().permissions().mode() & 0o077, 0);
            }
        }
    }
    let partial = sandbox.setup(&[
        "--pick",
        "bad=echo",
        "--pick",
        "extra=echo",
        "--out",
        "partial",
    ]);
    assert_eq!(partial["ok"], false);
    assert_eq!(partial["written"]["indexed"], 1);
    let next = sandbox.setup(&args);
    assert_eq!(next["ok"], true);
    assert_ne!(next["written"]["catalog"], catalog);
    let human = sandbox.run(&[&["setup"][..], &args].concat(), "");
    assert!(human.status.success());
    let output = String::from_utf8(human.stdout).unwrap();
    assert!(!output.contains("\"mcpServers\"") && !output.contains("[mcp_servers.bloody-tools]"));
    assert!(output.contains("DEMO_NAME=REPLACE_ME"));
    assert!(
        output.find("private copy").unwrap()
            < output
                .find("claude mcp remove --scope user 'My tools'")
                .unwrap()
    );
    for (path, bytes) in original_files {
        assert_eq!(fs::read(path).unwrap(), bytes);
    }
    let run = sandbox.run(
        &[
            "--catalog",
            catalog,
            "My-tools__echo",
            r#"{"text":"approved"}"#,
        ],
        "",
    );
    assert_eq!(run.stdout, b"approved\n");
    assert!(
        !sandbox
            .run(&["--catalog", catalog, "My-tools__deny"], "")
            .status
            .success()
    );
    for (path, data) in inputs {
        assert_eq!(fs::read(sandbox.path(path)).unwrap(), data.as_bytes());
    }
}

fn keyed_servers() {
    for (claude, codex) in [(true, false), (false, true), (true, true)] {
        let sandbox = Sandbox::new();
        let exe = env::current_exe().unwrap();
        let mut servers = json!({"everything":{"command":exe,"args":["--peer"]}});
        if claude {
            servers["keyed"] = json!({"command":exe,"args":["--peer"],
                "env":{"DEMO_API_KEY":"SENTINEL-original","HOME":null,"BLOODY_TOOLS_MISSING_TEST":null}});
            servers["bloody-tools"] = json!({"env":{"OLD_CLAUDE":"SENTINEL-old"}});
        }
        fs::write(
            sandbox.path("claude/.claude.json"),
            json!({"mcpServers":servers}).to_string(),
        )
        .unwrap();
        if codex {
            fs::write(
                sandbox.path("codex/config.toml"),
                format!(
                    r#"
[mcp_servers.keyed]
command = {}
args = ["--peer"]
env_vars = ["HOME", "BLOODY_TOOLS_MISSING_TEST"]
env = {{ DEMO_API_KEY = "SENTINEL-original" }}
[mcp_servers.bloody-tools.env]
OLD_CODEX = "SENTINEL-old"
"#,
                    json!(exe)
                ),
            )
            .unwrap();
        }
        let args = ["--pick", "everything=echo", "--pick", "keyed=echo"];
        let report = sandbox.setup(&args);
        let written = &report["written"];
        for file in ["manifest", "catalog"] {
            check_safe(&fs::read(written[file].as_str().unwrap()).unwrap());
        }
        let human = sandbox.run(&[&["setup"][..], &args].concat(), "");
        assert!(human.status.success());
        let output = String::from_utf8(human.stdout).unwrap();
        for (client, flag) in [("claude", "-e"), ("codex", "--env")] {
            let command = written[format!("{client}_command")].as_str().unwrap();
            assert!(output.contains(command.split_once(" -- ").unwrap().0));
            assert!(
                command.contains(&format!(
                    "bloody-tools {flag} 'BLOODY_TOOLS_MISSING_TEST=REPLACE_ME' {flag} 'DEMO_API_KEY=REPLACE_ME'"
                )),
                "{command}"
            );
            assert!(!command.contains("HOME=REPLACE_ME"));
            assert_eq!(command.contains("HOME=$"), client == "codex");
            assert_eq!(
                command.contains("OLD_CLAUDE=REPLACE_ME"),
                claude && client == "claude"
            );
            assert_eq!(
                command.contains("OLD_CODEX=REPLACE_ME"),
                codex && client == "codex"
            );
        }
        assert!(output.find("history").unwrap() < output.find("mcp add").unwrap());
        let step = output
            .split_once("2. Restart")
            .unwrap()
            .1
            .split_once("3. ")
            .unwrap()
            .0;
        assert!(step.contains("everything__echo") && step.contains("keyed__echo"));
        assert!(output.contains("only the servers whose tool worked"));
    }
}

fn setup_points_to_switch() {
    let sandbox = Sandbox::new();
    let output = sandbox.run(&["setup"], "");
    assert!(output.status.success(), "{output:?}");
    let text = String::from_utf8(output.stdout).unwrap();
    assert_eq!(text.matches("bloody-tools switch").count(), 1, "{text}");
    for dir in ["claude", "codex"] {
        assert_eq!(fs::read_dir(sandbox.path(dir)).unwrap().count(), 0);
    }
}

fn migration_commands() {
    let sandbox = Sandbox::new();
    let exe = env::current_exe().unwrap();
    let peer = json!({"command":exe,"args":["--peer"]});
    let project = sandbox.path("work");
    let config = json!({
        "mcpServers":{"example":peer},
        "projects":{project.to_str().unwrap():{"mcpServers":{"local":peer}}}
    });
    let claude = sandbox.path("claude/.claude.json");
    let codex = sandbox.path("codex/config.toml");
    fs::write(&claude, config.to_string()).unwrap();
    let codex_peer = format!(
        "[mcp_servers.shared]\ncommand = {}\nargs = [\"--peer\"]\n",
        json!(exe)
    );
    fs::write(&codex, &codex_peer).unwrap();
    let human = |args: &[&str]| {
        let output = sandbox.run(args, "");
        assert!(output.status.success(), "{output:?}");
        String::from_utf8(output.stdout).unwrap()
    };
    let pick = ["setup", "--pick", "example=echo"];
    let skipped = sandbox.setup(&[]);
    let standalone = &skipped["standalone"];
    let first = human(&pick);
    assert!(!first.contains("mcpServers") && !first.contains("[mcp_servers"));
    let connect = first.find("1. Connect").unwrap();
    let test = first.find("2. Restart").unwrap();
    let remove = first.find("3. Remove").unwrap();
    assert!(connect < test && test < remove);
    assert!(first[test..remove].contains("example__echo"));
    for command in [
        "claude mcp remove --scope user example",
        "claude mcp remove --scope local local",
        "codex mcp remove shared",
    ] {
        assert!(first[remove..].contains(command), "{first}");
    }
    for (has_claude, has_codex) in [(true, false), (false, true), (true, true)] {
        let mut current = config.clone();
        let mut toml = codex_peer.clone();
        if has_claude {
            current["mcpServers"]["bloody-tools"] =
                standalone["claude"]["mcpServers"]["bloody-tools"].clone();
        }
        if has_codex {
            toml.push_str(standalone["codex"].as_str().unwrap());
        }
        fs::write(&claude, current.to_string()).unwrap();
        fs::write(&codex, &toml).unwrap();
        let again = human(&pick);
        assert!(!again.contains("launch itself"));
        assert_eq!(
            again.contains(
                "claude mcp remove --scope user bloody-tools\nclaude mcp add --scope user bloody-tools"
            ),
            has_claude
        );
        assert_eq!(
            again.contains("codex mcp remove bloody-tools\ncodex mcp add bloody-tools"),
            has_codex
        );
        assert_eq!(fs::read_to_string(&claude).unwrap(), current.to_string());
        assert_eq!(fs::read_to_string(&codex).unwrap(), toml);
    }
    let mut local = config.clone();
    local["projects"][project.to_str().unwrap()]["mcpServers"]["bloody-tools"] =
        standalone["claude"]["mcpServers"]["bloody-tools"].clone();
    fs::write(&claude, local.to_string()).unwrap();
    let again = human(&pick);
    assert!(again.contains(
        "claude mcp remove --scope local bloody-tools\nclaude mcp add --scope local bloody-tools"
    ));
    assert!(!again.contains("--scope user bloody-tools"));

    fs::write(
        project.join(".mcp.json"),
        json!({"mcpServers":{"team":peer}}).to_string(),
    )
    .unwrap();
    fs::write(
        sandbox.path("saved.json"),
        json!({"mcpServers":{"external":peer}}).to_string(),
    )
    .unwrap();
    let files = human(&[
        "setup",
        "--pick",
        "example=echo",
        "--from",
        "work/.mcp.json",
        "--from",
        "saved.json",
    ]);
    assert!(files.contains("claude mcp remove --scope project team"));
    assert!(files.contains("Edit saved.json and remove external"));
    assert!(!files.contains("mcp remove external"));
    assert!(files.contains("\"mcpServers\""));
}

fn setup_live_limit() {
    let sandbox = Sandbox::new();
    let exe = env::current_exe().unwrap();
    let mut servers = json!({});
    for alias in ["a", "b", "c", "d", "e"] {
        servers[alias] = json!({"command":exe,"args":["--peer",alias]});
    }
    fs::write(
        sandbox.path("claude/.claude.json"),
        json!({"mcpServers":servers}).to_string(),
    )
    .unwrap();
    let picks = [
        "--pick=a=echo",
        "--pick=b=echo",
        "--pick=c=echo",
        "--pick=d=echo",
        "--pick=e=echo",
    ];
    for (count, expected) in [(1, None), (2, Some(json!(2))), (5, Some(json!(4)))] {
        let report = sandbox.setup(&picks[..count]);
        assert_eq!(report["ok"], true, "{report}");
        let written = &report["written"];
        for field in ["manifest", "catalog"] {
            let bytes = fs::read(written[field].as_str().unwrap()).unwrap();
            let saved: Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(saved.get("max_live"), expected.as_ref());
        }
        assert!(written["steps"].to_string().contains("max_live"));
    }
}

fn no_partial_files() {
    let sandbox = Sandbox::new();
    fs::write(
        sandbox.path("claude/.claude.json"),
        json!({"mcpServers":{"drift":{"command":env::current_exe().unwrap(),"args":["--drift"]}}})
            .to_string(),
    )
    .unwrap();
    let result = sandbox.setup(&["--pick", "drift=echo", "--out", "new"]);
    assert_eq!(result["error"]["code"], "backend_identity", "{result}");
    assert_eq!(fs::read_dir(sandbox.path("new")).unwrap().count(), 0);
    fs::write(
        sandbox.path("claude/.claude.json"),
        vec![b' '; 8 * 1024 * 1024 + 1],
    )
    .unwrap();
    fs::write(sandbox.path("codex/config.toml"), "[SENTINEL-invalid").unwrap();
    let list = sandbox.setup(&[]);
    assert!(list["notices"].to_string().contains("8 MiB"));
    assert!(list["notices"].to_string().contains("invalid TOML"));
}

fn cli_only() {
    let sandbox = Sandbox::new();
    for mode in ["call", "rpc"] {
        let out = sandbox.run(&[mode], "{\"tool\":\"setup\"}\n");
        let error: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(error["ok"], false);
        let help = sandbox.run(&[mode], "{\"tool\":\"help\"}\n");
        assert!(!String::from_utf8(help.stdout).unwrap().contains("setup"));
    }
    let input = r#"{"jsonrpc":"2.0","method":"initialize","id":1,"params":{"protocolVersion":"2025-11-25"}}
{"jsonrpc":"2.0","method":"notifications/initialized"}
{"jsonrpc":"2.0","method":"tools/list","id":2}
{"jsonrpc":"2.0","method":"tools/call","id":3,"params":{"name":"setup","arguments":{}}}
{"jsonrpc":"2.0","method":"tools/call","id":4,"params":{"name":"bloody_tools_run","arguments":{"tool":"setup"}}}
"#;
    let out = sandbox.run(&["mcp", "--full"], input);
    let rows: Vec<Value> = String::from_utf8(out.stdout)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert!(rows[1]["result"]["tools"].is_array());
    assert!(!rows[1].to_string().contains("setup"));
    for row in [&rows[2], &rows[3]] {
        assert!(row["error"].is_object() || row["result"]["isError"] == true);
    }
}

fn launchers() {
    let sandbox = Sandbox::new();
    let bin = sandbox.path("bin");
    fs::create_dir(&bin).unwrap();
    let exe = env::current_exe().unwrap();
    let uvx = bin.join(format!("uvx{}", env::consts::EXE_SUFFIX));
    #[cfg(unix)]
    std::os::unix::fs::symlink(&exe, &uvx).unwrap();
    #[cfg(windows)]
    {
        fs::copy(&exe, &uvx).unwrap();
        fs::copy(&exe, bin.join("node.exe")).unwrap();
        fs::create_dir_all(bin.join("node_modules/npm/bin")).unwrap();
        for file in [
            "node_modules/npm/bin/npx-cli.js",
            "npx.cmd",
            "other.cmd",
            "script.ps1",
            "other.bat",
        ] {
            fs::write(bin.join(file), "").unwrap();
        }
    }
    let config = json!({"mcpServers":{
        "runner":{"command":"uvx","args":["--peer"]},
        "npm":{"command":"npx","args":["-y","demo"]},
        "cmd":{"command":"cmd","args":["/c","npx","-y","demo"]},
        "named":{"command":"npx.cmd","args":["-y","demo"]},
        "shell":{"command":"cmd.exe","args":["/c","other.cmd"]},
        "script":{"command":"script.ps1"},
        "bat":{"command":"other.bat"},
        "other":{"command":"other.cmd"}
    }});
    fs::write(sandbox.path("claude/.claude.json"), config.to_string()).unwrap();
    let result = sandbox.setup(&["--pick", "runner=echo"]);
    assert_eq!(result["ok"], true, "{result}");
    let read_manifest = |report: &Value| -> Value {
        serde_json::from_slice(&fs::read(report["written"]["manifest"].as_str().unwrap()).unwrap())
            .unwrap()
    };
    assert!(
        result["written"]["claude"]["mcpServers"]["bloody-tools"]
            .get("env")
            .is_none()
    );
    let runner = &read_manifest(&result)["servers"]["runner"];
    assert_eq!(runner["command"], json!(uvx));
    assert_eq!(runner["idle_ms"], 60000);
    assert_eq!(runner["timeout_ms"], 60000);
    #[cfg(windows)]
    {
        for alias in ["shell", "script", "bat", "other"] {
            assert_eq!(row(&result, alias)["status"], "skipped");
        }
        assert_eq!(row(&result, "cmd")["origins"].as_array().unwrap().len(), 3);
        let picked = sandbox.setup(&["--pick", "cmd=echo"]);
        assert_eq!(picked["ok"], true, "{picked}");
        let npm = &read_manifest(&picked)["servers"]["cmd"];
        assert_eq!(npm["command"], json!(bin.join("node.exe")));
        assert_eq!(
            npm["args"],
            json!([bin.join("node_modules/npm/bin/npx-cli.js"), "-y", "demo"])
        );
        assert_eq!(npm["idle_ms"], 60000);
        assert_eq!(npm["timeout_ms"], 60000);
    }
}

fn standalone_connection() {
    let sandbox = Sandbox::new();
    let human = |args: &[&str]| String::from_utf8(sandbox.run(args, "").stdout).unwrap();
    let welcome = human(&["setup"]);
    assert!(welcome.contains("works without other servers"));
    assert!(!welcome.contains("file not found"));
    assert!(!welcome.contains("mcpServers") && !welcome.contains("[mcp_servers"));
    assert!(welcome.contains("Claude Code\nclaude mcp add"));
    assert!(welcome.contains("Codex\ncodex mcp add"));
    assert!(welcome.contains("--json"));
    assert!(human(&["setup", "--from", "missing.json"]).contains("missing.json: file not found"));
    fs::write(sandbox.path("claude/.claude.json"), "{").unwrap();
    assert!(human(&["setup"]).contains("Claude Code: invalid JSON config"));
    fs::remove_file(sandbox.path("claude/.claude.json")).unwrap();
    let report = sandbox.setup(&[]);
    assert_eq!(report["notices"].as_array().unwrap().len(), 2);
    assert_eq!(report["servers"], json!([]));
    assert!(report["written"].is_null());
    let entries = &report["standalone"];
    assert_eq!(
        entries["claude"]["mcpServers"]["bloody-tools"]["args"],
        json!(["--root", report["root"], "mcp"])
    );
    assert!(
        entries["claude_command"]
            .as_str()
            .unwrap()
            .starts_with("claude mcp add --scope user bloody-tools -- ")
    );
    assert!(
        entries["codex_command"]
            .as_str()
            .unwrap()
            .starts_with("codex mcp add bloody-tools -- ")
    );
    let folder = sandbox.path("data tools");
    fs::create_dir(&folder).unwrap();
    let browser = folder.join(format!("browser{}", env::consts::EXE_SUFFIX));
    fs::write(&browser, "").unwrap();
    fs::write(folder.join(format!("bcsv{}", env::consts::EXE_SUFFIX)), "").unwrap();
    let report = sandbox.setup(&[
        "--blood",
        folder.to_str().unwrap(),
        "--browser",
        browser.to_str().unwrap(),
    ]);
    let entries = &report["standalone"];
    assert_eq!(
        entries["claude"]["mcpServers"]["bloody-tools"]["args"],
        json!([
            "--root",
            report["root"],
            "--blood",
            folder,
            "--browser",
            browser,
            "mcp"
        ])
    );
    for client in ["claude", "codex"] {
        assert_eq!(fs::read_dir(sandbox.path(client)).unwrap().count(), 0);
    }
}

const BLOOD_STUBS: &[&str] = &[
    "bcsv",
    "btoml",
    "bsort",
    "bjq",
    "bfzf",
    "bloody-tools-yaml",
    "bloody-tools-markdown",
    "blood-browser",
];

fn main() {
    if let Some(exe_path) = env::current_exe().ok()
        && let Some(stem) = exe_path
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
        && BLOOD_STUBS.contains(&stem.as_str())
    {
        if let Some(dir) = exe_path.parent() {
            if stem == "bcsv" && dir.join("fake_bcsv_mode").is_file() {
                if env::args().any(|a| a == "to-json") {
                    println!(r#"{{"a":"1","b":"2"}}"#);
                } else {
                    println!("3\t2");
                }
                return;
            }
            // Record unexpected Blood stub invocation next to the stub AND in work/ if present.
            if let Ok(mut f) = fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(dir.join("unexpected_blood_run"))
            {
                let _ = writeln!(f, "{stem}");
                let _ = f.sync_all();
            }
            if let Some(work_dir) = dir.parent().and_then(Path::parent).map(|p| p.join("work"))
                && work_dir.is_dir()
                && let Ok(mut f) = fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(work_dir.join("unexpected_blood_run"))
            {
                let _ = writeln!(f, "{stem}");
                let _ = f.sync_all();
            }
        }
        std::process::exit(1);
    }

    match env::args().nth(1).as_deref() {
        Some("--peer") => return fixture::peer(),
        Some(path) if path.ends_with("npx-cli.js") => return fixture::peer(),
        Some("-y") => return fixture::peer(),
        Some(a) if a.starts_with("@modelcontextprotocol/") => return fixture::peer(),
        Some("mcp-server-time") => return fixture::peer(),
        Some(a) if a.starts_with("mcp-server-time==") => return fixture::peer(),
        Some("-m") if env::args().nth(2).as_deref() == Some("mcp_server_time") => {
            return fixture::peer();
        }
        Some("--append-notes-and-fail") => {
            // Probe succeeds before notes exist; indexing fails after appending a second note.
            let target = PathBuf::from(env::args_os().nth(2).unwrap());
            if target.is_file() {
                let mut f = fs::OpenOptions::new().append(true).open(&target).unwrap();
                writeln!(
                    f,
                    "{{\"type\":\"entity\",\"name\":\"ConcurrentNote\",\"entityType\":\"note\",\"observations\":[\"must survive rollback\"]}}"
                )
                .unwrap();
                f.sync_all().unwrap();
                std::process::exit(1);
            }
            return fixture::peer();
        }
        Some("--bad") => {
            eprintln!("SENTINEL-stderr");
            println!("SENTINEL-invalid-response");
            return;
        }
        Some("--drift") => {
            if Path::new("events").exists() {
                fs::write("mode", "wrong").unwrap();
            }
            return fixture::peer();
        }
        Some("--slow-counter") => {
            // Counts each tools/call invocation in work/timeout_calls and sleeps longer than timeout.
            use std::io::BufRead;
            for line in std::io::stdin().lock().lines() {
                let msg: Value = serde_json::from_str(&line.unwrap()).unwrap();
                let id = &msg["id"];
                let reply = match msg["method"].as_str().unwrap() {
                    "initialize" => json!({"jsonrpc":"2.0","id":id,"result":{
                        "protocolVersion":"2024-11-05","capabilities":{"tools":{}},
                        "serverInfo":{"name":"slow-counter","version":"1.0"}}}),
                    "notifications/initialized" => continue,
                    "tools/list" => json!({"jsonrpc":"2.0","id":id,"result":{"tools":[
                        {"name":"slow_op","inputSchema":{"type":"object"},"description":"slow"}
                    ]}}),
                    "tools/call" => {
                        let mut f = fs::OpenOptions::new()
                            .create(true)
                            .append(true)
                            .open("timeout_calls")
                            .unwrap();
                        writeln!(f, "call").unwrap();
                        f.sync_all().unwrap();
                        std::thread::sleep(std::time::Duration::from_secs(3));
                        json!({"jsonrpc":"2.0","id":id,"result":{"content":[{"type":"text","text":"late"}]}})
                    }
                    _ => continue,
                };
                println!("{reply}");
            }
            return;
        }
        _ => {}
    }
    noninteractive_choices();
    standalone_connection();
    argument_screening();
    codex_entries();
    workspace_and_errors();
    workspace_program_stays_out_of_setup_catalog();
    #[cfg(windows)]
    setup_creates_long_output_path();
    text_descriptions();
    setup_and_use();
    setup_points_to_switch();
    keyed_servers();
    migration_commands();
    setup_live_limit();
    #[cfg(windows)]
    cmd_launchers_fall_back_for_unsafe_paths();
    launchers();
    println!("ok: list, inspect, select, index, rerun, call and protect client data");
    no_partial_files();
    println!("ok: identity drift, rollback and bounded sources");
    cli_only();
    println!("ok: no setup via call, rpc or mcp");
    csv_default_hint_goes_to_stderr();
    println!("ok: csv default hint goes to stderr and stdout stays pure JSON");
    no_retry_on_timeout();
    println!("ok: timed-out backend call is never retried");
    if let Some(bs) = BundledSandbox::new() {
        drop(bs);
        bundled_listing_and_collisions();
        bundled_official_switching_and_secret_safety();
        bundled_time_local_timezone();
        bundled_memory_notes_and_rollback();
        println!("ok: bundled setup rules (B1-B8)");
        bundled_real_e2e_and_all_tools();
        println!("ok: bundled real programs end-to-end");
        if bundled_memory_lock_wait() {
            println!("ok: bundled memory lock-wait");
        }
    } else {
        println!(
            "SKIPPED: bundled setup tests (missing bloody-tools-memory/bloody-tools-thinking/bloody-tools-time in target/; build them or set BLOODY_TOOLS_OWN_TOOLS_DIR)"
        );
    }
}

// --- Stage 2 bundled tools helpers & tests ---

fn built_own_tool(name: &str) -> Option<PathBuf> {
    let file = format!("{name}{}", env::consts::EXE_SUFFIX);
    if let Some(dir) = env::var_os("BLOODY_TOOLS_OWN_TOOLS_DIR") {
        let p = PathBuf::from(&dir).join(&file);
        assert!(
            p.is_file(),
            "BLOODY_TOOLS_OWN_TOOLS_DIR={} is missing required binary {}",
            Path::new(&dir).display(),
            file
        );
        return Some(p);
    }
    let p = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("target")
        .join(&file);
    p.is_file().then_some(p)
}

fn csv_default_hint_goes_to_stderr() {
    let sandbox = Sandbox::new();
    let blood = sandbox.path("blood");
    fs::create_dir_all(&blood).unwrap();
    let exe = env::current_exe().unwrap();
    fs::copy(&exe, blood.join(format!("bcsv{}", env::consts::EXE_SUFFIX))).unwrap();
    fs::write(blood.join("fake_bcsv_mode"), "").unwrap();
    fs::write(sandbox.path("work/data.csv"), "a,b\n1,2\n").unwrap();

    // Default `bloody-tools csv FILE` (no --action, no --json): stdout MUST be pure JSON, hint on stderr.
    let out = sandbox
        .command()
        .args(["--blood", blood.to_str().unwrap(), "csv", "data.csv"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let parsed: Value = serde_json::from_slice(&out.stdout)
        .unwrap_or_else(|e| panic!("stdout must be pure JSON, got {:?} ({e})", out.stdout));
    assert_eq!(parsed, json!({"columns": 2, "rows": 3}));
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(
        err.contains("Use --action rows to print rows"),
        "expected CSV hint on stderr, got {err:?}"
    );

    // `--json` output stays unaffected with no hint on stderr.
    let out_json = sandbox
        .command()
        .args([
            "--blood",
            blood.to_str().unwrap(),
            "--json",
            "csv",
            "data.csv",
        ])
        .output()
        .unwrap();
    assert!(out_json.status.success(), "{out_json:?}");
    let v: Value = serde_json::from_slice(&out_json.stdout).unwrap();
    assert_eq!(v["ok"], true);
    assert!(out_json.stderr.is_empty(), "{out_json:?}");
}

#[cfg(windows)]
fn child_processes(parent_pid: u32) -> Vec<(u32, String)> {
    const TH32CS_SNAPPROCESS: u32 = 0x00000002;
    const INVALID_HANDLE_VALUE: isize = -1;

    #[repr(C)]
    struct ProcessEntry32W {
        dw_size: u32,
        cnt_usage: u32,
        th32_process_id: u32,
        th32_default_heap_id: usize,
        th32_module_id: u32,
        cnt_threads: u32,
        th32_parent_process_id: u32,
        pc_pri_class_base: i32,
        dw_flags: u32,
        sz_exe_file: [u16; 260],
    }

    unsafe extern "system" {
        fn CreateToolhelp32Snapshot(dw_flags: u32, th32_process_id: u32) -> isize;
        fn Process32FirstW(h_snapshot: isize, lppe: *mut ProcessEntry32W) -> i32;
        fn Process32NextW(h_snapshot: isize, lppe: *mut ProcessEntry32W) -> i32;
        fn CloseHandle(h_object: isize) -> i32;
    }

    let mut out = Vec::new();
    // SAFETY: Standard Win32 Toolhelp32 process enumeration with properly sized struct.
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap == INVALID_HANDLE_VALUE {
            return out;
        }
        let mut entry: ProcessEntry32W = std::mem::zeroed();
        entry.dw_size = std::mem::size_of::<ProcessEntry32W>() as u32;
        let mut ok = Process32FirstW(snap, &mut entry);
        while ok != 0 {
            if entry.th32_parent_process_id == parent_pid {
                let len = entry
                    .sz_exe_file
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(entry.sz_exe_file.len());
                let name = String::from_utf16_lossy(&entry.sz_exe_file[..len]).to_ascii_lowercase();
                if name != "conhost.exe" {
                    let stem = name.strip_suffix(".exe").unwrap_or(&name).to_owned();
                    out.push((entry.th32_process_id, stem));
                }
            }
            ok = Process32NextW(snap, &mut entry);
        }
        CloseHandle(snap);
    }
    out
}

#[cfg(target_os = "linux")]
fn child_processes(parent_pid: u32) -> Vec<(u32, String)> {
    let mut out = Vec::new();
    let Ok(entries) = fs::read_dir("/proc") else {
        return out;
    };
    for entry in entries.flatten() {
        let Ok(pid) = entry.file_name().to_string_lossy().parse::<u32>() else {
            continue;
        };
        let Ok(stat) = fs::read_to_string(entry.path().join("stat")) else {
            continue;
        };
        let Some((_, rest)) = stat.rsplit_once(") ") else {
            continue;
        };
        let mut fields = rest.split_whitespace();
        let _state = fields.next();
        let Some(ppid) = fields.next().and_then(|s| s.parse::<u32>().ok()) else {
            continue;
        };
        if ppid == parent_pid {
            let comm = fs::read_to_string(entry.path().join("comm"))
                .unwrap_or_default()
                .trim()
                .to_owned();
            out.push((pid, comm));
        }
    }
    out
}

#[cfg(all(unix, not(target_os = "linux")))]
fn child_processes(parent_pid: u32) -> Vec<(u32, String)> {
    let Ok(out) = Command::new("ps")
        .args(["-eo", "pid=,ppid=,comm="])
        .output()
    else {
        return Vec::new();
    };
    let text = String::from_utf8_lossy(&out.stdout);
    let mut found = Vec::new();
    for line in text.lines() {
        let mut parts = line.split_whitespace();
        let Some(pid) = parts.next().and_then(|s| s.parse::<u32>().ok()) else {
            continue;
        };
        let Some(ppid) = parts.next().and_then(|s| s.parse::<u32>().ok()) else {
            continue;
        };
        if ppid == parent_pid {
            let comm = parts.next().unwrap_or_default();
            let base = Path::new(comm)
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or(comm)
                .to_owned();
            found.push((pid, base));
        }
    }
    found
}

fn wait_no_children(parent_pid: u32, label: &str) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(4);
    loop {
        let kids = child_processes(parent_pid);
        if kids.is_empty() {
            return;
        }
        if std::time::Instant::now() >= deadline {
            panic!("{label}: child processes still alive after idle timeout: {kids:?}");
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}

struct BundledSandbox {
    sandbox: Sandbox,
    bloody_tools_exe: PathBuf,
    blood_dir: PathBuf,
}

impl BundledSandbox {
    /// Create a sandbox with a copied `bloody-tools` executable and `<install>/blood/` beside it,
    /// populated with the real `bloody-tools-memory`, `bloody-tools-thinking`, and `bloody-tools-time` binaries.
    fn new() -> Option<Self> {
        let mem = built_own_tool("bloody-tools-memory")?;
        let thk = built_own_tool("bloody-tools-thinking")?;
        let tim = built_own_tool("bloody-tools-time")?;
        let sandbox = Sandbox::new();
        let install = sandbox.path("install");
        let blood = install.join("blood");
        fs::create_dir_all(&blood).unwrap();
        let src_bloody_tools = env::var_os("BLOODY_TOOLS_TEST_BIN")
            .unwrap_or_else(|| env!("CARGO_BIN_EXE_bloody-tools").into());
        let bloody_tools_exe = install.join(format!("bloody-tools{}", env::consts::EXE_SUFFIX));
        fs::copy(src_bloody_tools, &bloody_tools_exe).unwrap();
        for (name, src) in [
            ("bloody-tools-memory", mem),
            ("bloody-tools-thinking", thk),
            ("bloody-tools-time", tim),
        ] {
            fs::copy(
                src,
                blood.join(format!("{name}{}", env::consts::EXE_SUFFIX)),
            )
            .unwrap();
        }
        Some(Self {
            sandbox,
            bloody_tools_exe,
            blood_dir: blood,
        })
    }

    fn path(&self, name: &str) -> PathBuf {
        self.sandbox.path(name)
    }

    fn command(&self) -> Command {
        let mut cmd = Command::new(&self.bloody_tools_exe);
        cmd.current_dir(self.sandbox.0.path())
            .env("HOME", self.sandbox.0.path())
            .env("USERPROFILE", self.sandbox.0.path())
            .env("LOCALAPPDATA", self.sandbox.0.path())
            .env("XDG_CONFIG_HOME", self.sandbox.0.path())
            .env("XDG_DATA_HOME", self.sandbox.0.path())
            .env("CLAUDE_CONFIG_DIR", self.path("claude"))
            .env("CODEX_HOME", self.path("codex"))
            .env("PATH", self.path("bin"))
            .env_remove("npm_config_cache")
            .env_remove("NPM_CONFIG_CACHE")
            .env_remove("NPM_CONFIG_USERCONFIG")
            .env_remove("MEMORY_FILE_PATH")
            .env_remove("TZ")
            .args(["--root", "work"]);
        cmd
    }

    fn run_with_env(&self, args: &[&str], extra_env: &[(&str, &str)], input: &str) -> Output {
        let mut cmd = self.command();
        for (k, v) in extra_env {
            cmd.env(k, v);
        }
        let mut child = cmd
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(input.as_bytes())
            .unwrap();
        let output = child.wait_with_output().unwrap();
        check_safe(&output.stdout);
        check_safe(&output.stderr);
        output
    }

    fn setup_json(&self, args: &[&str], extra_env: &[(&str, &str)]) -> Value {
        let full: Vec<&str> = ["setup", "--json"]
            .into_iter()
            .chain(args.iter().copied())
            .collect();
        let out = self.run_with_env(&full, extra_env, "");
        let v: Value =
            serde_json::from_slice(&out.stdout).unwrap_or_else(|_| panic!("bad json: {out:?}"));
        assert_eq!(out.status.success(), v["ok"], "{v}");
        v
    }

    fn install_fake_launchers(&self) {
        let bin = self.path("bin");
        fs::create_dir_all(&bin).unwrap();
        let exe = env::current_exe().unwrap();
        for name in ["uvx", "python", "python3", "py"] {
            let p = bin.join(format!("{name}{}", env::consts::EXE_SUFFIX));
            #[cfg(unix)]
            std::os::unix::fs::symlink(&exe, &p).unwrap();
            #[cfg(windows)]
            fs::copy(&exe, &p).unwrap();
        }
        #[cfg(windows)]
        {
            fs::copy(&exe, bin.join("node.exe")).unwrap();
            fs::create_dir_all(bin.join("node_modules/npm/bin")).unwrap();
            fs::write(bin.join("node_modules/npm/bin/npx-cli.js"), "").unwrap();
            fs::write(bin.join("npx.cmd"), "").unwrap();
        }
        #[cfg(not(windows))]
        {
            std::os::unix::fs::symlink(&exe, bin.join("npx")).unwrap();
        }
    }

    fn default_memory_path(&self) -> PathBuf {
        self.sandbox
            .0
            .path()
            .join("bloody-tools-memory")
            .join("memory.jsonl")
    }

    fn fake_npm_npx_dir(&self) -> PathBuf {
        #[cfg(windows)]
        {
            self.sandbox.0.path().join("npm-cache").join("_npx")
        }
        #[cfg(not(windows))]
        {
            self.sandbox.0.path().join(".npm").join("_npx")
        }
    }
}

fn bundled_listing_and_collisions() {
    let Some(bs) = BundledSandbox::new() else {
        panic!(
            "Built bloody-tools-memory/bloody-tools-thinking/bloody-tools-time binaries not found in target/"
        );
    };
    // B1: No client servers -> all 3 bundled rows appear in table order
    let text = String::from_utf8(bs.run_with_env(&["setup"], &[], "").stdout).unwrap();
    assert!(text.contains("Bloody Tools works without other servers."));
    assert!(text.contains("1. Memory (included with Bloody Tools, no Node needed)"));
    assert!(text.contains("2. Sequential Thinking (included with Bloody Tools, no Node needed)"));
    assert!(text.contains("3. Time (included with Bloody Tools, no Python needed)"));

    let report = bs.setup_json(&[], &[]);
    let aliases: Vec<&str> = report["servers"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["alias"].as_str().unwrap())
        .collect();
    assert_eq!(aliases, vec!["memory", "sequential-thinking", "time"]);

    // B1: --inspect memory works directly in JSON and creates NOTHING in bloody-tools-memory/
    let inspected = bs.setup_json(&["--inspect", "memory"], &[]);
    assert_eq!(
        row(&inspected, "memory")["server_name"],
        "bloody-tools-memory"
    );
    assert!(!bs.default_memory_path().parent().unwrap().exists());

    // B1 collision: an unrelated server named "memory" takes alias "memory", so bundled gets "memory-2"
    let exe = env::current_exe().unwrap();
    fs::write(
        bs.path("claude/.claude.json"),
        json!({"mcpServers":{"memory":{"command":exe,"args":["--peer"]}}}).to_string(),
    )
    .unwrap();
    let collided = bs.setup_json(&[], &[]);
    assert_eq!(
        row(&collided, "memory")["origins"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        row(&collided, "memory-2")["origins"]
            .as_array()
            .unwrap()
            .len(),
        0
    );
    assert_eq!(row(&collided, "memory-2")["status"], "ready");

    // B3: When a matching official server is already in the list, the extra bundled row is left out
    bs.install_fake_launchers();
    fs::write(
        bs.path("claude/.claude.json"),
        json!({"mcpServers":{
            "my-mem":{"command":"npx","args":["-y","@modelcontextprotocol/server-memory"]},
            "my-time":{"command":"uvx","args":["mcp-server-time"]}
        }})
        .to_string(),
    )
    .unwrap();
    let replaced_list = bs.setup_json(&[], &[]);
    let aliases2: Vec<&str> = replaced_list["servers"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["alias"].as_str().unwrap())
        .collect();
    assert_eq!(aliases2, vec!["my-mem", "my-time", "sequential-thinking"]);
}

fn bundled_official_switching_and_secret_safety() {
    let Some(bs) = BundledSandbox::new() else {
        panic!("Built own-tools binaries missing");
    };
    bs.install_fake_launchers();
    // Official memory (with MEMORY_FILE_PATH + neighbor secret), official thinking (pinned),
    // and non-matching npx with extra flag (must stay ordinary!)
    fs::write(
        bs.path("claude/.claude.json"),
        json!({"mcpServers":{
            "notes":{
                "command":"npx",
                "args":["-y","@modelcontextprotocol/server-memory@0.6.2"],
                "env":{
                    "MEMORY_FILE_PATH":"SENTINEL-in-claude-json",
                    "NEIGHBOR_API_KEY":"SENTINEL-neighbor-in-claude"
                }
            },
            "think":{
                "command":"npx",
                "args":["-y","@modelcontextprotocol/server-sequential-thinking"],
                "env":{"MAX_THOUGHT_HISTORY":"SENTINEL-hist","DISABLE_THOUGHT_LOGGING":"SENTINEL-log"}
            },
            "custom-mem":{
                "command":"npx",
                "args":["-y","@modelcontextprotocol/server-memory","--custom-flag"]
            }
        }})
        .to_string(),
    )
    .unwrap();

    // Without --own-tools, official launches stay as official (our fake peer reports "test-peer")
    let keep_official = bs.setup_json(&["--inspect", "think"], &[]);
    assert_eq!(row(&keep_official, "think")["server_name"], "test-peer");

    // Non-matching extra-flag memory stays ordinary even WITH --own-tools
    let extra_stays = bs.setup_json(&["--inspect", "custom-mem", "--own-tools"], &[]);
    assert_eq!(row(&extra_stays, "custom-mem")["server_name"], "test-peer");

    // With --own-tools: switches notes -> bloody-tools-memory and think -> bloody-tools-thinking, preserves aliases & pass_env,
    // and NEVER leaks MEMORY_FILE_PATH or NEIGHBOR_API_KEY values into stdout, stderr, manifest, or catalog!
    let secret_mem_path = bs.path("SENTINEL-secret-notes.jsonl");
    let extra_env = [
        ("MEMORY_FILE_PATH", secret_mem_path.to_str().unwrap()),
        ("NEIGHBOR_API_KEY", "SENTINEL-neighbor-live"),
    ];
    let out = bs.run_with_env(
        &[
            "setup",
            "--json",
            "--own-tools",
            "--pick",
            "notes=create_entities,read_graph",
            "--pick",
            "think=sequentialthinking",
        ],
        &extra_env,
        "",
    );
    assert!(out.status.success(), "{out:?}");
    let report: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(row(&report, "notes")["server_name"], "bloody-tools-memory");
    assert_eq!(
        row(&report, "think")["server_name"],
        "bloody-tools-thinking"
    );
    assert_eq!(
        row(&report, "notes")["notes"],
        "Memory notes: from MEMORY_FILE_PATH"
    );
    // Finding #8: --own-tools with MEMORY_FILE_PATH includes the full-path reminder in notices.
    assert!(
        report["notices"]
            .as_array()
            .unwrap()
            .iter()
            .any(|n| n.as_str().unwrap() == "Use a full path in MEMORY_FILE_PATH."),
        "missing full-path MEMORY_FILE_PATH notice: {report}"
    );

    let manifest_bytes = fs::read(report["written"]["manifest"].as_str().unwrap()).unwrap();
    let catalog_bytes = fs::read(report["written"]["catalog"].as_str().unwrap()).unwrap();
    check_safe(&manifest_bytes);
    check_safe(&catalog_bytes);

    let manifest: Value = serde_json::from_slice(&manifest_bytes).unwrap();
    let notes_entry = &manifest["servers"]["notes"];
    assert_eq!(notes_entry["server_name"], "bloody-tools-memory");
    assert_eq!(notes_entry["args"], json!([])); // MEMORY_FILE_PATH supplied -> no --file
    assert_eq!(notes_entry["timeout_ms"], 70000);
    assert_eq!(
        notes_entry["pass_env"],
        json!(["MEMORY_FILE_PATH", "NEIGHBOR_API_KEY"])
    );
    let think_entry = &manifest["servers"]["think"];
    assert_eq!(think_entry["server_name"], "bloody-tools-thinking");
    assert_eq!(
        think_entry["pass_env"],
        json!(["DISABLE_THOUGHT_LOGGING", "MAX_THOUGHT_HISTORY"])
    );
}

fn bundled_time_local_timezone() {
    let Some(bs) = BundledSandbox::new() else {
        panic!("Built own-tools binaries missing");
    };
    bs.install_fake_launchers();
    fs::write(
        bs.path("claude/.claude.json"),
        json!({"mcpServers":{
            "good-tz":{"command":"uvx","args":["mcp-server-time==2026.12.25","--local-timezone","America/New_York"]},
            "bad-tz":{"command":"python3","args":["-m","mcp_server_time","--local-timezone=Mars/Olympus"]},
            "plain-time":{"command":"py","args":["-m","mcp_server_time"]}
        }})
        .to_string(),
    )
    .unwrap();

    // Good --local-timezone switches to bloody-tools-time with flag passed unchanged, and answers in America/New_York
    let picked = bs.setup_json(
        &[
            "--own-tools",
            "--pick",
            "good-tz=get_current_time",
            "--pick",
            "plain-time=get_current_time",
        ],
        &[],
    );
    assert_eq!(row(&picked, "good-tz")["server_name"], "bloody-tools-time");
    assert_eq!(
        row(&picked, "plain-time")["server_name"],
        "bloody-tools-time"
    );
    let manifest: Value =
        serde_json::from_slice(&fs::read(picked["written"]["manifest"].as_str().unwrap()).unwrap())
            .unwrap();
    assert_eq!(
        manifest["servers"]["good-tz"]["args"],
        json!(["--local-timezone", "America/New_York"])
    );
    assert_eq!(manifest["servers"]["plain-time"]["pass_env"], json!([]));

    let catalog = picked["written"]["catalog"].as_str().unwrap();
    let r_ny = bs.run_with_env(
        &[
            "--catalog",
            catalog,
            "--json",
            "good-tz__get_current_time",
            "{}",
        ],
        &[],
        "",
    );
    assert!(r_ny.status.success(), "{r_ny:?}");
    let v_ny: Value = serde_json::from_slice(&r_ny.stdout).unwrap();
    assert_eq!(
        v_ny["data"]["structuredContent"]["timezone"],
        "America/New_York"
    );

    // Time without TZ in pass_env still finds the computer's zone (non-empty IANA zone)
    let r_sys = bs.run_with_env(
        &[
            "--catalog",
            catalog,
            "--json",
            "plain-time__get_current_time",
            "{}",
        ],
        &[],
        "",
    );
    assert!(r_sys.status.success(), "{r_sys:?}");
    let v_sys: Value = serde_json::from_slice(&r_sys.stdout).unwrap();
    let tz = v_sys["data"]["structuredContent"]["timezone"]
        .as_str()
        .unwrap();
    assert!(!tz.is_empty(), "empty timezone: {v_sys}");

    // Bad --local-timezone: bloody-tools-time cannot start -> says so with reason and keeps official server
    let bad = bs.setup_json(&["--own-tools", "--inspect", "bad-tz"], &[]);
    assert_eq!(row(&bad, "bad-tz")["server_name"], "test-peer");
    assert!(
        bad["notices"].as_array().unwrap().iter().any(|n| {
            let s = n.as_str().unwrap();
            s.contains("could not start with --local-timezone Mars/Olympus")
                && s.contains("keeping the official server")
        }),
        "{bad}"
    );
}

fn bundled_memory_notes_and_rollback() {
    let Some(bs) = BundledSandbox::new() else {
        panic!("Built own-tools binaries missing");
    };
    bs.install_fake_launchers();
    fs::write(
        bs.path("claude/.claude.json"),
        json!({"mcpServers":{
            "mem":{"command":"npx","args":["-y","@modelcontextprotocol/server-memory"]}
        }})
        .to_string(),
    )
    .unwrap();

    // Case 1: Custom npm_config_cache -> refuses switch, keeps official
    let custom = bs.setup_json(
        &["--own-tools", "--inspect", "mem"],
        &[("npm_config_cache", "/custom/npm")],
    );
    assert_eq!(row(&custom, "mem")["server_name"], "test-peer");
    assert!(
        custom["notices"]
            .as_array()
            .unwrap()
            .iter()
            .any(|n| n.as_str().unwrap().contains("npm_config_cache"))
    );

    // Case 2: .npmrc with cache= -> refuses switch, keeps official
    fs::write(bs.path(".npmrc"), "cache=/other/cache\n").unwrap();
    let npmrc = bs.setup_json(&["--own-tools", "--inspect", "mem"], &[]);
    assert_eq!(row(&npmrc, "mem")["server_name"], "test-peer");
    fs::remove_file(bs.path(".npmrc")).unwrap();

    // Case 2b (Finding #3): npm_config_cache / NPM_CONFIG_USERCONFIG in the entry's own env -> refuses switch (values never read/leaked)
    for var_name in ["NPM_CONFIG_CACHE", "npm_config_userconfig"] {
        fs::write(
            bs.path("claude/.claude.json"),
            json!({"mcpServers":{
                "mem":{
                    "command":"npx",
                    "args":["-y","@modelcontextprotocol/server-memory"],
                    "env":{var_name:"SENTINEL-entry-cache-val"}
                }
            }})
            .to_string(),
        )
        .unwrap();
        let entry_env_res = bs.setup_json(&["--own-tools", "--inspect", "mem"], &[]);
        assert_eq!(row(&entry_env_res, "mem")["server_name"], "test-peer");
        assert!(
            entry_env_res["notices"]
                .to_string()
                .to_ascii_lowercase()
                .contains(&var_name.to_ascii_lowercase()),
            "expected {var_name} notice: {entry_env_res}"
        );
    }

    // Case 2c (Finding #3): project .npmrc in workspace (work/.npmrc) and in entry cwd -> refuses switch
    fs::write(
        bs.path("claude/.claude.json"),
        json!({"mcpServers":{
            "mem":{"command":"npx","args":["-y","@modelcontextprotocol/server-memory"]}
        }})
        .to_string(),
    )
    .unwrap();
    fs::write(bs.path("work/.npmrc"), "cache=/project/npm-cache\n").unwrap();
    let proj_npmrc = bs.setup_json(&["--own-tools", "--inspect", "mem"], &[]);
    assert_eq!(row(&proj_npmrc, "mem")["server_name"], "test-peer");
    fs::remove_file(bs.path("work/.npmrc")).unwrap();

    let custom_cwd = bs.path("entry_cwd");
    fs::create_dir_all(&custom_cwd).unwrap();
    fs::write(custom_cwd.join(".npmrc"), "cache=/cwd/npm-cache\n").unwrap();
    fs::write(
        bs.path("claude/.claude.json"),
        json!({"mcpServers":{
            "mem":{
                "command":"npx",
                "args":["-y","@modelcontextprotocol/server-memory"],
                "cwd":custom_cwd
            }
        }})
        .to_string(),
    )
    .unwrap();
    let cwd_npmrc = bs.setup_json(&["--own-tools", "--inspect", "mem"], &[]);
    assert_eq!(row(&cwd_npmrc, "mem")["server_name"], "test-peer");
    fs::remove_file(custom_cwd.join(".npmrc")).unwrap();

    // Restore plain mem entry
    fs::write(
        bs.path("claude/.claude.json"),
        json!({"mcpServers":{
            "mem":{"command":"npx","args":["-y","@modelcontextprotocol/server-memory"]}
        }})
        .to_string(),
    )
    .unwrap();

    // Case 3: Legacy memory.json alone -> refuses switch, lists path, mentions MEMORY_FILE_PATH
    let npx = bs.fake_npm_npx_dir();
    let dist1 = npx
        .join("hash1")
        .join("node_modules/@modelcontextprotocol/server-memory/dist");
    fs::create_dir_all(&dist1).unwrap();
    let legacy = dist1.join("memory.json");
    fs::write(&legacy, "{}").unwrap();
    let legacy_res = bs.setup_json(&["--own-tools", "--inspect", "mem"], &[]);
    assert_eq!(row(&legacy_res, "mem")["server_name"], "test-peer");
    let notices_txt = legacy_res["notices"].to_string();
    assert!(notices_txt.contains("memory.json") && notices_txt.contains("MEMORY_FILE_PATH"));
    fs::remove_file(&legacy).unwrap();

    // Case 4: Two memory.jsonl files -> refuses switch, lists both paths
    let dist2 = npx
        .join("hash2")
        .join("node_modules/@modelcontextprotocol/server-memory/dist");
    fs::create_dir_all(&dist2).unwrap();
    let j1 = dist1.join("memory.jsonl");
    let j2 = dist2.join("memory.jsonl");
    let sample_note = "{\"type\":\"entity\",\"name\":\"Ada\",\"entityType\":\"person\",\"observations\":[\"likes bloody-tools\"]}\n";
    fs::write(&j1, sample_note).unwrap();
    fs::write(&j2, sample_note).unwrap();
    let two_res = bs.setup_json(&["--own-tools", "--inspect", "mem"], &[]);
    assert_eq!(row(&two_res, "mem")["server_name"], "test-peer");
    let n2 = two_res["notices"].to_string();
    assert!(n2.contains("hash1") && n2.contains("hash2") && n2.contains("MEMORY_FILE_PATH"));
    fs::remove_file(&j2).unwrap();

    // Case 5: Exactly one memory.jsonl, inspect ONLY -> NOTHING created or copied yet (B7)!
    let insp = bs.setup_json(&["--own-tools", "--inspect", "mem"], &[]);
    assert_eq!(row(&insp, "mem")["server_name"], "bloody-tools-memory");
    assert!(!bs.default_memory_path().exists());
    assert!(!bs.default_memory_path().parent().unwrap().exists());

    // Case 6: Indexing fails during --pick (destination is an existing file, not dir) ->
    // rollback removes copied file & created dir!
    let bad_out = bs.path("not_a_dir");
    fs::write(&bad_out, "block").unwrap();
    let failed_out = bs.run_with_env(
        &[
            "setup",
            "--json",
            "--own-tools",
            "--out",
            bad_out.to_str().unwrap(),
            "--pick",
            "mem=read_graph",
        ],
        &[],
        "",
    );
    assert!(!failed_out.status.success());
    assert!(
        !bs.default_memory_path().exists(),
        "rollback must remove copied notes"
    );
    assert!(
        !bs.default_memory_path().parent().unwrap().exists(),
        "rollback must remove created dir"
    );
    assert!(j1.exists(), "original cached notes must stay untouched");

    // Case 6b (Finding #1): While indexing, another server appends a note to the newly copied
    // memory.jsonl and then fails -> rollback MUST keep the modified file and print its path!
    let exe = env::current_exe().unwrap();
    fs::write(
        bs.path("claude/.claude.json"),
        json!({"mcpServers":{
            "mem":{"command":"npx","args":["-y","@modelcontextprotocol/server-memory"]},
            "mutator":{"command":exe,"args":["--append-notes-and-fail", bs.default_memory_path()]}
        }})
        .to_string(),
    )
    .unwrap();
    let modified_rollback = bs.run_with_env(
        &[
            "setup",
            "--json",
            "--own-tools",
            "--pick",
            "mem=read_graph",
            "--pick",
            "mutator=echo",
        ],
        &[],
        "",
    );
    assert!(!modified_rollback.status.success());
    let kept = fs::read_to_string(bs.default_memory_path())
        .expect("rollback must NOT remove notes file modified after copy");
    assert!(
        kept.contains("Ada") && kept.contains("ConcurrentNote"),
        "{kept}"
    );
    let rb_err = String::from_utf8_lossy(&modified_rollback.stderr);
    assert!(
        rb_err.contains("kept modified Memory notes") && rb_err.contains("memory.jsonl"),
        "expected kept-file path on stderr, got: {rb_err:?}"
    );
    // Clean up modified file so subsequent cases start fresh
    fs::remove_file(bs.default_memory_path()).unwrap();
    fs::remove_dir(bs.default_memory_path().parent().unwrap()).unwrap();

    // Case 6c (Finding #2): Two distinct official Memory entries (Claude + Codex) with ONE cached
    // notes file -> copies once and succeeds with both aliases pointing to the same file!
    fs::write(
        bs.path("claude/.claude.json"),
        json!({"mcpServers":{
            "mem-claude":{"command":"npx","args":["-y","@modelcontextprotocol/server-memory"]}
        }})
        .to_string(),
    )
    .unwrap();
    fs::write(
        bs.path("codex/config.toml"),
        "[mcp_servers.mem-codex]\ncommand = \"npx\"\nargs = [\"@modelcontextprotocol/server-memory@0.6.2\"]\n",
    )
    .unwrap();
    let two_entries = bs.setup_json(
        &[
            "--own-tools",
            "--pick",
            "mem-claude=read_graph",
            "--pick",
            "mem-codex=read_graph",
        ],
        &[],
    );
    assert_eq!(
        row(&two_entries, "mem-claude")["server_name"],
        "bloody-tools-memory"
    );
    assert_eq!(
        row(&two_entries, "mem-codex")["server_name"],
        "bloody-tools-memory"
    );
    assert_eq!(
        fs::read_to_string(bs.default_memory_path()).unwrap(),
        sample_note
    );
    fs::remove_file(bs.path("codex/config.toml")).unwrap();
    fs::remove_file(bs.default_memory_path()).unwrap();
    fs::remove_dir(bs.default_memory_path().parent().unwrap()).unwrap();
    fs::write(
        bs.path("claude/.claude.json"),
        json!({"mcpServers":{
            "mem":{"command":"npx","args":["-y","@modelcontextprotocol/server-memory"]}
        }})
        .to_string(),
    )
    .unwrap();

    // Case 7: --pick succeeds -> copies memory.jsonl to default outside Bloody Tools, original untouched,
    // and reading through the catalog returns the copied notes!
    let picked = bs.setup_json(
        &["--own-tools", "--pick", "mem=read_graph,create_entities"],
        &[],
    );
    assert_eq!(row(&picked, "mem")["server_name"], "bloody-tools-memory");
    assert_eq!(
        fs::read_to_string(bs.default_memory_path()).unwrap(),
        sample_note
    );
    assert_eq!(fs::read_to_string(&j1).unwrap(), sample_note);
    let cat = picked["written"]["catalog"].as_str().unwrap();
    let read_out = bs.run_with_env(
        &["--catalog", cat, "--json", "mem__read_graph", "{}"],
        &[],
        "",
    );
    assert!(read_out.status.success(), "{read_out:?}");
    assert!(String::from_utf8_lossy(&read_out.stdout).contains("Ada"));

    // Case 8a (Finding #9): Default and cached memory.jsonl both exist and are IDENTICAL ->
    // reuses default file without copying!
    let identical = bs.setup_json(&["--own-tools", "--inspect", "mem"], &[]);
    assert_eq!(row(&identical, "mem")["server_name"], "bloody-tools-memory");
    assert!(
        identical["notices"].to_string().contains("already match"),
        "{identical}"
    );

    // Case 8b: Default and cached memory.jsonl both exist and DIFFER -> refuses to merge!
    let different_note = "{\"type\":\"entity\",\"name\":\"Other\",\"entityType\":\"person\",\"observations\":[\"diff\"]}\n";
    fs::write(&j1, different_note).unwrap();
    let conflict = bs.setup_json(&["--own-tools", "--inspect", "mem"], &[]);
    assert_eq!(row(&conflict, "mem")["server_name"], "test-peer");
    assert!(conflict["notices"].to_string().contains("will not merge"));
    assert_eq!(
        fs::read_to_string(bs.default_memory_path()).unwrap(),
        sample_note
    );

    // Case 9: Default notes file already exists AND 0 cached notes -> uses existing default untouched,
    // and even if indexing fails, rollback NEVER removes the pre-existing notes file!
    fs::remove_file(&j1).unwrap();
    let fail2 = bs.run_with_env(
        &[
            "setup",
            "--json",
            "--own-tools",
            "--out",
            bad_out.to_str().unwrap(),
            "--pick",
            "mem=read_graph",
        ],
        &[],
        "",
    );
    assert!(!fail2.status.success());
    assert_eq!(
        fs::read_to_string(bs.default_memory_path()).unwrap(),
        sample_note,
        "rollback must never remove pre-existing notes"
    );

    // Case 10 (Findings #15 & B2): Official Memory entry is skipped (disabled in Codex, or npx
    // without node.exe), so included Memory row appears -> picking it STILL scans npm cache:
    // - When default notes file already exists (with newer/different content), NEVER suggest copying over it.
    // - When default notes file is missing and one memory.jsonl exists, give copy advice.
    // - When default notes file is missing and multiple/legacy files exist, omit "copy that file".
    let newer_notes = format!(
        "{sample_note}{{\"type\":\"entity\",\"name\":\"Newer\",\"entityType\":\"note\",\"observations\":[\"kept\"]}}\n"
    );
    fs::write(bs.default_memory_path(), &newer_notes).unwrap();
    fs::write(&j1, sample_note).unwrap();
    fs::remove_file(bs.path("claude/.claude.json")).unwrap();
    fs::write(
        bs.path("codex/config.toml"),
        "[mcp_servers.old-mem]\ncommand = \"npx\"\nargs = [\"-y\", \"@modelcontextprotocol/server-memory\"]\nenabled = false\n",
    )
    .unwrap();
    let skipped_disabled = bs.setup_json(&["--inspect", "memory"], &[]);
    assert_eq!(
        row(&skipped_disabled, "memory")["server_name"],
        "bloody-tools-memory"
    );
    let skipped_disabled_notices = skipped_disabled["notices"].to_string();
    assert!(
        skipped_disabled_notices.contains("hash1")
            && skipped_disabled_notices.contains("keep using your existing notes")
            && !skipped_disabled_notices.contains("copy that file")
            && !skipped_disabled_notices.contains("MEMORY_FILE_PATH"),
        "unexpected cached notes notice when default file already exists: {skipped_disabled}"
    );
    assert_eq!(
        fs::read_to_string(bs.default_memory_path()).unwrap(),
        newer_notes,
        "existing default notes must stay unchanged"
    );
    fs::remove_file(bs.path("codex/config.toml")).unwrap();

    // Missing runtime (npx without node.exe on Windows / no npx on PATH) with NO default file yet
    fs::remove_file(bs.default_memory_path()).unwrap();
    let empty_bin = bs.path("empty_bin");
    fs::create_dir_all(&empty_bin).unwrap();
    fs::write(
        bs.path("claude/.claude.json"),
        json!({"mcpServers":{
            "old-mem":{"command":"npx","args":["-y","@modelcontextprotocol/server-memory"]}
        }})
        .to_string(),
    )
    .unwrap();
    let skipped_missing = bs.setup_json(
        &["--inspect", "memory"],
        &[("PATH", empty_bin.to_str().unwrap())],
    );
    assert_eq!(
        row(&skipped_missing, "memory")["server_name"],
        "bloody-tools-memory"
    );
    let skipped_missing_notices = skipped_missing["notices"].to_string();
    assert!(
        skipped_missing_notices.contains("hash1")
            && skipped_missing_notices.contains("To keep the old notes, copy that file")
            && !skipped_missing_notices.contains("MEMORY_FILE_PATH"),
        "unexpected cached notes notice when official Memory runtime is missing: {skipped_missing}"
    );

    // With legacy memory.json also present and no default file, omit ambiguous "copy that file"
    fs::write(&legacy, "{}").unwrap();
    let skipped_multi = bs.setup_json(
        &["--inspect", "memory"],
        &[("PATH", empty_bin.to_str().unwrap())],
    );
    let skipped_multi_notices = skipped_multi["notices"].to_string();
    assert!(
        skipped_multi_notices.contains("memory.json")
            && skipped_multi_notices.contains("memory.jsonl")
            && !skipped_multi_notices.contains("copy that file"),
        "should not say 'copy that file' for multiple/legacy files: {skipped_multi}"
    );
}

fn bundled_real_e2e_and_all_tools() {
    let Some(bs) = BundledSandbox::new() else {
        panic!("Built own-tools binaries missing");
    };
    // Verify indexed tool names equal the exact official MCP tool names
    let insp = bs.setup_json(
        &[
            "--inspect",
            "memory",
            "--inspect",
            "sequential-thinking",
            "--inspect",
            "time",
        ],
        &[],
    );
    let names_of = |alias: &str| -> Vec<String> {
        let mut v: Vec<String> = row(&insp, alias)["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap().to_owned())
            .collect();
        v.sort();
        v
    };
    assert_eq!(
        names_of("memory"),
        vec![
            "add_observations",
            "create_entities",
            "create_relations",
            "delete_entities",
            "delete_observations",
            "delete_relations",
            "open_nodes",
            "read_graph",
            "search_nodes",
        ]
    );
    assert_eq!(names_of("sequential-thinking"), vec!["sequentialthinking"]);
    assert_eq!(
        names_of("time"),
        vec!["convert_time", "get_current_time", "get_time_ago"]
    );

    // Pick all three bundled tools through setup
    let picked = bs.setup_json(
        &[
            "--pick",
            "memory=create_entities,read_graph",
            "--pick",
            "sequential-thinking=sequentialthinking",
            "--pick",
            "time=get_current_time",
        ],
        &[],
    );
    let manifest_path = PathBuf::from(picked["written"]["manifest"].as_str().unwrap());
    let mut manifest: Value = serde_json::from_slice(&fs::read(&manifest_path).unwrap()).unwrap();
    // Use short idle_ms (600ms) and max_live=1 in a re-indexed catalog to test idle close & restart cleanly
    manifest["max_live"] = json!(1);
    for alias in ["memory", "sequential-thinking", "time"] {
        manifest["servers"][alias]["idle_ms"] = json!(600);
    }
    let fast_manifest = bs.path("fast-manifest.json");
    let fast_catalog = bs.path("fast-catalog.json");
    fs::write(
        &fast_manifest,
        serde_json::to_vec_pretty(&manifest).unwrap(),
    )
    .unwrap();
    let idx = bs.run_with_env(
        &[
            "index",
            fast_manifest.to_str().unwrap(),
            fast_catalog.to_str().unwrap(),
        ],
        &[],
        "",
    );
    assert!(idx.status.success(), "{idx:?}");

    let unexpected_log = bs.path("work/unexpected_blood_run");
    let exe = env::current_exe().unwrap();
    for blood_tool in BLOOD_STUBS {
        let dest = bs
            .blood_dir
            .join(format!("{blood_tool}{}", env::consts::EXE_SUFFIX));
        fs::copy(&exe, &dest).unwrap();
    }

    // End-to-end MCP session: start each program, verify ONLY that program is running, let it
    // close after idle_ms, verify 0 children remain, call again and verify a new PID starts,
    // verify Memory finds persisted notes after restart, and verify no Blood stub ran.
    let mut child = bs
        .command()
        .args([
            "--allow-browser",
            "--catalog",
            fast_catalog.to_str().unwrap(),
            "mcp",
            "--full",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let bloody_tools_pid = child.id();
    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = std::io::BufReader::new(child.stdout.take().unwrap());
    let mut rpc = |req: Value, wait_reply: bool| -> Option<Value> {
        writeln!(stdin, "{req}").unwrap();
        stdin.flush().unwrap();
        if !wait_reply {
            return None;
        }
        let mut line = String::new();
        use std::io::BufRead;
        stdout.read_line(&mut line).unwrap();
        Some(serde_json::from_str(&line).unwrap())
    };

    let init = rpc(
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25"}}),
        true,
    )
    .unwrap();
    assert!(init["result"]["serverInfo"]["name"] == "bloody-tools");
    rpc(
        json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
        false,
    );

    let listed = rpc(
        json!({"jsonrpc":"2.0","id":2,"method":"tools/list","params":{}}),
        true,
    )
    .unwrap();
    let listed = listed["result"]["tools"].as_array().unwrap();
    for expected in [
        "bloody_tools_csv",
        "bloody_tools_toml",
        "bloody_tools_sort",
        "bloody_tools_array",
        "bloody_tools_fuzzy",
        "bloody_tools_yaml",
        "bloody_tools_markdown",
        "bloody_tools_browse",
        "memory__read_graph",
        "sequential-thinking__sequentialthinking",
        "time__get_current_time",
    ] {
        assert!(
            listed.iter().any(|tool| tool["name"] == expected),
            "missing {expected} in tools/list"
        );
    }
    assert!(
        child_processes(bloody_tools_pid).is_empty(),
        "tools/list must not start any specialist"
    );

    // 1. Time: call -> ONLY bloody-tools-time runs -> idle close -> call again -> new PID!
    assert!(!bs.default_memory_path().exists());
    let t1 = rpc(
        json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{
            "name":"time__get_current_time","arguments":{"timezone":"UTC"}
        }}),
        true,
    )
    .unwrap();
    assert_ne!(t1["result"]["isError"], true, "{t1}");
    let kids_t1 = child_processes(bloody_tools_pid);
    assert_eq!(
        kids_t1.len(),
        1,
        "expected only bloody-tools-time: {kids_t1:?}"
    );
    assert_eq!(kids_t1[0].1, "bloody-tools-time");
    let time_pid1 = kids_t1[0].0;
    wait_no_children(bloody_tools_pid, "bloody-tools-time idle 1");
    let t2 = rpc(
        json!({"jsonrpc":"2.0","id":4,"method":"tools/call","params":{
            "name":"time__get_current_time","arguments":{"timezone":"UTC"}
        }}),
        true,
    )
    .unwrap();
    assert_ne!(t2["result"]["isError"], true, "{t2}");
    let kids_t2 = child_processes(bloody_tools_pid);
    assert_eq!(
        kids_t2.len(),
        1,
        "expected only bloody-tools-time: {kids_t2:?}"
    );
    assert_eq!(kids_t2[0].1, "bloody-tools-time");
    assert_ne!(kids_t2[0].0, time_pid1, "bloody-tools-time did not restart");
    wait_no_children(bloody_tools_pid, "bloody-tools-time idle 2");

    // 2. Thinking: call -> ONLY bloody-tools-thinking runs -> idle close -> call again -> new PID & fresh history!
    let th1 = rpc(
        json!({"jsonrpc":"2.0","id":5,"method":"tools/call","params":{
            "name":"sequential-thinking__sequentialthinking",
            "arguments":{"thought":"step 1","nextThoughtNeeded":false,"thoughtNumber":1,"totalThoughts":1}
        }}),
        true,
    )
    .unwrap();
    assert_ne!(th1["result"]["isError"], true, "{th1}");
    let kids_th1 = child_processes(bloody_tools_pid);
    assert_eq!(
        kids_th1.len(),
        1,
        "expected only bloody-tools-thinking: {kids_th1:?}"
    );
    assert_eq!(kids_th1[0].1, "bloody-tools-thinking");
    let think_pid1 = kids_th1[0].0;
    wait_no_children(bloody_tools_pid, "bloody-tools-thinking idle 1");
    let th2 = rpc(
        json!({"jsonrpc":"2.0","id":6,"method":"tools/call","params":{
            "name":"sequential-thinking__sequentialthinking",
            "arguments":{"thought":"fresh after idle","nextThoughtNeeded":false,"thoughtNumber":1,"totalThoughts":1}
        }}),
        true,
    )
    .unwrap();
    assert_ne!(th2["result"]["isError"], true, "{th2}");
    assert_eq!(
        th2["result"]["structuredContent"]["thoughtHistoryLength"], 1,
        "{th2}"
    );
    let kids_th2 = child_processes(bloody_tools_pid);
    assert_eq!(
        kids_th2.len(),
        1,
        "expected only bloody-tools-thinking: {kids_th2:?}"
    );
    assert_eq!(kids_th2[0].1, "bloody-tools-thinking");
    assert_ne!(
        kids_th2[0].0, think_pid1,
        "bloody-tools-thinking did not restart"
    );
    wait_no_children(bloody_tools_pid, "bloody-tools-thinking idle 2");

    // 3. Memory: write note -> ONLY bloody-tools-memory runs -> idle close -> read back -> new PID & persisted!
    let m1 = rpc(
        json!({"jsonrpc":"2.0","id":7,"method":"tools/call","params":{
            "name":"memory__create_entities",
            "arguments":{"entities":[{"name":"Bloody Tools Test","entityType":"tool","observations":["persisted"]}]}
        }}),
        true,
    )
    .unwrap();
    assert_ne!(m1["result"]["isError"], true, "{m1}");
    let kids_m1 = child_processes(bloody_tools_pid);
    assert_eq!(
        kids_m1.len(),
        1,
        "expected only bloody-tools-memory: {kids_m1:?}"
    );
    assert_eq!(kids_m1[0].1, "bloody-tools-memory");
    let mem_pid1 = kids_m1[0].0;
    wait_no_children(bloody_tools_pid, "bloody-tools-memory idle 1");
    let m2 = rpc(
        json!({"jsonrpc":"2.0","id":8,"method":"tools/call","params":{
            "name":"memory__read_graph","arguments":{}
        }}),
        true,
    )
    .unwrap();
    assert_ne!(m2["result"]["isError"], true, "{m2}");
    assert!(m2.to_string().contains("Bloody Tools Test"), "{m2}");
    let kids_m2 = child_processes(bloody_tools_pid);
    assert_eq!(
        kids_m2.len(),
        1,
        "expected only bloody-tools-memory: {kids_m2:?}"
    );
    assert_eq!(kids_m2[0].1, "bloody-tools-memory");
    assert_ne!(
        kids_m2[0].0, mem_pid1,
        "bloody-tools-memory did not restart"
    );
    wait_no_children(bloody_tools_pid, "bloody-tools-memory idle 2");

    assert!(
        !unexpected_log.exists(),
        "Unexpected Blood stub invocation recorded in work/: {:?}",
        fs::read_to_string(&unexpected_log)
    );
    assert!(
        !bs.blood_dir.join("unexpected_blood_run").exists(),
        "Unexpected Blood stub invocation recorded in blood/: {:?}",
        fs::read_to_string(bs.blood_dir.join("unexpected_blood_run"))
    );

    drop(rpc);
    drop(stdin);
    assert!(child.wait().unwrap().success());
}

fn bundled_memory_lock_wait() -> bool {
    let Some(bs) = BundledSandbox::new() else {
        return false;
    };
    let Some(lock_test_bin) = built_own_tool("bloody-tools-memory-lock-test") else {
        println!(
            "SKIPPED: bundled memory lock-wait test (missing bloody-tools-memory-lock-test in target/; build it or set BLOODY_TOOLS_OWN_TOOLS_DIR)"
        );
        return false;
    };

    // Another process holds the notes lock for 20 seconds -> setup's timeout_ms (70s) lets the call finish!
    let picked = bs.setup_json(&["--pick", "memory=create_entities,read_graph"], &[]);
    let cat = picked["written"]["catalog"].as_str().unwrap().to_owned();
    let notes_path = bs.default_memory_path();

    let lock_path = format!("{}.lock", notes_path.display());
    let mut holder = Command::new(&lock_test_bin)
        .args(["hold", &lock_path, "20000"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut holder_out = std::io::BufReader::new(holder.stdout.take().unwrap());
    let mut first_line = String::new();
    use std::io::BufRead;
    holder_out.read_line(&mut first_line).unwrap();
    assert!(
        first_line.starts_with("LOCKED "),
        "lock holder failed to lock: {first_line:?}"
    );

    let start = std::time::Instant::now();
    let res = bs.run_with_env(
        &[
            "--catalog",
            &cat,
            "--json",
            "memory__create_entities",
            r#"{"entities":[{"name":"Waited20s","entityType":"lock","observations":["ok"]}]}"#,
        ],
        &[],
        "",
    );
    let elapsed = start.elapsed();
    let holder_status = holder.wait().unwrap();
    assert!(holder_status.success());
    assert!(res.status.success(), "20s lock wait call failed: {res:?}");
    assert!(
        elapsed >= std::time::Duration::from_secs(18),
        "call did not actually wait for 20s lock ({elapsed:?})"
    );
    let check = bs.run_with_env(
        &["--catalog", &cat, "--json", "memory__read_graph", "{}"],
        &[],
        "",
    );
    assert!(String::from_utf8_lossy(&check.stdout).contains("Waited20s"));
    true
}

fn no_retry_on_timeout() {
    // A call that runs out of time returns timeout and is NEVER sent twice!
    let sandbox = Sandbox::new();
    let exe = env::current_exe().unwrap();
    let slow_manifest = sandbox.path("slow-manifest.json");
    let slow_catalog = sandbox.path("slow-catalog.json");
    fs::write(
        &slow_manifest,
        json!({
            "version": 1,
            "servers": {
                "slow": {
                    "server_name": "slow-counter",
                    "command": exe,
                    "args": ["--slow-counter"],
                    "timeout_ms": 500,
                    "idle_ms": 5000,
                    "allow": ["slow_op"]
                }
            }
        })
        .to_string(),
    )
    .unwrap();
    let idx = sandbox.run(
        &[
            "index",
            slow_manifest.to_str().unwrap(),
            slow_catalog.to_str().unwrap(),
        ],
        "",
    );
    assert!(idx.status.success(), "{idx:?}");

    let timed_out = sandbox.run(
        &[
            "--catalog",
            slow_catalog.to_str().unwrap(),
            "--json",
            "slow__slow_op",
            "{}",
        ],
        "",
    );
    assert!(!timed_out.status.success());
    let body: Value = serde_json::from_slice(&timed_out.stdout).unwrap();
    assert_eq!(body["error"]["code"], "timeout", "{body}");
    // Give any hypothetical retry a moment; counter file MUST contain exactly 1 call!
    std::thread::sleep(std::time::Duration::from_millis(300));
    let calls = fs::read_to_string(sandbox.path("work/timeout_calls")).unwrap();
    assert_eq!(
        calls.lines().count(),
        1,
        "Timed-out call must NEVER be sent twice; saw: {calls:?}"
    );
}
