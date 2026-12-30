//! Changes the settings files, keeps a private copy and undoes a switch.
use super::places::Kind;
use crate::{Error, Result, backends::hidden::Hidden};
use std::path::{Path, PathBuf};

/// The planned change of one place.
pub(super) struct Slot {
    pub kind: Kind,
    /// Name and raw text of every entry to take out.
    pub removed: Vec<(String, Hidden)>,
    pub brisk_before: Option<Hidden>,
    pub brisk_after: Hidden,
}

/// Both Claude Code places share one file.
pub(super) struct FileChange {
    pub file: PathBuf,
    pub slots: Vec<Slot>,
}

pub(super) struct Undone {
    pub restored: Vec<String>,
    /// Name and reason.
    pub left: Vec<(String, String)>,
    /// Every file is byte for byte what it was before the switch.
    pub exact: bool,
}

/// Changes every file or none. Returns the private folder.
pub(super) fn apply(_out: &Path, _changes: Vec<FileChange>) -> Result<PathBuf> {
    Err(Error::invalid("not built yet"))
}

/// Undoes the newest switch that is not undone. Returns `None` when there is none.
pub(super) fn undo(_out: &Path) -> Result<Option<Undone>> {
    Err(Error::invalid("not built yet"))
}

/// The private folder of a switch that stopped halfway.
pub(super) fn unfinished(_out: &Path) -> Result<Option<PathBuf>> {
    Ok(None)
}
