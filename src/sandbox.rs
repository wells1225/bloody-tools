use crate::{Error, Result};
use std::path::Path;
use std::process::Command;

#[cfg(target_os = "linux")]
mod linux;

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
            Self::Web => Err(Error::new(
                "unsupported",
                "--sandbox-web-tools requires Linux with Landlock ABI 3 or newer",
            )),
        }
    }

    #[cfg(target_os = "linux")]
    pub fn apply(self, cmd: &mut Command, scratch: &Path) -> Result<()> {
        if let Self::Web = self {
            linux::restrict(cmd, scratch)?;
        }
        Ok(())
    }

    // TODO(macOS): verify a signed helper or a supported child sandbox profile.
    // TODO(Windows): launch in an AppContainer with a private scratch ACL.
    #[cfg(not(target_os = "linux"))]
    pub fn apply(self, _cmd: &mut Command, _scratch: &Path) -> Result<()> {
        self.check()
    }
}
