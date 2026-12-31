use super::{Server, hidden::Overlay, wire::Peer};
use crate::child::Managed;
use crate::{Error, Result};
use serde_json::{Map, Value};
use std::ffi::OsString;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::{
    Arc, Mutex,
    mpsc::{self, SyncSender},
};
use std::time::{Duration, Instant};

#[cfg(windows)]
fn release_idle_pages() {
    use windows_sys::Win32::System::{
        Memory::{GetProcessHeap, HeapOptimizeResources, HeapSetInformation},
        SystemServices::{
            HEAP_OPTIMIZE_RESOURCES_CURRENT_VERSION, HEAP_OPTIMIZE_RESOURCES_INFORMATION,
        },
    };
    let settings = HEAP_OPTIMIZE_RESOURCES_INFORMATION {
        Version: HEAP_OPTIMIZE_RESOURCES_CURRENT_VERSION,
        Flags: 0,
    };
    unsafe {
        HeapSetInformation(
            GetProcessHeap(),
            HeapOptimizeResources,
            std::ptr::from_ref(&settings).cast(),
            size_of_val(&settings),
        );
    }
}

// Every server gets these. They hold no secrets and include what the official
// MCP TypeScript SDK passes by default. Other names go in `pass_env`.
#[cfg(windows)]
pub(super) const INHERITED: &[&str] = &[
    "APPDATA",
    "COMSPEC",
    "HOME",
    "HOMEDRIVE",
    "HOMEPATH",
    "LANG",
    "LC_ALL",
    "LOCALAPPDATA",
    "PATH",
    "PATHEXT",
    "PROCESSOR_ARCHITECTURE",
    "PROGRAMDATA",
    "PROGRAMFILES",
    "PROGRAMFILES(X86)",
    "PROGRAMW6432",
    "SYSTEMDRIVE",
    "SYSTEMROOT",
    "TEMP",
    "TMP",
    "TMPDIR",
    "USERNAME",
    "USERPROFILE",
    "WINDIR",
    "XDG_CONFIG_HOME",
    "XDG_DATA_HOME",
    "XDG_STATE_HOME",
];
#[cfg(not(windows))]
pub(super) const INHERITED: &[&str] = &[
    "HOME",
    "LANG",
    "LC_ALL",
    "LOGNAME",
    "PATH",
    "SHELL",
    "TEMP",
    "TERM",
    "TMP",
    "TMPDIR",
    "USER",
    "XDG_CONFIG_HOME",
    "XDG_DATA_HOME",
    "XDG_STATE_HOME",
];

pub(super) enum Request {
    Probe,
    Warm,
    List,
    Call(String, Map<String, Value>),
    Prompt(String, Map<String, Value>),
    Read(String),
}

pub(super) enum Delivery {
    Undelivered(Request),
    Delivered(Result<Value>),
}

impl Delivery {
    pub(super) fn into_result(self) -> Result<Value> {
        match self {
            Self::Delivered(outcome) => outcome,
            Self::Undelivered(_) => Err(Error::new(
                "backend",
                "Backend stopped before receiving the request",
            )),
        }
    }
}

struct Job {
    request: Request,
    reply: SyncSender<Result<Value>>,
}

struct Process(Mutex<Option<Managed>>);

impl Process {
    fn finish(&self, grace: Duration) {
        let Ok(mut guard) = self.0.lock() else { return };
        let Some(mut child) = guard.take() else {
            return;
        };
        if !grace.is_zero() {
            let _ = child.wait_until(Instant::now() + grace);
        }
    }
}

pub(super) struct Client {
    #[cfg(windows)]
    console: std::sync::Weak<super::console::Hidden>,
    process: Arc<Process>,
    jobs: Option<SyncSender<Job>>,
    stopped: mpsc::Receiver<()>,
    timeout: Duration,
    exit_grace: Duration,
}

fn repo_argument(root: &Path) -> Result<&str> {
    let path = root
        .to_str()
        .ok_or_else(|| Error::invalid("Repo Warden requires a UTF-8 workspace"))?;
    #[cfg(windows)]
    {
        use std::path::{Component, Prefix};
        if let Some(Component::Prefix(prefix)) = root.components().next()
            && matches!(prefix.kind(), Prefix::VerbatimDisk(_))
            && let Some(drive) = path.strip_prefix(r"\\?\")
        {
            if !same_file::is_same_file(root, drive)? {
                return Err(Error::denied("Workspace has no equivalent drive path"));
            }
            return Ok(drive);
        }
    }
    Ok(path)
}

fn same_env_name(left: &str, right: &str) -> bool {
    if cfg!(windows) {
        left.eq_ignore_ascii_case(right)
    } else {
        left == right
    }
}

impl Client {
    pub fn start(server: Arc<Server>, root: &Path, previous: Option<Self>) -> Result<Self> {
        Self::start_with(server, root, previous, &Overlay::new())
    }

    pub fn start_with(
        server: Arc<Server>,
        root: &Path,
        previous: Option<Self>,
        overlay: &Overlay,
    ) -> Result<Self> {
        Self::launch(server, root, previous, overlay, None)
    }

    fn start_speculative(server: Arc<Server>, root: &Path, warm_ttl: Duration) -> Result<Self> {
        Self::launch(server, root, None, &Overlay::new(), Some(warm_ttl))
    }

    fn launch(
        server: Arc<Server>,
        root: &Path,
        previous: Option<Self>,
        overlay: &Overlay,
        warm_ttl: Option<Duration>,
    ) -> Result<Self> {
        #[cfg(windows)]
        let keep_console = warm_ttl.is_none()
            && server.node_bundle_sha256.is_some()
            && !server.tools.is_empty()
            && server.idle_ms > 0;
        #[cfg(windows)]
        let inherited = previous
            .as_ref()
            .filter(|_| keep_console)
            .and_then(|c| c.console.upgrade());
        drop(previous);
        server.verify_bundle()?;
        if same_file::is_same_file(std::env::current_exe()?, &server.command)? {
            return Err(Error::denied(
                "A backend cannot launch Bloody Tools recursively",
            ));
        }
        let mut cmd = Command::new(&server.command);
        cmd.args(&server.args)
            .current_dir(server.cwd.as_deref().unwrap_or(root))
            .env_clear()
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        if server.warden_workspace {
            cmd.arg("--repo").arg(repo_argument(root)?);
        }
        if let Some(cache) = &server.node_compile_cache {
            cmd.env("NODE_COMPILE_CACHE", cache);
        }
        for key in INHERITED {
            if let Some(value) = std::env::var_os(key) {
                cmd.env(key, value);
            }
        }
        for key in &server.pass_env {
            let value = overlay
                .iter()
                .find(|(name, _)| same_env_name(name, key))
                .map(|(_, value)| OsString::from(value.expose()))
                .or_else(|| std::env::var_os(key));
            if let Some(value) = value {
                cmd.env(key, value);
            }
        }
        #[cfg(windows)]
        let console = if keep_console {
            inherited
                .or_else(super::console::Hidden::open)
                .filter(|c| c.reusable())
        } else {
            None
        };
        #[cfg(windows)]
        let reference = console.as_ref().map(Arc::downgrade).unwrap_or_default();
        let mut child = Managed::spawn(
            &mut cmd,
            #[cfg(windows)]
            console.is_some(),
        )
        .map_err(|e| {
            Error::new(
                "backend",
                format!("Cannot start the configured backend. {e}"),
            )
        })?;
        let input = child.child.stdin.take().unwrap();
        let output = child.child.stdout.take().unwrap();
        let process = Arc::new(Process(Mutex::new(Some(child))));
        let owned = process.clone();
        let (tx, rx) = mpsc::sync_channel::<Job>(0);
        let (done, stopped) = mpsc::sync_channel(1);
        let timeout = Duration::from_millis(server.timeout_ms);
        let idle = Duration::from_millis(server.idle_ms);
        let exit_grace = if server.tools.is_empty() && server.node_compile_cache.is_some() {
            Duration::from_secs(1)
        } else {
            Duration::from_millis(120)
        };
        let task = std::thread::Builder::new()
            .name("bloody-tools-mcp".into())
            .spawn(move || {
                let mut peer = Peer::new(input, output, server);
                #[cfg(windows)]
                let mut timed_out = false;
                let mut job = rx.recv();
                while let Ok(work) = job {
                    let next_idle = if matches!(work.request, Request::Warm) {
                        warm_ttl.unwrap_or(idle)
                    } else {
                        idle
                    };
                    let response = peer.execute(work.request);
                    let failed = response.is_err();
                    if work.reply.send(response).is_err() || failed || idle.is_zero() {
                        break;
                    }
                    match rx.recv_timeout(next_idle) {
                        Ok(work) => job = Ok(work),
                        #[cfg(windows)]
                        Err(mpsc::RecvTimeoutError::Timeout) => {
                            timed_out = true;
                            break;
                        }
                        Err(_) => break,
                    }
                }
                drop(rx);
                drop(peer);
                owned.finish(exit_grace);
                #[cfg(windows)]
                drop(console);
                #[cfg(windows)]
                if timed_out {
                    release_idle_pages();
                }
                let _ = done.send(());
            });
        if let Err(e) = task {
            process.finish(Duration::ZERO);
            return Err(e.into());
        }
        Ok(Self {
            #[cfg(windows)]
            console: reference,
            process,
            jobs: Some(tx),
            stopped,
            timeout,
            exit_grace,
        })
    }

    pub(super) fn running(&self) -> bool {
        // A launcher can exit while its server still owns the pipes.
        self.process.0.lock().is_ok_and(|slot| slot.is_some())
    }

    pub(super) fn shutdown(&mut self) {
        self.jobs.take();
    }

    pub fn request(&self, request: Request) -> Delivery {
        self.request_with_timeout(request, self.timeout)
    }

    fn request_with_timeout(&self, request: Request, timeout: Duration) -> Delivery {
        let (tx, rx) = mpsc::sync_channel(1);
        let jobs = self.jobs.as_ref().unwrap();
        if let Err(e) = jobs.send(Job { request, reply: tx }) {
            return Delivery::Undelivered(e.0.request);
        }
        Delivery::Delivered(match rx.recv_timeout(timeout) {
            Ok(v) => v,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                self.process.finish(Duration::ZERO);
                Err(Error::new("timeout", "Backend timed out.").uncertain())
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                Err(Error::new("backend", "Backend session ended without a reply.").uncertain())
            }
        })
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        self.shutdown();
        if self
            .stopped
            .recv_timeout(self.exit_grace + Duration::from_millis(40))
            .is_err()
        {
            self.process.finish(Duration::ZERO);
        }
    }
}

pub(super) struct PendingWarm {
    pub alias: String,
    process: Arc<Process>,
    task: std::thread::JoinHandle<Result<Client>>,
}

impl PendingWarm {
    pub fn start(alias: String, server: Arc<Server>, root: &Path) -> Result<Self> {
        let ttl = Duration::from_millis(server.idle_ms.min(5_000));
        let client = Client::start_speculative(server, root, ttl)?;
        let process = client.process.clone();
        let deadline = Instant::now() + client.timeout.min(ttl);
        let task = std::thread::Builder::new()
            .name("bloody-tools-warm".into())
            .spawn(move || {
                let result = client
                    .request_with_timeout(
                        Request::Warm,
                        deadline.saturating_duration_since(Instant::now()),
                    )
                    .into_result();
                if result.is_err() {
                    client.process.finish(Duration::ZERO);
                }
                result.map(|_| client)
            })?;
        Ok(Self {
            alias,
            process,
            task,
        })
    }

    pub fn stopped(&self) -> bool {
        self.task.is_finished() && self.process.0.lock().is_ok_and(|slot| slot.is_none())
    }

    pub fn claim(self) -> Option<Client> {
        // The coordinator's watchdog already includes time spent warming
        // before demand arrived. Never restart that timeout here.
        self.task.join().ok()?.ok()
    }

    pub fn cancel(self) {
        if !self.task.is_finished() {
            self.process.finish(Duration::ZERO);
        }
        drop(self.task.join());
    }
}
