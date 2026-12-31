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
        let home = self.dir.path();
        Command::new(env!("CARGO_BIN_EXE_bloody-tools"))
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
