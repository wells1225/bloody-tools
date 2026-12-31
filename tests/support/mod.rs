use serde_json::Value;
use std::{
    env, fs,
    io::Write,
    path::PathBuf,
    process::{Command, Output, Stdio},
};

pub fn bin() -> PathBuf {
    env::var_os("BLOODY_TOOLS_TEST_BIN").map_or_else(
        || PathBuf::from(env!("CARGO_BIN_EXE_bloody-tools")),
        PathBuf::from,
    )
}

pub struct Fixture(pub tempfile::TempDir);
impl Fixture {
    pub fn new() -> Self {
        Self(tempfile::tempdir().unwrap())
    }
    pub fn file(&self, path: &str, contents: impl AsRef<[u8]>) {
        let p = self.0.path().join(path);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, contents).unwrap();
    }
    pub fn run(&self, args: &[&str], input: &[u8]) -> Output {
        Self::run_command(
            Command::new(bin()).current_dir(self.0.path()).args(args),
            input,
        )
    }
    pub fn run_command(command: &mut Command, input: &[u8]) -> Output {
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut stdin = child.stdin.take().unwrap();
        std::thread::scope(|s| {
            let writer = s.spawn(move || {
                stdin.write_all(input).unwrap();
                drop(stdin);
            });
            let output = child.wait_with_output().unwrap();
            writer.join().unwrap();
            output
        })
    }
    pub fn value(&self, args: &[&str]) -> Value {
        let mut cmd = vec!["--json"];
        cmd.extend_from_slice(args);
        let output = self.run(&cmd, &[]);
        let value: Value = serde_json::from_slice(&output.stdout)
            .unwrap_or_else(|_| panic!("{args:?}: {output:?}"));
        assert_eq!(value["ok"], output.status.success(), "{value}");
        value
    }
}
