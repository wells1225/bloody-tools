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

#[derive(Clone, Copy, Default)]
pub(crate) enum Policy {
    #[default]
    Off,
    Web,
}

impl Policy {
    pub fn check(self) -> Result<()> {
        match self {
            Self::Off => Ok(()),
            #[cfg(target_os = "linux")]
            Self::Web if linux::supported() => Ok(()),
            #[cfg(windows)]
            Self::Web if windows::supported() => Ok(()),
            // TODO(macOS): verify a signed child policy on Apple Silicon before
            // accepting the flag. Never silently launch without confinement.
            Self::Web => Err(Error::new(
                "unsupported",
                "--sandbox-web-tools requires Linux with Landlock ABI 3+ or Windows AppContainer",
            )),
        }
    }

    pub fn capture(
        self,
        cmd: Command,
        scratch: &Path,
        bytes: usize,
        deadline: Instant,
        timeout: fn() -> Error,
    ) -> Result<Captured> {
        match self {
            Self::Off => Managed::capture(cmd, None, bytes, deadline, timeout),
            #[cfg(target_os = "linux")]
            Self::Web => {
                let mut cmd = cmd;
                linux::restrict(&mut cmd, scratch)?;
                Managed::capture(cmd, None, bytes, deadline, timeout)
            }
            #[cfg(windows)]
            Self::Web => windows::capture(cmd, scratch, bytes, deadline, timeout),
            #[cfg(not(any(windows, target_os = "linux")))]
            Self::Web => {
                let _ = scratch;
                self.check()?;
                unreachable!()
            }
        }
    }
}
