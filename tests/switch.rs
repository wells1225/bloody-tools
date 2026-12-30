#[path = "switch/apply.rs"]
mod apply;
#[path = "switch/build.rs"]
mod build;
#[path = "switch/guard.rs"]
mod guard;
#[path = "switch/list.rs"]
mod list;
#[path = "switch/peer.rs"]
mod peer;
#[allow(dead_code)]
#[path = "support/sandbox.rs"]
mod sandbox;

fn managed_claude_settings() -> bool {
    let folders: Vec<&std::path::Path> = if cfg!(windows) {
        vec![std::path::Path::new(r"C:\Program Files\ClaudeCode")]
    } else if cfg!(target_os = "macos") {
        vec![
            std::path::Path::new("/Library/Application Support/ClaudeCode"),
            std::path::Path::new("/etc/claude-code"),
        ]
    } else {
        vec![std::path::Path::new("/etc/claude-code")]
    };
    for folder in folders {
        for name in [
            "managed-settings.json",
            "managed-settings.d",
            "managed-mcp.json",
        ] {
            if folder.join(name).exists() {
                return true;
            }
        }
    }
    if cfg!(windows) {
        for key in [
            r"HKLM\SOFTWARE\Policies\ClaudeCode",
            r"HKCU\SOFTWARE\Policies\ClaudeCode",
        ] {
            if std::process::Command::new("reg")
                .args(["query", key])
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status()
                .is_ok_and(|status| status.success())
            {
                return true;
            }
        }
    }
    cfg!(target_os = "macos")
        && std::path::Path::new("/Library/Managed Preferences/com.anthropic.claudecode.plist")
            .exists()
}

fn main() {
    if std::env::args().nth(1).as_deref() == Some("--peer") {
        return peer::run();
    }
    if managed_claude_settings() {
        println!("skip: company-managed Claude Code settings are present on this computer");
        return;
    }
    list::run();
    println!("ok: the list and every reason to stay");
    guard::run();
    println!("ok: rules, hooks and managed settings");
    build::run();
    println!("ok: keys, catalog and the test of the new entry");
    apply::run();
    println!("ok: apply, conflicts and undo");
}
