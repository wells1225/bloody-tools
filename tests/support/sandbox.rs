//! A throwaway home folder, so no test reads or writes real client settings.
use serde_json::Value;
use std::{
    env, fs,
    io::Write,
    path::PathBuf,
    process::{Command, Output, Stdio},
};

pub struct Sandbox(pub tempfile::TempDir);

impl Sandbox {
    pub fn new() -> Self {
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

    pub fn path(&self, name: &str) -> PathBuf {
        self.0.path().join(name)
    }

    /// Bloody Tools' output folder when no `--out` is given.
    pub fn out(&self) -> PathBuf {
        self.path(if cfg!(windows) {
            "Bloody Tools"
        } else {
            "bloody-tools"
        })
    }

    pub fn command(&self) -> Command {
        let bin = env::var_os("BLOODY_TOOLS_TEST_BIN")
            .unwrap_or_else(|| env!("CARGO_BIN_EXE_bloody-tools").into());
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
            .env_remove("BLOODY_TOOLS_MISSING_TEST")
            .args(["--root", "work"]);
        command
    }

    pub fn run(&self, args: &[&str], input: &str) -> Output {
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

    pub fn setup(&self, args: &[&str]) -> Value {
        let output = self.run(&[&["setup", "--json"][..], args].concat(), "");
        let result: Value =
            serde_json::from_slice(&output.stdout).unwrap_or_else(|_| panic!("{output:?}"));
        assert_eq!(output.status.success(), result["ok"], "{result}");
        result
    }
}

pub fn check_safe(bytes: &[u8]) {
    let text = String::from_utf8_lossy(bytes);
    assert!(!text.contains("SENTINEL"));
    assert!(!text.contains("private-launch-argument"));
}

pub fn row<'a>(report: &'a Value, alias: &str) -> &'a Value {
    report["servers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["alias"] == alias)
        .unwrap_or_else(|| panic!("missing {alias} in {report}"))
}
