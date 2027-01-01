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
        let h = Self::fresh();
        fs::create_dir_all(&h.old).unwrap();
        h
    }

    fn fresh() -> Self {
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
        for folder in [dir.path().join("project"), dir.path().join("codex")] {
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

    fn expect_no_upgrade(&self) {
        let result = self.run("--upgrade");
        assert!(
            result.status.success() && result.stdout.is_empty() && result.stderr.is_empty(),
            "{result:?}"
        );
        assert!(!self.new.exists());
    }

    fn conflict(&self, file: &str) -> String {
        let result = self.run("--upgrade");
        assert_eq!(result.status.code(), Some(3), "{result:?}");
        let error = String::from_utf8(result.stderr).unwrap();
        assert!(error.contains(file), "{error}");
        assert!(!error.contains("private-example"));
        assert!(result.stdout.is_empty());
        assert!(!self.new.join(".upgrade-0.7.0").exists());
        error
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
    let h = Home::fresh();
    h.expect_no_upgrade();
    let codex = h.path("codex/config.toml");
    let before = "[mcp_servers.brisk]\ncommand='brisk'\nargs=['mcp']\n[mcp_servers.bloody-tools]\ncommand='custom'\n";
    fs::write(&codex, before).unwrap();
    assert!(!h.run("--upgrade").status.success());
    assert_eq!(fs::read_to_string(&codex).unwrap(), before);
    fs::create_dir_all(&h.new).unwrap();
    fs::create_dir_all(&h.old).unwrap();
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
fn unreadable_clients_are_quiet_only_when_there_is_nothing_to_migrate() {
    for (client, utf16) in [
        ("codex/config.toml", &[0xff, 0xfe, b'#', 0][..]),
        (".claude.json", &[b'{', 0, b'}', 0]),
    ] {
        let h = Home::fresh();
        let path = h.path(client);
        fs::write(&path, utf16).unwrap();
        h.expect_no_upgrade();
        assert_eq!(fs::read(&path).unwrap(), utf16);
        fs::create_dir_all(&h.old).unwrap();
        fs::write(h.old.join("settings.json"), "private-example").unwrap();
        h.conflict(path.file_name().unwrap().to_str().unwrap());
        assert!(!h.new.exists());
        assert_eq!(fs::read(&path).unwrap(), utf16);
    }
}

#[test]
fn an_oversized_client_blocks_even_a_client_only_upgrade() {
    let h = Home::fresh();
    let path = h.path(".claude.json");
    fs::File::create(&path)
        .unwrap()
        .set_len(8 * 1024 * 1024 + 1)
        .unwrap();
    h.expect_no_upgrade();
    let other = h.path("codex/config.toml");
    let before = "[mcp_servers.brisk]\ncommand='brisk'\nargs=['mcp', '--full']\n";
    fs::write(&other, before).unwrap();
    h.conflict(".claude.json");
    assert!(!h.new.exists());
    assert_eq!(fs::read_to_string(&other).unwrap(), before);
    fs::write(&path, "{}").unwrap();
    let result = h.run("--upgrade");
    assert!(result.status.success(), "{result:?}");
    assert!(
        fs::read_to_string(other)
            .unwrap()
            .contains("mcp_servers.bloody-tools")
    );
}

#[test]
fn unreadable_codex_blocks_legacy_data_without_config() {
    let mut roots = vec!["brisk-memory"];
    if !cfg!(windows) {
        roots.extend(["brisk", ".local/share/brisk/0.7.0"]);
    }
    for root in roots {
        let h = Home::fresh();
        fs::write(h.path("codex/config.toml"), [0xff]).unwrap();
        fs::create_dir_all(h.path(root)).unwrap();
        fs::write(h.path(root).join("memory.jsonl"), "notes").unwrap();
        h.conflict("config.toml");
        assert!(!h.new.exists());
        assert!(!h.path("bloody-tools-memory").exists());
    }
}

#[cfg(unix)]
#[test]
fn linked_client_is_never_migrated_or_followed() {
    let h = Home::fresh();
    let original = "[mcp_servers.brisk]\ncommand='brisk'\nargs=['mcp']\n";
    fs::write(h.path("outside"), original).unwrap();
    std::os::unix::fs::symlink(h.path("outside"), h.path("codex/config.toml")).unwrap();
    h.expect_no_upgrade();
    fs::create_dir_all(&h.old).unwrap();
    h.conflict("config.toml");
    assert_eq!(fs::read_to_string(h.path("outside")).unwrap(), original);
}

#[test]
fn data_only_upgrade_prints_connection_commands_and_skips_programs_and_managed_files() {
    let h = Home::new();
    let skipped = ["0.7.0", "0.6.0-dev.1", "managed", "switch-1"];
    for folder in skipped {
        fs::create_dir(h.old.join(folder)).unwrap();
        fs::write(h.old.join(folder).join("keep"), b"original").unwrap();
    }
    fs::write(h.old.join("settings.json"), b"example").unwrap();
    fs::write(h.old.join("catalog-1.json"), b"{}").unwrap();
    let result = h.run("--upgrade");
    assert!(result.status.success(), "{result:?}");
    let message = String::from_utf8(result.stdout).unwrap();
    assert!(message.contains("Claude Code") && message.contains("Codex"));
    assert!(!message.to_ascii_lowercase().contains("brisk"));
    assert_eq!(fs::read(h.new.join("settings.json")).unwrap(), b"example");
    for folder in skipped {
        assert!(!h.new.join(folder).exists());
        assert_eq!(
            fs::read(h.old.join(folder).join("keep")).unwrap(),
            b"original"
        );
    }
    assert!(
        message.contains("--catalog") && message.contains("trust"),
        "{message}"
    );
}

#[test]
fn later_memory_conflict_does_not_publish_an_earlier_config_copy() {
    let h = Home::new();
    fs::write(h.old.join("settings.json"), "config").unwrap();
    for (dir, contents) in [("brisk-memory", "old"), ("bloody-tools-memory", "new")] {
        fs::create_dir(h.path(dir)).unwrap();
        fs::write(h.path(dir).join("memory.jsonl"), contents).unwrap();
    }
    h.conflict("memory.jsonl");
    assert!(!h.new.join("settings.json").exists());
    assert_eq!(
        fs::read(h.path("bloody-tools-memory/memory.jsonl")).unwrap(),
        b"new"
    );
}

#[test]
fn large_memory_copies_exactly_and_only_identical_destinations_are_accepted() {
    let line = format!("{{\"note\":\"{}\"}}\n", "a".repeat(18_589));
    let data = line.repeat(500);
    assert_eq!(data.len(), 9_300_500);
    let h = Home::fresh();
    let source = h.path("brisk-memory/memory.jsonl");
    let dest = h.path("bloody-tools-memory/memory.jsonl");
    fs::create_dir(source.parent().unwrap()).unwrap();
    fs::write(&source, &data).unwrap();
    let first = h.run("--upgrade");
    assert!(first.status.success(), "{first:?}");
    assert!(fs::read(&dest).unwrap() == data.as_bytes());
    fs::write(&dest, "edited").unwrap();
    assert!(h.run("--upgrade").status.success());
    assert_eq!(fs::read(&dest).unwrap(), b"edited");

    let h = Home::new();
    let source = h.path("brisk-memory/memory.jsonl");
    let dest = h.path("bloody-tools-memory/memory.jsonl");
    fs::create_dir(source.parent().unwrap()).unwrap();
    fs::create_dir(dest.parent().unwrap()).unwrap();
    fs::write(h.old.join("settings.json"), "config").unwrap();
    fs::write(&source, &data).unwrap();
    let mut different = data.clone().into_bytes();
    *different.last_mut().unwrap() = b' ';
    fs::write(&dest, &different).unwrap();
    h.conflict("memory.jsonl");
    assert!(fs::read(&dest).unwrap() == different);
    assert!(!h.new.join("settings.json").exists());
    fs::write(&dest, &data).unwrap();
    let result = h.run("--upgrade");
    assert!(result.status.success(), "{result:?}");
    assert!(fs::read(&dest).unwrap() == data.as_bytes());
    assert_eq!(fs::read(h.new.join("settings.json")).unwrap(), b"config");
}

#[test]
fn an_already_identical_copy_can_be_edited_after_upgrade() {
    let h = Home::fresh();
    for dir in ["brisk-memory", "bloody-tools-memory"] {
        fs::create_dir(h.path(dir)).unwrap();
        fs::write(h.path(dir).join("memory.jsonl"), "same").unwrap();
    }
    assert!(h.run("--upgrade").status.success());
    let dest = h.path("bloody-tools-memory/memory.jsonl");
    fs::write(&dest, "edited").unwrap();
    let result = h.run("--upgrade");
    assert!(
        result.status.success() && result.stdout.is_empty(),
        "{result:?}"
    );
    assert_eq!(fs::read(dest).unwrap(), b"edited");
}

#[test]
fn parsed_catalogs_and_manifests_still_have_a_size_limit() {
    for file in ["catalog-1.json", "manifest-1.json"] {
        let h = Home::new();
        fs::write(
            h.old.join(file),
            format!("{{}}{}", " ".repeat(8 * 1024 * 1024)),
        )
        .unwrap();
        assert!(!h.run("--upgrade").status.success());
        assert!(!h.new.join(file).exists());
        assert!(!h.new.join(".upgrade-0.7.0").exists());
    }
}

#[test]
fn both_clients_keep_options_around_mcp_and_remap_only_local_paths() {
    let h = Home::new();
    let old = h.old.join("catalog-1.json");
    let new = h.new.join("catalog-1.json");
    fs::write(&old, "{}").unwrap();
    let blood = if cfg!(windows) {
        h.old.clone()
    } else {
        h.path(".local/share/brisk")
    }
    .join("0.7.0/blood");
    let bundle = Path::new(env!("CARGO_BIN_EXE_bloody-tools")).with_file_name("blood");
    let claude = h.path(".claude.json");
    let codex = h.path("codex/config.toml");
    let args = |file: &Path, bin: &Path| {
        json!([
            "--full",
            "mcp",
            "--allow-git",
            "--catalog",
            file,
            format!("--blood={}", bin.display())
        ])
    };
    let inline = |file: &Path, bin: &Path| {
        json!([
            "mcp",
            "--allow-browser",
            format!("--catalog={}", file.display()),
            "--blood",
            bin
        ])
    };
    let original =
        json!({"mcpServers":{"brisk":{"command":"brisk","args":args(&old, &blood)}}}).to_string();
    let toml = format!(
        "[mcp_servers.brisk]\ncommand='brisk'\nargs={}\n[mcp_servers.other]\ncommand='brisk'\nargs=['--root','mcp']\ndisabled_tools=['brisk_scrape']\n",
        inline(&old, &blood)
    );
    fs::write(&claude, &original).unwrap();
    fs::write(&codex, &toml).unwrap();
    let result = h.run("--upgrade");
    assert!(result.status.success(), "{result:?}");
    let changed: Value = serde_json::from_slice(&fs::read(&claude).unwrap()).unwrap();
    assert_eq!(
        changed["mcpServers"]["bloody-tools"]["args"],
        args(&new, &bundle)
    );
    let table: toml::Table = toml::from_str(&fs::read_to_string(&codex).unwrap()).unwrap();
    assert_eq!(
        json!(table["mcp_servers"]["bloody-tools"]["args"]),
        inline(&new, &bundle)
    );
    assert_eq!(
        table["mcp_servers"]["other"]["disabled_tools"][0].as_str(),
        Some("brisk_scrape")
    );
    assert!(h.run("--undo").status.success());
    assert_eq!(fs::read_to_string(claude).unwrap(), original);
    assert_eq!(fs::read_to_string(codex).unwrap(), toml);
}

#[test]
fn client_only_migration_preserves_custom_options_and_unrelated_tool_restrictions() {
    let h = Home::fresh();
    let path = h.path("codex/config.toml");
    let args = json!([
        "--root",
        "mcp",
        "mcp",
        "--catalog=custom.json",
        "--blood",
        "custom"
    ]);
    let before = format!(
        "[mcp_servers.brisk]\ncommand='brisk'\nargs={args}\ndisabled_tools=['custom_tool']\n"
    );
    fs::write(&path, before).unwrap();
    let result = h.run("--upgrade");
    assert!(result.status.success(), "{result:?}");
    let table: toml::Table = toml::from_str(&fs::read_to_string(path).unwrap()).unwrap();
    let server = &table["mcp_servers"]["bloody-tools"];
    assert_eq!(json!(server["args"]), args);
    assert_eq!(server["disabled_tools"][0].as_str(), Some("custom_tool"));
}

#[test]
fn a_path_named_mcp_is_not_a_session_and_ambiguous_options_block_migration() {
    let h = Home::fresh();
    let path = h.path("codex/config.toml");
    let before = "[mcp_servers.other]\ncommand='brisk'\nargs=['--root','mcp']\n";
    fs::write(&path, before).unwrap();
    h.expect_no_upgrade();
    assert_eq!(fs::read_to_string(&path).unwrap(), before);
    for args in [
        "'mcp', '--catalog'",
        "'--unknown', 'mcp'",
        "'mcp', '--full', 1",
    ] {
        let before = format!("[mcp_servers.brisk]\ncommand='brisk'\nargs=[{args}]\n");
        fs::write(&path, &before).unwrap();
        h.conflict("config.toml");
        assert_eq!(fs::read_to_string(&path).unwrap(), before);
    }
}

#[test]
fn codex_tool_rules_block_renaming_before_any_files_change() {
    for (key, rule) in [
        ("disabled_tools", "disabled_tools=['brisk_scrape']"),
        ("enabled_tools", "enabled_tools=['brisk_run']"),
        (
            "tools",
            "[mcp_servers.brisk.tools.brisk_run]\napproval_mode='prompt'",
        ),
    ] {
        let h = Home::new();
        fs::write(h.old.join("settings.json"), "config").unwrap();
        let codex = h.path("codex/config.toml");
        let before = format!("[mcp_servers.brisk]\ncommand='brisk'\nargs=['mcp']\n{rule}\n");
        fs::write(&codex, &before).unwrap();
        let error = h.conflict("config.toml");
        assert!(error.contains(key), "{error}");
        assert_eq!(fs::read_to_string(codex).unwrap(), before);
        assert!(!h.new.exists());
    }
}

#[test]
fn claude_deny_rule_names_the_blocking_file_without_printing_the_rule() {
    let h = Home::fresh();
    let path = h.path(".claude.json");
    let before = json!({"mcpServers":{"brisk":{"command":"brisk","args":["mcp"]}}}).to_string();
    fs::write(&path, &before).unwrap();
    fs::write(
        h.path("settings.json"),
        r#"{"permissions":{"deny":["mcp__brisk__private-example"]}}"#,
    )
    .unwrap();
    let error = h.conflict("settings.json");
    assert!(error.contains("deny"), "{error}");
    assert_eq!(fs::read_to_string(path).unwrap(), before);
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
    assert!(after["servers"]["memory"].get("args").is_none());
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
