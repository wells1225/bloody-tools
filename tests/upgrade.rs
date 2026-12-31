use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};

use serde_json::{Value, json};

struct Home {
    dir: tempfile::TempDir,
    old: PathBuf,
    new: PathBuf,
}

impl Home {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let old = dir.path().join(if cfg!(windows) {
            "Brisk"
        } else {
            "config/brisk"
        });
        let new = dir.path().join(if cfg!(windows) {
            "Bloody Tools"
        } else {
            "config/bloody-tools"
        });
        for folder in [&old, &dir.path().join("project"), &dir.path().join("codex")] {
            fs::create_dir_all(folder).unwrap();
        }
        Self { dir, old, new }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    fn run(&self, option: &str) -> Output {
        self.run_with(Path::new(env!("CARGO_BIN_EXE_bloody-tools")), option)
    }

    fn run_with(&self, exe: &Path, option: &str) -> Output {
        let home = self.dir.path();
        Command::new(exe)
            .current_dir(self.path("project"))
            .env("HOME", home)
            .env("USERPROFILE", home)
            .env("LOCALAPPDATA", home)
            .env("XDG_CONFIG_HOME", self.path("config"))
            .env("XDG_DATA_HOME", home)
            .env("CLAUDE_CONFIG_DIR", home)
            .env("CODEX_HOME", self.path("codex"))
            .args(["switch", option])
            .output()
            .unwrap()
    }
}

#[test]
fn upgrade_copies_data_repoints_both_clients_and_undo_restores_exact_settings() {
    let h = Home::new();
    let config = h.old.join("catalog-1.json");
    let memory = h.path("brisk-memory/memory.jsonl");
    fs::create_dir(memory.parent().unwrap()).unwrap();
    fs::write(&memory, "notes\n").unwrap();
    fs::write(&config, r#"{"servers":{}}"#).unwrap();
    let claude = h.path(".claude.json");
    let codex = h.path("codex/config.toml");
    let bin = if cfg!(windows) { "brisk.exe" } else { "brisk" };
    let old = h.old.join("0.7.0").join(bin);
    let original=json!({"mcpServers":{
        "brisk":{"command":old,"args":["--catalog",config,"mcp"],"env":{"NOTE":"private-example"}},
        "unrelated":{"command":"brisket","args":["mcp"]}},
        "projects":{(h.path("project").to_str().unwrap()):{"mcpServers":{"brisk-project":{"command":"brisk","args":["mcp"]}}}}
    }).to_string();
    let toml =
        "# preserve me\n[mcp_servers.brisk]\ncommand='brisk'\nargs=['mcp']\nenv_vars=['EXAMPLE']\n";
    fs::write(&claude, &original).unwrap();
    fs::write(&codex, toml).unwrap();
    let result = h.run("--upgrade");
    assert!(result.status.success(), "{result:?}");
    let message = String::from_utf8(result.stdout).unwrap();
    assert!(
        message.contains("switch --undo") && !message.contains("private-example"),
        "{message}"
    );
    let changed = fs::read_to_string(&claude).unwrap();
    let parsed: Value = serde_json::from_str(&changed).unwrap();
    let entries = &parsed["mcpServers"];
    assert!(entries.get("brisk").is_none());
    assert_eq!(entries["unrelated"]["command"], "brisket");
    let new = &entries["bloody-tools"];
    assert_eq!(
        Path::new(new["command"].as_str().unwrap()),
        Path::new(env!("CARGO_BIN_EXE_bloody-tools"))
    );
    assert_eq!(new["env"]["NOTE"], "private-example");
    assert_eq!(
        new["args"],
        json!(["--catalog", h.new.join("catalog-1.json"), "mcp"])
    );
    assert_eq!(
        parsed["projects"][h.path("project").to_str().unwrap()]["mcpServers"]["bloody-tools-project"]
            ["command"],
        new["command"]
    );
    assert_eq!(
        fs::read(h.path("bloody-tools-memory/memory.jsonl")).unwrap(),
        b"notes\n"
    );
    assert_eq!(
        fs::read(h.new.join("catalog-1.json")).unwrap(),
        fs::read(config).unwrap()
    );
    let updated = fs::read_to_string(&codex).unwrap();
    assert!(updated.contains("# preserve me"));
    let table = updated.parse::<toml::Table>().unwrap();
    let server = &table["mcp_servers"]["bloody-tools"];
    assert_eq!(server["command"].as_str(), new["command"].as_str());
    assert_eq!(server["env_vars"][0].as_str(), Some("EXAMPLE"));
    assert!(!h.new.join("switch-2").exists());
    fs::write(h.path("bloody-tools-memory/memory.jsonl"), "new notes").unwrap();
    assert!(h.run("--upgrade").status.success());
    assert_eq!(
        fs::read(h.path("bloody-tools-memory/memory.jsonl")).unwrap(),
        b"new notes"
    );
    assert!(!h.new.join("switch-2").exists());
    assert_eq!(fs::read_to_string(&claude).unwrap(), changed);
    let undo = h.run("--undo");
    assert!(undo.status.success(), "{undo:?}");
    assert_eq!(fs::read_to_string(claude).unwrap(), original);
    assert_eq!(fs::read_to_string(codex).unwrap(), toml);
}

#[test]
fn fresh_install_is_quiet_and_conflicts_keep_both_copies() {
    let h = Home::new();
    let first = h.run("--upgrade");
    assert!(
        first.status.success() && first.stdout.is_empty() && first.stderr.is_empty(),
        "{first:?}"
    );
    assert!(!h.new.exists());
    let codex = h.path("codex/config.toml");
    let before = "[mcp_servers.brisk]\ncommand='brisk'\nargs=['mcp']\n[mcp_servers.bloody-tools]\ncommand='custom'\n";
    fs::write(&codex, before).unwrap();
    assert!(!h.run("--upgrade").status.success());
    assert_eq!(fs::read_to_string(&codex).unwrap(), before);
    fs::create_dir_all(&h.new).unwrap();
    fs::write(h.old.join("settings.json"), "old").unwrap();
    fs::write(h.new.join("settings.json"), "new").unwrap();
    let legacy = "[mcp_servers.brisk]\ncommand='brisk'\nargs=['mcp']\n";
    fs::write(&codex, legacy).unwrap();
    assert!(!h.run("--upgrade").status.success());
    assert_eq!(
        fs::read_to_string(h.new.join("settings.json")).unwrap(),
        "new"
    );
    assert_eq!(fs::read_to_string(codex).unwrap(), legacy);
}

#[test]
fn data_only_upgrade_prints_connection_commands_and_skips_programs_and_managed_files() {
    let h = Home::new();
    for folder in ["0.7.0", "managed", "switch-1"] {
        fs::create_dir(h.old.join(folder)).unwrap();
        fs::write(h.old.join(folder).join("keep"), b"original").unwrap();
    }
    fs::write(h.old.join("settings.json"), b"example").unwrap();
    let result = h.run("--upgrade");
    assert!(result.status.success(), "{result:?}");
    let message = String::from_utf8(result.stdout).unwrap();
    assert!(message.contains("Claude Code") && message.contains("Codex"));
    assert!(!message.to_ascii_lowercase().contains("brisk"));
    assert_eq!(fs::read(h.new.join("settings.json")).unwrap(), b"example");
    for folder in ["0.7.0", "managed", "switch-1"] {
        assert!(!h.new.join(folder).exists());
        assert_eq!(
            fs::read(h.old.join(folder).join("keep")).unwrap(),
            b"original"
        );
    }
}

#[test]
fn later_memory_conflict_does_not_publish_an_earlier_config_copy() {
    let h = Home::new();
    fs::write(h.old.join("settings.json"), "config").unwrap();
    for (dir, contents) in [("brisk-memory", "old"), ("bloody-tools-memory", "new")] {
        fs::create_dir(h.path(dir)).unwrap();
        fs::write(h.path(dir).join("memory.jsonl"), contents).unwrap();
    }
    assert!(!h.run("--upgrade").status.success());
    assert!(!h.new.join("settings.json").exists());
    assert!(!h.new.join(".upgrade-0.7.0").exists());
    assert_eq!(
        fs::read(h.path("bloody-tools-memory/memory.jsonl")).unwrap(),
        b"new"
    );
}

#[test]
fn project_disabling_the_old_server_blocks_the_upgrade() {
    let h = Home::new();
    let path = h.path(".claude.json");
    let original = json!({"mcpServers":{"brisk":{"command":"brisk","args":["mcp"]}},
        "projects":{(h.path("project").to_str().unwrap()):{"disabledMcpServers":["brisk"]}}
    })
    .to_string();
    fs::write(&path, &original).unwrap();
    assert!(!h.run("--upgrade").status.success());
    assert_eq!(fs::read_to_string(path).unwrap(), original);
}

#[cfg(unix)]
#[test]
fn linked_data_is_not_copied() {
    let h = Home::new();
    fs::write(h.path("unrelated"), "external").unwrap();
    std::os::unix::fs::symlink(h.path("unrelated"), h.old.join("settings.json")).unwrap();
    assert!(!h.run("--upgrade").status.success());
    assert!(!h.new.join("settings.json").exists());
}

#[test]
fn upgrade_rewrites_only_the_installed_bundle_and_keeps_the_tool_selection() {
    let h = Home::new();
    let ext = std::env::consts::EXE_SUFFIX;
    let exe = h.new.join("0.8.0").join(format!("bloody-tools{ext}"));
    let bundle = exe.with_file_name("blood");
    fs::create_dir_all(&bundle).unwrap();
    fs::copy(env!("CARGO_BIN_EXE_bloody-tools"), &exe).unwrap();
    let mut old = if cfg!(windows) {
        h.old.clone()
    } else {
        h.path(".local/share/brisk")
    };
    if cfg!(windows) {
        old = PathBuf::from(
            old.to_str()
                .unwrap()
                .to_ascii_lowercase()
                .replace('\\', "/"),
        );
    }
    let old = old.join("0.7.0/blood");
    let mut servers = json!({});
    for name in ["memory", "thinking", "time"] {
        fs::write(
            bundle.join(format!("bloody-tools-{name}{ext}")),
            b"not executable",
        )
        .unwrap();
        servers[name] = json!({"server_name":format!("brisk-{name}"),"command":old.join(format!("brisk-{name}{ext}")),"allow":["one"]});
    }
    servers["custom"] =
        json!({"server_name":"brisk-time","command":h.path("custom/brisk-time"),"allow":["two"]});
    let catalog = h.old.join("catalog-2.json");
    let before = json!({"version":1,"servers":servers}).to_string();
    fs::write(&catalog, &before).unwrap();
    let result = h.run_with(&exe, "--upgrade");
    assert!(result.status.success(), "{result:?}");
    let after: Value =
        serde_json::from_slice(&fs::read(h.new.join("catalog-2.json")).unwrap()).unwrap();
    for name in ["memory", "thinking", "time"] {
        let s = &after["servers"][name];
        assert_eq!(s["server_name"], format!("bloody-tools-{name}"));
        assert_eq!(
            s["command"],
            json!(bundle.join(format!("bloody-tools-{name}{ext}")))
        );
        assert_eq!(s["allow"], json!(["one"]));
    }
    assert_eq!(after["servers"]["custom"], servers["custom"]);
    assert_eq!(fs::read_to_string(catalog).unwrap(), before);
}

#[test]
fn unfinished_switch_prevents_copying_or_changing_connections() {
    let h = Home::new();
    let folder = h.new.join("switch-1");
    fs::create_dir_all(&folder).unwrap();
    fs::write(
        folder.join("journal.json"),
        r#"{"version":1,"state":"prepared","files":[]}"#,
    )
    .unwrap();
    let codex = h.path("codex/config.toml");
    let before = "[mcp_servers.brisk]\ncommand='brisk'\nargs=['mcp']\n";
    fs::write(&codex, before).unwrap();
    fs::write(h.old.join("settings.json"), "config").unwrap();
    let result = h.run("--upgrade");
    assert!(!result.status.success());
    assert!(String::from_utf8_lossy(&result.stderr).contains("switch --undo"));
    assert!(!h.new.join("settings.json").exists());
    assert_eq!(fs::read_to_string(codex).unwrap(), before);
}
