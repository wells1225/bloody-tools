//! The settings Brisk can switch, and which servers can move.
use super::super::launch::Launch;
use crate::backends::hidden::{Hidden, Overlay};
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
};

#[derive(Clone, PartialEq)]
pub(super) enum Kind {
    ClaudeUser,
    /// The key under `projects`, exactly as the file spells it.
    ClaudeProject(String),
    Codex,
}

impl Kind {
    /// The name of Brisk's own entry. A project's `brisk` would hide the one for all projects.
    pub fn entry_name(&self) -> &'static str {
        match self {
            Self::ClaudeProject(_) => "brisk-project",
            Self::ClaudeUser | Self::Codex => "brisk",
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Client {
    Claude,
    Codex,
}

pub(super) enum State {
    Move {
        launch: Box<Launch>,
        /// Values from the entry's `env`.
        env: Overlay,
        /// Names from Codex `env_vars`. Their values come from the environment.
        forward: BTreeSet<String>,
    },
    /// Why the server stays where it is, in plain words.
    Stay(String),
}

pub(super) struct Found {
    pub name: String,
    pub alias: String,
    pub raw: Hidden,
    pub state: State,
}

/// Brisk's own entry from an earlier setup or switch.
pub(super) struct Previous {
    pub raw: Hidden,
    /// Set only when Brisk setup or switch wrote the catalog.
    pub catalog: Option<PathBuf>,
}

pub(super) struct Place {
    pub kind: Kind,
    pub file: PathBuf,
    pub text: Hidden,
    pub servers: Vec<Found>,
    pub brisk: Option<Previous>,
    /// Why nothing here can move, in plain words.
    pub blocked: Option<String>,
}

pub(super) fn load(
    _root: &Path,
    _out: &Path,
    _only: Option<Client>,
    _keep: &BTreeSet<String>,
) -> Vec<Place> {
    vec![]
}
