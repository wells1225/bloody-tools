use super::{
    super::{Server, idle, timeout},
    bundled::{BundledTool, OfficialMatch, ToolId, match_official},
};
use serde::{Deserialize, de::IgnoredAny};
use std::{
    collections::BTreeMap,
    env,
    path::{Path, PathBuf},
};

#[derive(Deserialize, Default)]
#[serde(default)]
pub(super) struct Entry {
    command: String,
    args: Vec<String>,
    cwd: Option<PathBuf>,
    env: BTreeMap<String, Option<IgnoredAny>>,
    env_vars: Vec<EnvVar>,
    enabled: Option<bool>,
    url: Option<IgnoredAny>,
    #[serde(rename = "type")]
    transport: Option<String>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum EnvVar {
    Name(String),
    Table {
        name: String,
        source: Option<String>,
    },
}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct Launch {
    command: PathBuf,
    args: Vec<String>,
    cwd: Option<PathBuf>,
    pub env: Vec<String>,
    slow: bool,
    timeout_override: Option<u64>,
    pub official: Option<OfficialMatch>,
}

type Check<T> = Result<T, &'static str>;

impl Launch {
    pub fn bundled(
        tool: &'static BundledTool,
        command: PathBuf,
        args: Vec<String>,
        cwd: Option<PathBuf>,
        env: Vec<String>,
    ) -> Self {
        Self {
            command,
            args,
            cwd,
            env,
            slow: false,
            timeout_override: Some(tool.timeout_ms),
            official: None,
        }
    }

    pub fn server(&self) -> Server {
        Server {
            server_name: String::new(),
            command: self.command.clone(),
            args: self.args.clone(),
            cwd: self.cwd.clone(),
            pass_env: self.env.clone(),
            node_compile_cache: None,
            node_bundle_sha256: None,
            idle_ms: if self.slow { 60000 } else { idle() },
            timeout_ms: self
                .timeout_override
                .unwrap_or_else(|| if self.slow { 60000 } else { timeout() }),
            allow: vec![],
            cache_gateway: false,
            warden_workspace: false,
            actions: BTreeMap::new(),
            tools: BTreeMap::new(),
            extras: false,
            offered: Default::default(),
        }
    }

    pub fn cwd(&self) -> Option<&Path> {
        self.cwd.as_deref()
    }
}

fn sensitive(arg: &str) -> bool {
    let lower = arg.to_ascii_lowercase();
    if arg.starts_with("-H") || lower.contains("bearer ") {
        return true;
    }
    if lower.contains("://")
        && lower.split("://").skip(1).any(|url| {
            url.split(['/', '?', '#'])
                .next()
                .is_some_and(|host| host.contains('@'))
        })
    {
        return true;
    }
    if [
        "sk-",
        "ghp_",
        "gho_",
        "ghs_",
        "github_pat_",
        "glpat-",
        "xoxb-",
        "xoxp-",
        "akia",
        "aiza",
        "sk_live_",
        "rk_live_",
        "eyj",
    ]
    .iter()
    .any(|prefix| {
        lower
            .split(['=', ':', ' ', '"', '\''])
            .any(|s| s.starts_with(prefix))
    }) {
        return true;
    }
    lower.split(['?', '&', ';', ' ']).any(|part| {
        let name = match part.split_once(['=', ':']) {
            Some((name, _)) => name,
            None if part.starts_with('-') => part,
            None => return false,
        };
        if name
            .strip_prefix('/')
            .is_some_and(|s| s.contains(['/', '\\']))
        {
            return false;
        }
        [
            "key",
            "token",
            "password",
            "passwd",
            "secret",
            "auth",
            "header",
            "credential",
            "cookie",
            "bearer",
            "pwd",
        ]
        .iter()
        .any(|word| name.contains(word))
    })
}

fn base(path: &Path) -> &str {
    path.file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or_default()
}

fn executable(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        path.metadata()
            .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    }
    #[cfg(not(unix))]
    path.is_file()
}

pub(super) fn resolve(path: &Path) -> Check<PathBuf> {
    if path.is_absolute() {
        return executable(path)
            .then(|| path.to_owned())
            .ok_or("executable unavailable");
    }
    if path.components().count() != 1 || path.file_name().is_none() {
        return Err("use an absolute command or a name on PATH");
    }
    for dir in
        env::split_paths(&env::var_os("PATH").unwrap_or_default()).filter(|p| p.is_absolute())
    {
        let file = dir.join(path);
        #[cfg(windows)]
        if file.extension().is_none() {
            for ext in ["exe", "cmd", "bat", "ps1"] {
                let candidate = file.with_extension(ext);
                if executable(&candidate) {
                    return Ok(candidate);
                }
            }
            continue;
        }
        if executable(&file) {
            return Ok(file);
        }
    }
    Err("command not found on PATH")
}

#[cfg(windows)]
fn windows_command(command: &str, args: &mut Vec<String>) -> Check<PathBuf> {
    let shell = Path::new(command)
        .file_name()
        .is_some_and(|s| s.eq_ignore_ascii_case("cmd") || s.eq_ignore_ascii_case("cmd.exe"));
    let launcher = if shell {
        if !matches!(args.as_slice(), [flag, name, ..] if flag.eq_ignore_ascii_case("/c") && is_npx(Path::new(name)))
        {
            return Err("cmd.exe is unsupported except for cmd /c npx");
        }
        args.drain(..2).nth(1).unwrap()
    } else {
        command.to_owned()
    };
    let path = resolve(Path::new(&launcher))?;
    if is_npx(&path) {
        let dir = path.parent().ok_or("cannot locate npm")?;
        let node = dir.join("node.exe");
        let script = dir.join("node_modules/npm/bin/npx-cli.js");
        if !node.is_file() || !script.is_file() {
            return Err("npx needs node.exe and npm's npx-cli.js in the same installation");
        }
        args.insert(
            0,
            script.to_str().ok_or("npm path is not UTF-8")?.to_owned(),
        );
        return Ok(node);
    }
    if !path
        .extension()
        .is_some_and(|s| s.eq_ignore_ascii_case("exe"))
        || base(&path).eq_ignore_ascii_case("cmd")
    {
        return Err("Windows requires an .exe launcher without cmd.exe");
    }
    Ok(path)
}

#[cfg(windows)]
fn is_npx(path: &Path) -> bool {
    path.file_name()
        .is_some_and(|s| s.eq_ignore_ascii_case("npx") || s.eq_ignore_ascii_case("npx.cmd"))
}

pub(super) const SELF_LAUNCH: &str = "Bloody Tools cannot launch itself";

impl Entry {
    pub fn is_official_memory(&self) -> bool {
        match_official(&self.command, &self.args).is_some_and(|m| m.tool_id == ToolId::Memory)
    }

    pub fn variables(&self) -> BTreeMap<String, bool> {
        let mut names = BTreeMap::new();
        for var in &self.env_vars {
            let (EnvVar::Name(name) | EnvVar::Table { name, .. }) = var;
            if valid_variable(name) {
                names.insert(name.clone(), false);
            }
        }
        for (name, value) in &self.env {
            if valid_variable(name) {
                names.insert(name.clone(), value.is_some());
            }
        }
        names
    }

    pub fn catalog(&self) -> Option<PathBuf> {
        let mut args = self.args.iter();
        while let Some(arg) = args.next() {
            if arg == "--catalog" {
                return args.next().map(PathBuf::from);
            }
            if let Some(path) = arg.strip_prefix("--catalog=") {
                return Some(path.into());
            }
        }
        None
    }

    pub fn resolve(self) -> Check<Launch> {
        if self.enabled == Some(false) {
            return Err("disabled in client");
        }
        if self.url.is_some() || self.transport.as_deref().is_some_and(|t| t != "stdio") {
            return Err("Bloody Tools runs local stdio servers only");
        }
        if self.command.is_empty() {
            return Err("missing command");
        }
        if self.args.iter().any(|a| sensitive(a)) {
            return Err("arguments may contain a secret");
        }
        if self.command.contains("${") || self.args.iter().any(|a| a.contains("${")) {
            return Err("unresolved variable in command or arguments");
        }
        if self
            .cwd
            .as_ref()
            .is_some_and(|p| !p.is_absolute() || !p.is_dir())
        {
            return Err("cwd must be an existing absolute directory");
        }
        let mut env = self.env.into_keys().collect::<Vec<_>>();
        for var in self.env_vars {
            match var {
                EnvVar::Name(name) => env.push(name),
                EnvVar::Table { name, source } => match source.as_deref() {
                    None | Some("local") => env.push(name),
                    Some("remote") => {
                        return Err("Bloody Tools cannot forward remote environment variables");
                    }
                    _ => return Err("unknown environment variable source"),
                },
            }
        }
        if env.iter().any(|s| !valid_variable(s)) {
            return Err("invalid environment variable name");
        }
        env.sort();
        env.dedup();
        let program = base(Path::new(&self.command));
        if program.eq_ignore_ascii_case("brisk") {
            return Err("For an earlier installation, run bloody-tools switch --upgrade");
        }
        if program.eq_ignore_ascii_case("bloody-tools") {
            return Err(SELF_LAUNCH);
        }
        let official = match_official(&self.command, &self.args);
        let args = self.args;
        #[cfg(windows)]
        let mut args = args;
        #[cfg(windows)]
        let command = windows_command(&self.command, &mut args)?;
        #[cfg(not(windows))]
        let command = resolve(Path::new(&self.command))?;
        if args.len() > 128 || args.iter().any(|s| s.contains('\0')) {
            return Err("invalid or too many arguments");
        }
        if env::current_exe()
            .is_ok_and(|exe| same_file::is_same_file(exe, &command).unwrap_or(false))
        {
            return Err(SELF_LAUNCH);
        }
        let slow = ["npx", "uvx"]
            .iter()
            .any(|s| base(&command).eq_ignore_ascii_case(s))
            || args
                .first()
                .is_some_and(|a| Path::new(a).ends_with("npx-cli.js"));
        Ok(Launch {
            command,
            args,
            cwd: self.cwd,
            env,
            slow,
            timeout_override: None,
            official,
        })
    }
}

fn valid_variable(name: &str) -> bool {
    !name.is_empty() && name.bytes().all(|b| b == b'_' || b.is_ascii_alphanumeric())
}
