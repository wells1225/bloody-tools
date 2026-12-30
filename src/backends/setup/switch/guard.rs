//! The person's own rules, hooks and files that depend on a server's name.
use super::places::Place;
use std::path::Path;

pub(super) struct Rules;

impl Rules {
    /// An error says why this client stays as it is.
    pub fn load(_place: &Place, _root: &Path) -> Result<Self, String> {
        Err("not built yet".into())
    }

    /// Checked before a server starts. Says which file names the server.
    pub fn mentions(&self, _server: &str) -> Option<String> {
        None
    }

    /// Why a server has to stay: a rule or hook would answer differently for the new names.
    pub fn stays(
        &self,
        _server: &str,
        _entry: &str,
        _alias: &str,
        _tools: &[String],
    ) -> Option<String> {
        None
    }

    /// True when an "always allow" rule no longer covers the new names.
    pub fn asks_again(&self, _server: &str, _tools: &[String]) -> bool {
        false
    }
}
