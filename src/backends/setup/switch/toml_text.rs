//! Exact edits of Codex's `config.toml`.
use super::Edit;
use crate::backends::hidden::Hidden;

/// The text of one entry is a small TOML document with the keys of that server's table.
pub(super) fn entries(_text: &str) -> Result<Vec<(String, Hidden)>, &'static str> {
    Err("not built yet")
}

pub(super) fn edit(_text: &str, _edit: &Edit<'_>) -> Result<String, &'static str> {
    Err("not built yet")
}
