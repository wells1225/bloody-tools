#[path = "support/peer.rs"]
mod fixture;

use serde_json::{Value, json};
use std::{
    env, fs,
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
};

struct Sandbox(tempfile::TempDir);

impl Sandbox {
    fn new() -> Self {
        let temp = env::temp_dir();
        // macOS reaches its temporary folder through a link.
        #[cfg(unix)]
        let temp = temp.canonicalize().unwrap();
        let sandbox = Self(tempfile::tempdir_in(temp).unwrap());
        for dir in ["work", "claude", "codex"] {
            fs::create_dir(sandbox.path(dir)).unwrap();
        }
        sandbox
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.path().join(name)
    }

    fn command(&self) -> Command {
        let bin =
            env::var_os("BRISK_TEST_BIN").unwrap_or_else(|| env!("CARGO_BIN_EXE_brisk").into());
        let mut command = Command::new(bin);
        command
            .current_dir(self.0.path())
            .env("HOME", self.0.path())
            .env("USERPROFILE", self.0.path())
            .env("LOCALAPPDATA", self.0.path())
            .env("XDG_CONFIG_HOME", self.0.path())
            .env("CLAUDE_CONFIG_DIR", self.path("claude"))
            .env("CODEX_HOME", self.path("codex"))
            .env("PATH", self.path("bin"))
            .env("DEMO_API_KEY", "SENTINEL-other")
            .env_remove("BRISK_MISSING_TEST")
            .args(["--root", "work"]);
        command
    }

    fn run(&self, args: &[&str], input: &str) -> Output {
        let mut child = self
            .command()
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

    fn setup(&self, args: &[&str]) -> Value {
        let output = self.run(&[&["setup", "--json"][..], args].concat(), "");
        let result: Value =
            serde_json::from_slice(&output.stdout).unwrap_or_else(|_| panic!("{output:?}"));
        assert_eq!(output.status.success(), result["ok"], "{result}");
        result
    }
}

fn check_safe(bytes: &[u8]) {
    let text = String::from_utf8_lossy(bytes);
    assert!(!text.contains("SENTINEL"));
    assert!(!text.contains("private-launch-argument"));
}

fn row<'a>(report: &'a Value, alias: &str) -> &'a Value {
    report["servers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["alias"] == alias)
        .unwrap_or_else(|| panic!("missing {alias} in {report}"))
}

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
    let (listing, error) = output.split_once("brisk: denied:").unwrap();
    assert!(listing.contains("demo"));
    assert!(error.contains("--root PROJECT"));
}

fn noninteractive_choices() {
    let sandbox = Sandbox::new();
    let exe = env::current_exe().unwrap();
    fs::write(
        sandbox.path("claude/.claude.json"),
        json!({"mcpServers":{
            "away":{"url":"https://example.invalid"},
            "brisk":{"command":"brisk","args":["mcp"]},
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
            "recursive":{"command":env!("CARGO_BIN_EXE_brisk")},
            "bad":{"command":exe,"args":["--bad"],"env":{"BRISK_MISSING_TEST":"SENTINEL-missing"}},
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
        json!(project)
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
    let events = sandbox.path("work/events");
    assert!(!events.exists());
    let inspected = sandbox.setup(&["--inspect", "bad", "--inspect", "extra"]);
    assert_eq!(inspected["ok"], false);
    assert!(
        row(&inspected, "bad")["reason"]
            .as_str()
            .unwrap()
            .contains("BRISK_MISSING_TEST")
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
    let env = &written["claude"]["mcpServers"]["brisk"]["env"];
    assert_eq!(env.as_object().unwrap().len(), 3);
    for name in ["A", "B", "DEMO_NAME"] {
        assert_eq!(env[name], "<copy from the original entry>");
    }
    let advice = written["codex"].as_str().unwrap();
    assert!(advice.contains("where Codex runs") && advice.contains("[mcp_servers.brisk.env]"));
    assert!(
        written["steps"][2]
            .as_str()
            .unwrap()
            .contains("private copy")
    );
    let snippet: toml::Table = toml::from_str(written["codex"].as_str().unwrap()).unwrap();
    assert_eq!(
        snippet["mcp_servers"]["brisk"]["args"][0].as_str(),
        Some("--root")
    );
    let catalog = written["catalog"].as_str().unwrap();
    assert!(Path::new(catalog).is_absolute());
    assert_eq!(written["claude"]["mcpServers"]["brisk"]["args"][3], catalog);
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
    assert!(!output.contains("\"mcpServers\"") && !output.contains("[mcp_servers.brisk]"));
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
                "env":{"DEMO_API_KEY":"SENTINEL-original","HOME":null,"BRISK_MISSING_TEST":null}});
            servers["brisk"] = json!({"env":{"OLD_CLAUDE":"SENTINEL-old"}});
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
env_vars = ["HOME", "BRISK_MISSING_TEST"]
env = {{ DEMO_API_KEY = "SENTINEL-original" }}
[mcp_servers.brisk.env]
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
                    "brisk {flag} 'BRISK_MISSING_TEST=REPLACE_ME' {flag} 'DEMO_API_KEY=REPLACE_ME'"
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
            current["mcpServers"]["brisk"] = standalone["claude"]["mcpServers"]["brisk"].clone();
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
                "claude mcp remove --scope user brisk\nclaude mcp add --scope user brisk"
            ),
            has_claude
        );
        assert_eq!(
            again.contains("codex mcp remove brisk\ncodex mcp add brisk"),
            has_codex
        );
        assert_eq!(fs::read_to_string(&claude).unwrap(), current.to_string());
        assert_eq!(fs::read_to_string(&codex).unwrap(), toml);
    }
    let mut local = config.clone();
    local["projects"][project.to_str().unwrap()]["mcpServers"]["brisk"] =
        standalone["claude"]["mcpServers"]["brisk"].clone();
    fs::write(&claude, local.to_string()).unwrap();
    let again = human(&pick);
    assert!(
        again.contains("claude mcp remove --scope local brisk\nclaude mcp add --scope local brisk")
    );
    assert!(!again.contains("--scope user brisk"));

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
{"jsonrpc":"2.0","method":"tools/call","id":4,"params":{"name":"brisk_run","arguments":{"tool":"setup"}}}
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
        result["written"]["claude"]["mcpServers"]["brisk"]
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
        entries["claude"]["mcpServers"]["brisk"]["args"],
        json!(["--root", report["root"], "mcp"])
    );
    assert!(
        entries["claude_command"]
            .as_str()
            .unwrap()
            .starts_with("claude mcp add --scope user brisk -- ")
    );
    assert!(
        entries["codex_command"]
            .as_str()
            .unwrap()
            .starts_with("codex mcp add brisk -- ")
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
        entries["claude"]["mcpServers"]["brisk"]["args"],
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

fn main() {
    match env::args().nth(1).as_deref() {
        Some("--peer") => return fixture::peer(),
        Some(path) if path.ends_with("npx-cli.js") => return fixture::peer(),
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
        _ => {}
    }
    noninteractive_choices();
    standalone_connection();
    argument_screening();
    codex_entries();
    workspace_and_errors();
    text_descriptions();
    setup_and_use();
    keyed_servers();
    migration_commands();
    setup_live_limit();
    launchers();
    println!("ok: list, inspect, select, index, rerun, call and protect client data");
    no_partial_files();
    println!("ok: identity drift, rollback and bounded sources");
    cli_only();
    println!("ok: no setup via call, rpc or mcp");
}
