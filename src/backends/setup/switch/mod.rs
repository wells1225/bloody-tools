//! `brisk switch` moves tool servers from client settings into Brisk, and back.
#![allow(dead_code)]

mod build;
mod guard;
mod journal;
mod json_text;
mod places;
mod toml_text;

use super::Connection;
use crate::{Error, Result, backends::hidden::Hidden};
use places::Kind;
use std::{io::Write, path::Path};

/// Which `mcpServers` object of a Claude Code settings file.
enum At<'a> {
    Top,
    Project(&'a str),
}

/// Entries to take out and entries to put in. `put` replaces an entry of that name or adds one.
struct Edit<'a> {
    remove: Vec<&'a str>,
    put: Vec<(&'a str, &'a Hidden)>,
}

/// The raw text of every server entry of one place, in file order.
fn entries(kind: &Kind, text: &str) -> std::result::Result<Vec<(String, Hidden)>, &'static str> {
    match kind {
        Kind::ClaudeUser => json_text::entries(text, &At::Top),
        Kind::ClaudeProject(project) => json_text::entries(text, &At::Project(project)),
        Kind::Codex => toml_text::entries(text),
    }
}

/// Settings text with only the named entries changed.
fn edit(kind: &Kind, text: &str, edit: &Edit<'_>) -> std::result::Result<String, &'static str> {
    match kind {
        Kind::ClaudeUser => json_text::edit(text, &At::Top, edit),
        Kind::ClaudeProject(project) => json_text::edit(text, &At::Project(project), edit),
        Kind::Codex => toml_text::edit(text, edit),
    }
}

pub(crate) fn run(
    _words: &[String],
    _root: &Path,
    _connection: Connection<'_>,
    _json: bool,
    _w: &mut impl Write,
) -> Result<u8> {
    Err(Error::invalid("brisk switch is not finished yet"))
}
