//! Starts the servers that move, writes their catalog and tests the new entry.
use super::{guard::Rules, places::Place};
use crate::{Error, Result, backends::hidden::Hidden};
use std::path::{Path, PathBuf};

pub(super) struct Moved {
    pub name: String,
    pub alias: String,
    pub tools: usize,
    pub asks_again: bool,
}

pub(super) struct Built {
    pub catalog: PathBuf,
    /// The new Brisk entry, ready for `Edit::put`.
    pub entry: Hidden,
    pub moved: Vec<Moved>,
    /// Name and reason.
    pub stayed: Vec<(String, String)>,
}

/// Returns `None` when nothing moves.
pub(super) fn build(
    _place: &Place,
    _rules: &Rules,
    _root: &Path,
    _out: &Path,
) -> Result<Option<Built>> {
    Err(Error::invalid("not built yet"))
}
