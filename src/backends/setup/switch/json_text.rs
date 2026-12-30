//! Exact edits of Claude Code's `.claude.json`.
use super::{At, Edit};
use crate::backends::hidden::Hidden;

pub(super) fn entries(_text: &str, _at: &At<'_>) -> Result<Vec<(String, Hidden)>, &'static str> {
    Err("not built yet")
}

pub(super) fn edit(_text: &str, _at: &At<'_>, _edit: &Edit<'_>) -> Result<String, &'static str> {
    Err("not built yet")
}
