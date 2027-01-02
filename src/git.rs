use crate::child::{Captured, Managed};
use crate::{Args, Error, Reply, Result, Workspace};
use serde_json::json;
use std::env;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

fn executable() -> Result<PathBuf> {
    let path = env::var_os("PATH").unwrap_or_default();
    env::split_paths(&path)
        .filter(|p| p.is_absolute())
        .map(|d| d.join(if cfg!(windows) { "git.exe" } else { "git" }))
        .find(|p| p.is_file())
        .ok_or_else(|| Error::new("missing_dependency", "Git was not found on PATH"))
}

fn command(program: &Path, root: &Path) -> Command {
    let mut cmd = Command::new(program);
    cmd.current_dir(root).env_clear();
    for k in ["PATH", "SystemRoot", "WINDIR", "TEMP", "TMP"] {
        if let Some(v) = env::var_os(k) {
            cmd.env(k, v);
        }
    }
    cmd.env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("LC_ALL", "C")
        .args(["--no-pager", "--no-optional-locks"]);
    cmd
}

enum Output {
    LineEndings,
    Text(usize),
}

fn capture(cmd: Command, output: Output, deadline: Instant) -> Result<(String, bool)> {
    let bytes = match output {
        Output::LineEndings => 8192,
        Output::Text(bytes) => bytes,
    };
    let (buf, truncated) = match Managed::capture(cmd, None, bytes, deadline, || {
        Error::new("timeout", "Git exceeded 10 seconds")
    })? {
        Captured::Truncated(mut buf) => {
            if matches!(output, Output::LineEndings) {
                return Err(Error::limit("Git line-ending settings exceed 8 KiB"));
            }
            if let Err(e) = std::str::from_utf8(&buf)
                && e.error_len().is_none()
            {
                buf.truncate(e.valid_up_to());
            }
            (buf, true)
        }
        Captured::Complete(status, buf) => {
            // git config --get-regexp exits 1 when no matching key exists.
            let absent =
                matches!(output, Output::LineEndings) && status.code() == Some(1) && buf.is_empty();
            if !status.success() && !absent {
                return Err(Error::new(
                    "git",
                    format!(
                        "Git failed ({status}). Check the checkout, ownership and Git configuration."
                    ),
                ));
            }
            (buf, false)
        }
    };
    Ok((String::from_utf8_lossy(&buf).into_owned(), truncated))
}

fn line_endings(mut query: Command, cmd: &mut Command, deadline: Instant) -> Result<()> {
    for key in [
        "HOME",
        "USERPROFILE",
        "HOMEDRIVE",
        "HOMEPATH",
        "XDG_CONFIG_HOME",
        "GIT_CONFIG_SYSTEM",
        "GIT_CONFIG_NOSYSTEM",
        "GIT_CONFIG_GLOBAL",
    ] {
        if let Some(value) = env::var_os(key) {
            query.env(key, value);
        }
    }
    query.args([
        "config",
        "--null",
        "--get-regexp",
        r"^core\.(autocrlf|eol)$",
    ]);
    let (settings, _) = capture(query, Output::LineEndings, deadline)?;
    for entry in settings.split_terminator('\0') {
        let (name, value) = entry.split_once('\n').unwrap_or((entry, "true"));
        let normalized = value.to_ascii_lowercase();
        match (name, normalized.as_str()) {
            (
                "core.autocrlf",
                "true" | "false" | "input" | "yes" | "no" | "on" | "off" | "1" | "0" | "",
            )
            | ("core.eol", "lf" | "crlf" | "native") => {
                cmd.arg("-c").arg(format!("{name}={normalized}"));
            }
            _ => return Err(Error::new("git", "Unsupported Git line-ending setting")),
        }
    }
    Ok(())
}

pub(crate) fn run(ws: &Workspace, a: &Args) -> Result<Reply> {
    if !ws.root.join(".git").try_exists()? {
        return Err(Error::invalid(
            "Set root to the top of a trusted Git checkout",
        ));
    }
    let action = a.get("action").unwrap_or("status");
    if action != "diff" && (a.flag("stat") || a.flag("staged")) || action != "log" && a.has("limit")
    {
        return Err(Error::invalid(
            "Use staged and stat with diff, and limit with log",
        ));
    }
    let program = executable()?;
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut cmd = command(&program, &ws.root);
    if action == "status" || action == "diff" && !a.flag("staged") {
        line_endings(command(&program, &ws.root), &mut cmd, deadline)?;
    }
    let file_only = ws.permissions.file_only && a.has("path");
    if !file_only {
        cmd.arg("--literal-pathspecs");
    }
    cmd.env("GIT_CONFIG_NOSYSTEM", "1")
        .env(
            "GIT_CONFIG_GLOBAL",
            if cfg!(windows) { "NUL" } else { "/dev/null" },
        )
        .args([
            "--no-replace-objects",
            "-c",
            "core.fsmonitor=false",
            "-c",
            "color.ui=false",
            "-c",
            "maintenance.auto=false",
            "-c",
            "gc.auto=0",
            "-c",
            "core.quotePath=false",
            action,
        ]);
    match action {
        "status" => {
            cmd.args(["--short", "--branch", "--ignore-submodules=all"]);
        }
        "log" => {
            cmd.args([
                "--no-show-signature",
                "--no-decorate",
                "--format=%h %s",
                "-n",
                &a.num("limit", 10).to_string(),
            ]);
        }
        "diff" => {
            cmd.args(["--no-ext-diff", "--no-textconv", "--ignore-submodules=all"]);
            if a.flag("stat") {
                cmd.arg("--stat");
            }
            if a.flag("staged") {
                cmd.arg("--staged");
            }
        }
        _ => unreachable!("validated action"),
    }
    cmd.arg("--");
    if a.has("path") {
        let rel = ws.relative(&ws.path(a.path(), true)?)?;
        if file_only {
            // Git also matches descendants of a literal path in the index and history.
            cmd.arg(format!(":(literal,top){rel}"));
            let case = if cfg!(windows) { ",icase" } else { "" };
            cmd.arg(format!(":(exclude,literal,top{case}){rel}/"));
        } else {
            cmd.arg(rel);
        }
    }
    let (text, cut) = capture(cmd, Output::Text(a.bytes()), deadline)?;
    let mut result = Reply::new(json!({"action":action,"text":text}));
    result.truncated = cut;
    Ok(result)
}
