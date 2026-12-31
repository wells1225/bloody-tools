use crate::{
    Error, Result,
    child::{Captured, Managed},
};
use std::path::Path;
use std::process::Command;
use std::time::Instant;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(windows)]
mod windows;

pub(crate) enum Policy {
    Off,
    #[cfg(target_os = "linux")]
    Web,
    #[cfg(windows)]
    Web(Option<windows::NextProfile>),
}

impl Policy {
    pub fn new(enabled: bool, persistent: bool) -> Result<Self> {
        #[cfg(not(windows))]
        let _ = persistent;
        if !enabled {
            return Ok(Self::Off);
        }
        #[cfg(target_os = "linux")]
        if linux::supported() {
            return Ok(Self::Web);
        }
        #[cfg(windows)]
        if windows::supported() {
            return Ok(Self::Web(persistent.then(windows::NextProfile::default)));
        }
        // TODO(macOS): verify a signed child policy on Apple Silicon before
        // accepting the flag. Never silently launch without confinement.
        Err(Error::new(
            "unsupported",
            "--sandbox-web-tools requires Linux with Landlock ABI 3+ or Windows AppContainer",
        ))
    }

    pub fn capture(
        &self,
        cmd: Command,
        scratch: &Path,
        bytes: usize,
        deadline: Instant,
        timeout: fn() -> Error,
    ) -> Result<Captured> {
        #[cfg(not(any(windows, target_os = "linux")))]
        let _ = scratch;
        match self {
            Self::Off => Managed::capture(cmd, None, bytes, deadline, timeout),
            #[cfg(target_os = "linux")]
            Self::Web => {
                let mut cmd = cmd;
                linux::restrict(&mut cmd, scratch)?;
                Managed::capture(cmd, None, bytes, deadline, timeout)
            }
            #[cfg(windows)]
            Self::Web(next) => {
                windows::capture(cmd, scratch, bytes, deadline, timeout, next.as_ref())
            }
        }
    }
}
