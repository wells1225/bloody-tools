use crate::{Error, Result};
use std::io::{self, Read, Write};
#[cfg(windows)]
use std::os::windows::io::OwnedHandle;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

pub(crate) struct Managed {
    pub child: Child,
    #[cfg(windows)]
    _job: OwnedHandle,
    reaped: bool,
}

pub(crate) enum Captured {
    Complete(ExitStatus, Vec<u8>),
    Truncated(Vec<u8>),
}

impl Managed {
    pub fn capture(
        mut cmd: Command,
        input: Option<Vec<u8>>,
        bytes: usize,
        deadline: Instant,
        timeout: fn() -> Error,
    ) -> Result<Captured> {
        cmd.stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
        let mut child = Self::spawn(
            &mut cmd,
            #[cfg(windows)]
            false,
        )?;
        let out = child.child.stdout.take().unwrap();
        let sent = if let Some(input) = input {
            let mut stdin = child.child.stdin.take().unwrap();
            let (tx, rx) = mpsc::sync_channel(1);
            std::thread::Builder::new()
                .name("bloody-tools-input".into())
                .spawn(move || {
                    let result = stdin.write_all(&input);
                    drop(stdin);
                    let _ = tx.send(result);
                })?;
            Some(rx)
        } else {
            None
        };
        let (send, recv) = mpsc::sync_channel(1);
        std::thread::Builder::new()
            .name("bloody-tools-output".into())
            .spawn(move || {
                let mut buf = vec![];
                let result = out
                    .take(bytes as u64 + 1)
                    .read_to_end(&mut buf)
                    .map(|_| buf);
                let _ = send.send(result);
            })?;
        let mut buf = recv
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .map_err(|_| timeout())??;
        if buf.len() > bytes {
            buf.truncate(bytes);
            return Ok(Captured::Truncated(buf));
        }
        let status = child.wait_until(deadline)?.ok_or_else(timeout)?;
        if status.success()
            && let Some(rx) = sent
        {
            rx.recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .map_err(|_| timeout())??;
        }
        Ok(Captured::Complete(status, buf))
    }

    pub fn spawn(cmd: &mut Command, #[cfg(windows)] reuse_console: bool) -> io::Result<Self> {
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        {
            use std::os::unix::process::CommandExt;
            cmd.process_group(0);
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            use windows_sys::Win32::System::Threading::{CREATE_NO_WINDOW, CREATE_SUSPENDED};
            cmd.creation_flags(CREATE_SUSPENDED | if reuse_console { 0 } else { CREATE_NO_WINDOW });
        }
        let child = cmd.spawn()?;
        #[cfg(windows)]
        let job = match assign_job_and_resume(&child) {
            Ok(job) => job,
            Err(e) => {
                let mut child = child;
                let _ = child.kill();
                let _ = child.wait();
                return Err(e);
            }
        };
        Ok(Self {
            child,
            #[cfg(windows)]
            _job: job,
            reaped: false,
        })
    }

    pub fn wait_until(&mut self, deadline: Instant) -> io::Result<Option<ExitStatus>> {
        #[cfg(windows)]
        {
            use std::os::windows::io::AsRawHandle;
            use windows_sys::Win32::{
                Foundation::{WAIT_OBJECT_0, WAIT_TIMEOUT},
                System::Threading::WaitForSingleObject,
            };
            let handle = self.child.as_raw_handle();
            let ms = millis_left(deadline);
            match unsafe { WaitForSingleObject(handle, ms) } {
                WAIT_OBJECT_0 => self.try_wait(),
                WAIT_TIMEOUT => Ok(None),
                _ => Err(io::Error::last_os_error()),
            }
        }
        #[cfg(not(windows))]
        {
            #[cfg(target_os = "linux")]
            {
                use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
                // pidfd_open is unavailable on older kernels and some container profiles.
                let raw = unsafe { libc::syscall(libc::SYS_pidfd_open, self.child.id(), 0u32) };
                if raw >= 0 {
                    let fd = unsafe { OwnedFd::from_raw_fd(raw as i32) };
                    let mut poll = libc::pollfd {
                        fd: fd.as_raw_fd(),
                        events: libc::POLLIN,
                        revents: 0,
                    };
                    loop {
                        let timeout = millis_left(deadline) as i32;
                        match unsafe { libc::poll(&mut poll, 1, timeout) } {
                            0 => return Ok(None),
                            -1 if io::Error::last_os_error().kind()
                                == io::ErrorKind::Interrupted
                                && Instant::now() < deadline =>
                            {
                                continue;
                            }
                            -1 => break,
                            _ => return self.try_wait(),
                        }
                    }
                }
            }
            loop {
                if let Some(status) = self.try_wait()? {
                    return Ok(Some(status));
                }
                let left = deadline.saturating_duration_since(Instant::now());
                if left.is_zero() {
                    return Ok(None);
                }
                std::thread::sleep(left.min(Duration::from_millis(2)));
            }
        }
    }

    fn try_wait(&mut self) -> io::Result<Option<ExitStatus>> {
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        {
            let mut info = std::mem::MaybeUninit::<libc::siginfo_t>::zeroed();
            // WNOWAIT pins the child's PID until its private process group is closed.
            unsafe {
                if libc::waitid(
                    libc::P_PID,
                    self.child.id(),
                    info.as_mut_ptr(),
                    libc::WEXITED | libc::WNOHANG | libc::WNOWAIT,
                ) != 0
                {
                    return Err(io::Error::last_os_error());
                }
                if info.assume_init().si_pid() == 0 {
                    return Ok(None);
                }
            }
            self.end_group();
        }
        let status = self.child.try_wait()?;
        self.reaped = status.is_some();
        Ok(status)
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    fn end_group(&self) {
        // Only this unreaped child's group was created by process_group(0).
        let pgid = self.child.id() as libc::pid_t;
        if pgid > 1 && !self.reaped {
            unsafe {
                libc::kill(-pgid, libc::SIGKILL);
            }
        }
    }
}

#[cfg(any(windows, target_os = "linux"))]
fn millis_left(deadline: Instant) -> u32 {
    let left = deadline.saturating_duration_since(Instant::now());
    left.as_nanos()
        .div_ceil(Duration::from_millis(1).as_nanos())
        .min(i32::MAX as u128) as u32
}

impl Drop for Managed {
    fn drop(&mut self) {
        if !self.reaped {
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            self.end_group();
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

#[cfg(windows)]
fn assign_job_and_resume(child: &Child) -> io::Result<OwnedHandle> {
    use std::os::windows::io::{AsRawHandle, FromRawHandle};
    use std::os::windows::process::ChildExt;
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
        SetInformationJobObject,
    };
    use windows_sys::Win32::System::Threading::ResumeThread;
    let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    // A fresh unnamed job belongs to this invocation. Its only owned handle closes on drop.
    unsafe {
        let handle = CreateJobObjectW(std::ptr::null(), std::ptr::null());
        if handle.is_null() {
            return Err(io::Error::last_os_error());
        }
        let job = OwnedHandle::from_raw_handle(handle);
        if SetInformationJobObject(
            handle,
            JobObjectExtendedLimitInformation,
            std::ptr::from_ref(&limits).cast(),
            size_of_val(&limits) as u32,
        ) == 0
            || AssignProcessToJobObject(handle, child.as_raw_handle()) == 0
            || ResumeThread(child.main_thread_handle().as_raw_handle()) == u32::MAX
        {
            return Err(io::Error::last_os_error());
        }
        Ok(job)
    }
}
