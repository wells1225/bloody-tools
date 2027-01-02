mod client;
#[cfg(windows)]
mod console;
mod extras;
mod gateway;
mod hidden;
mod packed;
mod schema;
pub(crate) mod setup;
mod wire;

use crate::{
    Error, MAX_FRAME, Result, encoded_len,
    workspace::{limited, regular},
};
use client::{Client, Delivery, Request};
use schema::Schema;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet, VecDeque},
    ffi::OsString,
    io::Write,
    path::{Component, Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant, SystemTime},
};

const MAX_CATALOG: usize = 512 * 1024;
const MAX_TOOLS: usize = 128;
const MAX_EXTRAS: usize = 128;

#[derive(Default)]
struct SchemaBudget {
    bytes: usize,
    units: usize,
}

impl SchemaBudget {
    fn add(&mut self, schema: &Value) -> Result<()> {
        self.bytes += encoded_len(schema);
        self.units += crate::document::retained_units(schema);
        if self.bytes > MAX_CATALOG || self.units > crate::document::MAX_UNITS {
            return Err(Error::limit(
                "Schema cache is too large or complex. Reduce the allow list or disable action caching",
            ));
        }
        Ok(())
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Manifest {
    version: u8,
    #[serde(
        default = "one",
        deserialize_with = "live_limit",
        skip_serializing_if = "is_one"
    )]
    max_live: usize,
    servers: BTreeMap<String, Server>,
}

fn one() -> usize {
    1
}
fn is_one(limit: &usize) -> bool {
    *limit == 1
}
fn live_limit<'de, D: serde::Deserializer<'de>>(de: D) -> std::result::Result<usize, D::Error> {
    // Route wrong types through the same field-specific error as out-of-range values.
    Ok(Value::deserialize(de)?
        .as_u64()
        .and_then(|n| n.try_into().ok())
        .unwrap_or(0))
}

fn idle() -> u64 {
    5000
}
fn timeout() -> u64 {
    15000
}

#[derive(Serialize, Deserialize, Clone, PartialEq)]
#[serde(deny_unknown_fields)]
pub(crate) struct Server {
    server_name: String,
    command: PathBuf,
    #[serde(default)]
    args: Vec<String>,
    #[serde(default)]
    cwd: Option<PathBuf>,
    #[serde(default)]
    pass_env: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    node_compile_cache: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    node_bundle_sha256: Option<String>,
    #[serde(default = "idle")]
    idle_ms: u64,
    #[serde(default = "timeout")]
    timeout_ms: u64,
    allow: Vec<String>,
    #[serde(default)]
    cache_gateway: bool,
    #[serde(default)]
    warden_workspace: bool,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    actions: BTreeMap<String, Schema>,
    #[serde(default)]
    tools: BTreeMap<String, Schema>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    extras: bool,
    #[serde(default, skip_serializing_if = "extras::Extras::is_empty")]
    offered: extras::Extras,
}

fn config_error(message: &str) -> Error {
    Error::new("catalog", message)
}
fn valid_name(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 128
        && s.bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-' | b'_'))
}

impl Server {
    fn launch_mismatch(&self, other: &Self) -> Option<&'static str> {
        // Path equality normalizes some spellings. Pin the actual launch strings.
        if self.server_name != other.server_name {
            Some("server_name")
        } else if self.command.as_os_str() != other.command.as_os_str() {
            Some("command")
        } else if self.args != other.args {
            Some("args")
        } else if self.cwd.as_deref().map(Path::as_os_str)
            != other.cwd.as_deref().map(Path::as_os_str)
        {
            Some("cwd")
        } else if self.pass_env != other.pass_env {
            Some("pass_env")
        } else if self.node_compile_cache.as_deref().map(Path::as_os_str)
            != other.node_compile_cache.as_deref().map(Path::as_os_str)
        {
            Some("node_compile_cache")
        } else if self.cache_gateway != other.cache_gateway {
            Some("cache_gateway")
        } else if self.warden_workspace != other.warden_workspace {
            Some("warden_workspace")
        } else if self.node_bundle_sha256.is_some() && other.node_bundle_sha256.is_none() {
            Some("node_bundle_sha256")
        } else if self.extras != other.extras || self.offered != other.offered {
            Some("extras")
        } else {
            None
        }
    }

    fn verify_bundle(&self) -> Result<()> {
        let Some(expected) = &self.node_bundle_sha256 else {
            return Ok(());
        };
        let (Some(root), [script, _]) = (self.cwd.as_deref(), self.args.as_slice()) else {
            return Err(config_error("Missing Node bundle paths"));
        };
        let digest = packed::snapshot(root, |_, _| Ok(()))
            .and_then(|hash| packed::fingerprint(hash, Path::new(script)));
        if !digest.is_ok_and(|digest| digest == *expected) {
            return Err(Error::new(
                "catalog_changed",
                "Node sources or bundle changed or unreadable. Rebuild the profile and re-index.",
            ));
        }
        Ok(())
    }

    fn validate(&self, alias: &str, indexed: bool) -> Result<()> {
        if !valid_name(alias)
            || alias.contains("__")
            || alias.starts_with('_')
            || alias.ends_with('_')
            || alias.starts_with("bloody-tools")
        {
            return Err(config_error(
                "Choose a short server alias without double underscores or the reserved bloody-tools prefix",
            ));
        }
        if !self.command.is_absolute() || self.cwd.as_ref().is_some_and(|p| !p.is_absolute()) {
            return Err(config_error("Use absolute command and cwd paths"));
        }
        if let Some(cache) = &self.node_compile_cache {
            if !cache.is_absolute() || !cache.is_dir() {
                return Err(config_error(
                    "Set node_compile_cache to an existing absolute directory",
                ));
            }
            if self
                .pass_env
                .iter()
                .any(|v| v.eq_ignore_ascii_case("NODE_COMPILE_CACHE"))
            {
                return Err(config_error(
                    "Use either node_compile_cache or NODE_COMPILE_CACHE in pass_env",
                ));
            }
        }
        #[cfg(windows)]
        if !self
            .command
            .extension()
            .is_some_and(|s| s.eq_ignore_ascii_case("exe"))
        {
            return Err(config_error(
                "On Windows, point command at an executable, not a script",
            ));
        }
        if self.server_name.is_empty()
            || self.server_name == "bloody-tools"
            || self.server_name.len() > 128
            || self.args.len() > 128
            || self.args.iter().any(|a| a.contains('\0'))
            || self
                .pass_env
                .iter()
                .any(|n| n.is_empty() || !n.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'))
        {
            return Err(config_error(
                "Invalid backend name, arguments or environment variable names",
            ));
        }
        if !(50..=300_000).contains(&self.timeout_ms) || self.idle_ms > 300_000 {
            return Err(config_error(
                "Use timeout_ms between 50 and 300000 and idle_ms up to 300000",
            ));
        }
        let unique: BTreeSet<_> = self.allow.iter().collect();
        if unique.is_empty()
            || unique.len() != self.allow.len()
            || unique
                .iter()
                .any(|n| !valid_name(n) || n.len() + alias.len() + 2 > 128)
        {
            return Err(config_error(
                "Every server needs an explicit, unique allow list of MCP tool names",
            ));
        }
        let gateway = self.server_name == "t3-tool-gateway";
        if let Some(digest) = &self.node_bundle_sha256
            && (self.cwd.is_none()
                || !matches!(self.args.as_slice(), [script, mode] if mode == "mcp" && Path::new(script).is_absolute() && script.ends_with(".cjs"))
                || digest.len() != 64
                || !digest
                    .bytes()
                    .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()))
        {
            return Err(config_error(
                "A Node bundle needs cwd, an absolute .cjs script followed by mcp, and a lowercase SHA-256",
            ));
        }
        if self.warden_workspace {
            let standard_args = match self.args.as_slice() {
                [mode] => mode == "mcp",
                [script, mode] => mode == "mcp" && Path::new(script).is_absolute(),
                _ => false,
            };
            if self.server_name != "repo-warden" || self.cwd.is_none() || !standard_args {
                return Err(config_error(
                    "warden_workspace needs repo-warden, a fixed cwd and only an optional absolute script followed by mcp",
                ));
            }
        }
        let allows = |name: &str| self.allow.iter().any(|n| n == name);
        if gateway && allows("tool_call") && !allows("tool_describe") {
            return Err(config_error("Gateway calls require tool_describe"));
        }
        if self.cache_gateway
            && (!gateway
                || !["tool_search", "tool_describe", "tool_call"]
                    .iter()
                    .all(|n| allows(n)))
        {
            return Err(config_error(
                "cache_gateway requires T3 Tool Gateway search, describe and call",
            ));
        }
        if !self.actions.is_empty()
            && (!indexed
                || !self.cache_gateway
                || self.actions.len() > MAX_TOOLS
                || self.actions.iter().any(|(id, v)| {
                    let v = v.value();
                    !valid_name(id)
                        || id.len() + alias.len() + 2 > 128
                        || self.tools.contains_key(id)
                        || v["id"] != *id
                        || v["inputSchema"]["type"] != "object"
                        || !v["risk"].is_string()
                        || !v["summary"].is_string()
                        || v.get("packId").is_some_and(|p| !p.is_string())
                        || v.get("requiresPermissions").is_some_and(|p| {
                            !p.as_array()
                                .is_some_and(|names| names.iter().all(Value::is_string))
                        })
                }))
        {
            return Err(config_error("Invalid Gateway action catalog"));
        }
        if indexed {
            if self.tools.len() != self.allow.len()
                || !self
                    .allow
                    .iter()
                    .all(|n| self.tools.get(n).is_some_and(|v| valid_tool(&v.value(), n)))
            {
                return Err(config_error(
                    "Missing or invalid tool schemas. Run bloody-tools index on the source manifest",
                ));
            }
        } else if !self.tools.is_empty() || !self.offered.is_empty() {
            return Err(config_error("Use the source manifest as input to index"));
        }
        if indexed && !self.offered.is_empty() {
            if !self.extras {
                return Err(config_error(&format!(
                    "{alias}: Set extras to true to use offered prompts and resources"
                )));
            }
            self.offered.validate(alias)?;
        }
        Ok(())
    }
}

fn valid_tool(v: &Value, name: &str) -> bool {
    v["name"] == name
        && v["inputSchema"]["type"] == "object"
        && v.get("description").is_none_or(|v| v.is_string())
        && v.get("annotations").is_none_or(|v| v.is_object())
}

impl Manifest {
    fn load(path: &Path, indexed: bool) -> Result<Self> {
        let data = limited(regular(path)?, MAX_CATALOG)?;
        Self::load_bytes(&data, indexed)
    }

    fn load_bytes(bytes: &[u8], indexed: bool) -> Result<Self> {
        let manifest = Self::decode(bytes)?;
        manifest.check(indexed)?;
        Ok(manifest)
    }

    fn decode(bytes: &[u8]) -> Result<Self> {
        let bytes = crate::without_bom(bytes);
        crate::document::check_complexity(bytes).map_err(|e| {
            if e.code == "limit" {
                Error::limit("Manifest is too complex. Reduce the catalog")
            } else {
                config_error("Invalid manifest JSON")
            }
        })?;
        serde_json::from_slice(bytes).map_err(|e| {
            config_error(&format!(
                "Invalid manifest near line {}, column {}",
                e.line(),
                e.column()
            ))
        })
    }

    fn check(&self, indexed: bool) -> Result<()> {
        if !(1..=8).contains(&self.max_live) {
            return Err(config_error("Use a whole number from 1 to 8 for max_live"));
        }
        if self.version != 1 || !(1..=16).contains(&self.servers.len()) {
            return Err(config_error(
                "Use version 1 with 1 to 16 configured servers",
            ));
        }
        let mut total = 0;
        let mut extras_total = 0;
        for (alias, s) in &self.servers {
            s.validate(alias, indexed)?;
            total += s.allow.len() + s.actions.len();
            extras_total += s.offered.len();
        }
        if total > MAX_TOOLS {
            return Err(config_error("A catalog may include up to 128 tools"));
        }
        if extras_total > MAX_EXTRAS {
            return Err(config_error(
                "A catalog may include up to 128 prompts, resources and templates",
            ));
        }
        self.check_extras()
    }

    fn check_extras(&self) -> Result<()> {
        let servers: Vec<_> = self.servers.iter().collect();
        for (i, (left_alias, left)) in servers.iter().enumerate() {
            for (right_alias, right) in &servers[i + 1..] {
                if let Some(address) = left.offered.clash(&right.offered) {
                    return Err(config_error(&format!(
                        "Servers {left_alias} and {right_alias} claim the same address: {address}"
                    )));
                }
            }
        }
        Ok(())
    }
}

/// Starts one server and stores its lists. `budget` covers a whole catalog.
fn index_server(
    alias: &str,
    server: &Server,
    root: &Path,
    overlay: &hidden::Overlay,
    budget: &mut SchemaBudget,
) -> Result<Server> {
    let with_alias = |mut e: Error| {
        e.message = format!("{alias}: {}", e.message);
        e
    };
    let mut s = server.clone();
    let client =
        Client::start_with(Arc::new(s.clone()), root, None, overlay).map_err(with_alias)?;
    let mut snapshot = client
        .request(Request::List)
        .into_result()
        .map_err(with_alias)?;
    budget.add(&snapshot)?;
    s.tools = serde_json::from_value(snapshot["tools"].take())
        .map_err(|_| config_error("Invalid tool catalog"))?;
    s.actions = serde_json::from_value(snapshot["actions"].take())
        .map_err(|_| config_error("Invalid action catalog"))?;
    s.offered = extras::Extras::from_lists(alias, snapshot["offered"].take())?;
    s.validate(alias, true)?;
    Ok(s)
}

/// Checks a whole catalog with the same rules `Manifest::load` uses.
fn check_catalog(servers: &BTreeMap<String, Server>) -> Result<()> {
    let manifest = Manifest {
        version: 1,
        max_live: 1,
        servers: servers.clone(),
    };
    manifest.check(true)
}

fn check_replace_target_kind(dest: &Path) -> Result<bool> {
    match std::fs::symlink_metadata(dest) {
        Ok(meta) if !meta.is_file() || crate::workspace::is_link(&meta) => Err(Error::denied(
            "Refusing to replace a non-regular file or link",
        )),
        Ok(meta) if meta.permissions().readonly() => {
            Err(Error::denied("Refusing to replace a read-only file"))
        }
        Ok(_) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e.into()),
    }
}

fn check_replace_existing_catalog(dest: &Path) -> Result<()> {
    let file = regular(dest)?;
    limited(file, MAX_CATALOG)
        .and_then(|bytes| Manifest::load_bytes(&bytes, true))
        .map(|_| ())
        .map_err(|error| match error.code {
            "catalog" | "limit" => Error::denied(
                "Refusing to replace a file that is not an indexed Bloody Tools catalog",
            ),
            _ => error,
        })
}

fn retry_replace(error: &Error) -> bool {
    // Windows sharing, lock and remove-replaced failures map to conflict.
    error.code == "conflict"
        || (error.code == "denied" && error.io_kind == Some(std::io::ErrorKind::PermissionDenied))
}

pub(crate) fn index(source: &Path, dest: &Path, root: &Path, replace: bool) -> Result<usize> {
    let replacing = replace && check_replace_target_kind(dest)?;
    if replacing {
        if same_file::is_same_file(source, dest).unwrap_or(false) {
            return Err(Error::new(
                "conflict",
                "Choose a catalog output path different from the source manifest",
            ));
        }
        check_replace_existing_catalog(dest)?;
    } else if !replace && dest.try_exists()? {
        return Err(Error::new(
            "conflict",
            "Choose a new output path for the catalog",
        ));
    }
    let mut manifest = Manifest::load(source, false)?;
    let mut count = 0;
    let mut extras_total = 0;
    let empty = hidden::Overlay::new();
    let mut budget = SchemaBudget::default();
    for (alias, s) in &mut manifest.servers {
        *s = index_server(alias, s, root, &empty, &mut budget)?;
        count += s.tools.len() + s.actions.len();
        extras_total += s.offered.len();
        if count > MAX_TOOLS {
            return Err(config_error(
                "A catalog may include up to 128 tools and actions",
            ));
        }
        if extras_total > MAX_EXTRAS {
            return Err(config_error(
                "A catalog may include up to 128 prompts, resources and templates",
            ));
        }
    }
    manifest.check_extras()?;
    let bytes = serde_json::to_vec(&manifest).map_err(|_| config_error("Cannot encode catalog"))?;
    if bytes.len() > MAX_CATALOG {
        return Err(config_error("Reduce the catalog to 512 KiB"));
    }
    crate::document::check_complexity(&bytes)
        .map_err(|_| Error::limit("Reduce catalog complexity"))?;
    if !replacing || !dest.try_exists()? {
        let parent = dest
            .parent()
            .filter(|d| !d.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let mut temp = tempfile::NamedTempFile::new_in(parent)?;
        temp.write_all(&bytes)?;
        temp.as_file().sync_all()?;
        temp.persist_noclobber(dest)
            .map_err(|e| Error::from(e.error))?;
        return Ok(count);
    }
    let mut retries = 20;
    loop {
        check_replace_target_kind(dest)?;
        match crate::change::replace_bytes(dest, &bytes) {
            Ok(()) => return Ok(count),
            Err(e) if cfg!(windows) && retries > 0 && retry_replace(&e) => {
                retries -= 1;
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            Err(e) => return Err(e),
        }
    }
}

fn plain_path(path: &Path) -> PathBuf {
    #[cfg(windows)]
    if let Some(rest) = path.to_str().and_then(|s| s.strip_prefix(r"\\?\"))
        && Path::new(rest).is_absolute()
    {
        return Path::new(rest).to_path_buf();
    }
    path.to_path_buf()
}

fn normalize_path(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

fn path_key(path: &Path) -> Vec<String> {
    path.components()
        .map(|part| {
            let text = part.as_os_str().to_string_lossy().into_owned();
            if cfg!(windows) {
                text.to_lowercase()
            } else {
                text
            }
        })
        .collect()
}

fn within(path: &Path, root: &Path) -> bool {
    let path = path_key(path);
    let root = path_key(root);
    path.len() >= root.len() && path[..root.len()] == root[..]
}

fn same_location(left: &Path, right: &Path) -> bool {
    path_key(left) == path_key(right)
}

fn push_components(pending: &mut VecDeque<OsString>, path: &Path) {
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => pending.push_back(OsString::from("..")),
            Component::Normal(name) => pending.push_back(name.to_os_string()),
            Component::RootDir | Component::Prefix(_) => {}
        }
    }
}

/// Walks an absolute path one component at a time, following one link per hop, and reports
/// whether any written or resolved location is inside the workspace root.
fn absolute_in_root(root: &Path, path: &Path) -> Result<bool> {
    let root = plain_path(root);
    let path = plain_path(path);
    if !path.is_absolute() {
        return absolute_in_root(&root, &std::env::current_dir()?.join(&path));
    }
    let mut current = PathBuf::new();
    let mut pending = VecDeque::new();
    for part in path.components() {
        match part {
            Component::Prefix(_) | Component::RootDir => current.push(part.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => pending.push_back(OsString::from("..")),
            Component::Normal(name) => pending.push_back(name.to_os_string()),
        }
    }
    let mut hops = 0usize;
    while let Some(segment) = pending.pop_front() {
        if segment == ".." {
            current.pop();
            if within(&plain_path(&current), &root) {
                return Ok(true);
            }
            continue;
        }
        if segment == "." {
            continue;
        }
        let candidate = current.join(&segment);
        if within(&plain_path(&candidate), &root)
            || same_file::is_same_file(&root, &candidate).unwrap_or(false)
        {
            return Ok(true);
        }
        match std::fs::symlink_metadata(&candidate) {
            Ok(meta) if crate::workspace::is_link(&meta) => {
                hops += 1;
                if hops > 64 {
                    return Ok(true);
                }
                let target = std::fs::read_link(&candidate).map_err(|error| {
                    Error::new(
                        "unchecked",
                        format!("Cannot read the link at {}: {error}", candidate.display()),
                    )
                })?;
                if target.is_absolute() {
                    let target = plain_path(&target);
                    if within(&target, &root) {
                        return Ok(true);
                    }
                    let mut rest = VecDeque::new();
                    push_components(&mut rest, &target);
                    rest.extend(pending);
                    pending = rest;
                    current = PathBuf::new();
                    for part in target.components() {
                        if matches!(part, Component::Prefix(_) | Component::RootDir) {
                            current.push(part.as_os_str());
                        } else {
                            break;
                        }
                    }
                } else if part_starts_root(&target) {
                    return Ok(true);
                } else {
                    let mut rest = VecDeque::new();
                    push_components(&mut rest, &target);
                    rest.extend(pending);
                    pending = rest;
                }
            }
            _ => {
                current = candidate;
            }
        }
    }
    Ok(within(&plain_path(&current), &root))
}

fn part_starts_root(path: &Path) -> bool {
    matches!(
        path.components().next(),
        Some(Component::Prefix(_) | Component::RootDir)
    )
}

/// Reports whether a path points into the workspace by any spelling: written text,
/// collapsed `..`, linked components, canonical form, or file identity of existing ancestors.
fn path_in_root(root: &Path, path: &Path) -> Result<bool> {
    let root = plain_path(root);
    let raw = plain_path(path);
    if !raw.is_absolute() {
        return path_in_root(&root, &std::env::current_dir()?.join(&raw));
    }
    #[cfg(windows)]
    if raw.to_string_lossy().starts_with(r"\\.\") {
        return Err(Error::new("unchecked", "Device paths cannot be checked"));
    }
    let collapsed = normalize_path(&raw);
    if within(&collapsed, &root)
        || absolute_in_root(&root, &raw)?
        || absolute_in_root(&root, &collapsed)?
    {
        return Ok(true);
    }
    for candidate in [&raw, &collapsed] {
        let mut found = candidate.as_path();
        while !(found.exists() || found.symlink_metadata().is_ok()) {
            match found.parent() {
                Some(parent) if parent != found => found = parent,
                _ => break,
            }
        }
        if !(found.exists() || found.symlink_metadata().is_ok()) {
            continue;
        }
        if within(&plain_path(found), &root) {
            return Ok(true);
        }
        for ancestor in found.ancestors() {
            if same_file::is_same_file(&root, ancestor).unwrap_or(false) {
                return Ok(true);
            }
        }
        if let Ok(canonical) = found.canonicalize() {
            let canonical = plain_path(&canonical);
            if within(&canonical, &root) {
                return Ok(true);
            }
            for ancestor in canonical.ancestors() {
                if same_file::is_same_file(&root, ancestor).unwrap_or(false) {
                    return Ok(true);
                }
            }
        }
    }
    Ok(false)
}

fn file_url_path(value: &str) -> Option<PathBuf> {
    if !value
        .get(..5)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("file:"))
    {
        return None;
    }
    let rest = value[5..].strip_prefix("//").unwrap_or(&value[5..]);
    let mut bytes = Vec::with_capacity(rest.len());
    let mut chars = rest.bytes();
    while let Some(byte) = chars.next() {
        if byte == b'%' {
            let hi = (chars.next()? as char).to_digit(16)? as u8;
            let lo = (chars.next()? as char).to_digit(16)? as u8;
            bytes.push((hi << 4) | lo);
        } else {
            bytes.push(byte);
        }
    }
    let text = String::from_utf8(bytes).ok()?;
    #[cfg(windows)]
    let text = if let Some(stripped) = text.strip_prefix('/')
        && stripped.as_bytes().get(1) == Some(&b':')
    {
        stripped.to_owned()
    } else {
        text
    };
    if !Path::new(&text).is_absolute() {
        return None;
    }
    Some(PathBuf::from(text))
}

fn arg_denied(what: &str) -> Error {
    Error::denied(format!(
        "{what} points into the workspace. Keep it outside, or start the session with --trust-workspace-programs."
    ))
}

fn arg_ambiguous(what: &str) -> Error {
    Error::denied(format!(
        "{what} uses a drive- or root-relative path. Use an absolute path outside the workspace, or start the session with --trust-workspace-programs."
    ))
}

fn arg_unchecked(what: &str, error: &Error) -> Error {
    Error::denied(format!(
        "{what} cannot be checked: {}. Use an absolute path outside the workspace, or start the session with --trust-workspace-programs.",
        error.message
    ))
}

fn outside_denied(what: &str, flag: &str) -> Error {
    Error::denied(format!(
        "{what} is inside the workspace. Keep it outside, or start the session with {flag}."
    ))
}

fn check_outside(root: &Path, path: &Path, what: &str, flag: &str) -> Result<()> {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()?.join(path)
    };
    if path_in_root(root, &absolute).map_err(|error| {
        Error::denied(format!(
            "{what} cannot be checked: {}. Keep it outside the workspace, or start the session with {flag}.",
            error.message
        ))
    })? {
        return Err(outside_denied(what, flag));
    }
    let canonical = path.canonicalize().map_err(|error| {
        Error::denied(format!(
            "{what} cannot be resolved: {error}. Check the path, or start the session with {flag}."
        ))
    })?;
    if within(&plain_path(&canonical), root) {
        return Err(outside_denied(what, flag));
    }
    Ok(())
}

fn check_absolute_arg(root: &Path, path: &Path, what: &str) -> Result<()> {
    if path_in_root(root, path).map_err(|error| arg_unchecked(what, &error))? {
        return Err(arg_denied(what));
    }
    Ok(())
}

fn has_stem_entry(parent: &Path, name: &str) -> bool {
    let Ok(entries) = std::fs::read_dir(parent) else {
        return false;
    };
    let target = if cfg!(windows) {
        name.to_lowercase()
    } else {
        name.to_owned()
    };
    for entry in entries.flatten() {
        let text = entry.file_name().to_string_lossy().into_owned();
        let text = if cfg!(windows) {
            text.to_lowercase()
        } else {
            text
        };
        if text.len() > target.len()
            && text.starts_with(&target)
            && text.as_bytes()[target.len()] == b'.'
        {
            return true;
        }
    }
    false
}

fn check_arg(root: &Path, cwd: Option<&Path>, value: &str, what: &str) -> Result<()> {
    let mut candidates: Vec<&str> = Vec::new();
    if !value.starts_with('-') {
        candidates.push(value);
    }
    let mut rest = value;
    while let Some((_, rhs)) = rest.split_once('=') {
        candidates.push(rhs);
        rest = rhs;
    }
    for candidate in candidates {
        check_one_arg(root, cwd, candidate, what)?;
    }
    Ok(())
}

fn check_one_arg(root: &Path, cwd: Option<&Path>, value: &str, what: &str) -> Result<()> {
    if value.is_empty() || value.starts_with('-') {
        return Ok(());
    }
    if value
        .get(..5)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("file:"))
    {
        let Some(path) = file_url_path(value) else {
            return Err(arg_denied(what));
        };
        return check_absolute_arg(root, &path, what);
    }
    let path = Path::new(value);
    if path.is_absolute() {
        return check_absolute_arg(root, path, what);
    }
    if path.has_root() || matches!(path.components().next(), Some(Component::Prefix(_))) {
        return Err(arg_ambiguous(what));
    }
    if let Some(cwd) = cwd {
        let joined = cwd.join(path);
        if path_in_root(root, &joined).map_err(|error| arg_unchecked(what, &error))? {
            return Err(arg_denied(what));
        }
        return Ok(());
    }
    if matches!(path.components().next(), Some(Component::CurDir)) {
        return Err(arg_denied(what));
    }
    let mut seen_normal = false;
    for part in path.components() {
        match part {
            Component::Normal(_) => seen_normal = true,
            Component::ParentDir if seen_normal => return Err(arg_denied(what)),
            _ => {}
        }
    }
    let resolved = root.join(path);
    let normalized = normalize_path(&plain_path(&resolved));
    if within(&normalized, root) {
        let stem = path
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| has_stem_entry(normalized.parent().unwrap_or(root), name));
        if resolved.exists()
            || resolved.symlink_metadata().is_ok()
            || normalized.exists()
            || normalized.symlink_metadata().is_ok()
            || stem
            || normalized
                .ancestors()
                .skip(1)
                .take_while(|p| !same_location(p, root))
                .any(|p| p.exists() || p.symlink_metadata().is_ok())
        {
            return Err(arg_denied(what));
        }
        return Ok(());
    }
    if path_in_root(root, &normalized).map_err(|error| arg_unchecked(what, &error))? {
        return Err(arg_denied(what));
    }
    Ok(())
}

pub(crate) fn check_catalog_root(root: &Path, catalog: &Path) -> Result<()> {
    let root = plain_path(root);
    let absolute = if catalog.is_absolute() {
        catalog.to_path_buf()
    } else {
        std::env::current_dir()?.join(catalog)
    };
    if path_in_root(&root, &absolute).map_err(|error| {
        Error::denied(format!(
            "The catalog {} cannot be checked: {}. Keep it outside the workspace, or start the session with --trust-workspace-programs.",
            catalog.display(),
            error.message
        ))
    })? {
        return Err(Error::denied(format!(
            "The catalog {} is inside the workspace. Keep it outside, or start the session with --trust-workspace-programs.",
            catalog.display()
        )));
    }
    Ok(())
}
pub(crate) fn check_server_roots(
    root: &Path,
    alias: &str,
    server: &Server,
    require_cwd: bool,
) -> Result<()> {
    let root = plain_path(root);
    let what = |item: &str| format!("Server {alias}: {item}");
    check_outside(
        &root,
        &server.command,
        &what("program"),
        "--trust-workspace-programs",
    )?;
    if let Some(cache) = &server.node_compile_cache {
        check_outside(
            &root,
            cache,
            &what("Node compile cache"),
            "--trust-workspace-programs",
        )?;
    }
    let cwd = match server.cwd.as_deref() {
        Some(cwd) => {
            check_outside(
                &root,
                cwd,
                &what("working directory"),
                "--trust-workspace-programs",
            )?;
            Some(plain_path(cwd))
        }
        None if require_cwd => {
            return Err(Error::denied(format!(
                "Server {alias}: set an explicit working directory outside the workspace, or start the session with --trust-workspace-programs."
            )));
        }
        None => None,
    };
    for value in &server.args {
        check_arg(&root, cwd.as_deref(), value, &what("argument"))?;
    }
    Ok(())
}

#[derive(PartialEq, Eq)]
struct FileStamp {
    len: u64,
    modified: Option<SystemTime>,
    #[cfg(unix)]
    identity: (u64, u64),
    #[cfg(windows)]
    identity: (u64, u64, u64),
}

impl FileStamp {
    fn new(meta: &std::fs::Metadata) -> Self {
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt;
        #[cfg(windows)]
        use std::os::windows::fs::MetadataExt;
        Self {
            len: meta.len(),
            modified: meta.modified().ok(),
            #[cfg(unix)]
            identity: (meta.dev(), meta.ino()),
            #[cfg(windows)]
            identity: (
                meta.creation_time(),
                meta.last_write_time(),
                meta.file_size(),
            ),
        }
    }
}

struct HotSwap {
    active_digest: [u8; 32],
    rejected_digest: Option<[u8; 32]>,
    last_error: Option<(&'static str, Option<[u8; 32]>)>,
    last_stamp: Option<FileStamp>,
    last_stamp_valid: bool,
    backoff_until: Option<Instant>,
    transient_streak: u8,
    generation: u64,
    removed_tools: BTreeMap<String, u64>,
    changed_tools: BTreeSet<String>,
}

pub(crate) enum PreflightError {
    Removed(u64),
    SchemaMismatch {
        generation: u64,
        message: String,
        current_schema: Option<Value>,
    },
}

#[derive(Default)]
pub(crate) struct Backends {
    servers: BTreeMap<String, Arc<Server>>,
    max_live: usize,
    live: RefCell<Vec<(String, Client)>>,
    policy: Option<(PathBuf, bool)>,
    hot_swap: Option<Box<HotSwap>>,
}

impl Drop for Backends {
    fn drop(&mut self) {
        // Close all inputs before any Client waits for its exit grace period.
        for (_, client) in self.live.get_mut() {
            client.shutdown();
        }
    }
}

impl Backends {
    pub fn disconnect_if_exclusive(&self) {
        if self.max_live == 1 {
            self.live.borrow_mut().clear();
        }
    }

    pub fn check_launch_roots(
        &mut self,
        root: &Path,
        catalog: &Path,
        require_cwd: bool,
    ) -> Result<()> {
        check_catalog_root(root, catalog)?;
        // Hot-swap pins the complete startup alias set. Never start it with a
        // filtered subset that could silently change the pin.
        if require_cwd || self.hot_swap.is_some() {
            for (alias, server) in &self.servers {
                check_server_roots(root, alias, server, require_cwd)?;
            }
            self.policy = Some((root.to_path_buf(), require_cwd));
            return Ok(());
        }
        let mut invalid = Vec::new();
        for (alias, server) in &self.servers {
            if let Err(error) = check_server_roots(root, alias, server, false) {
                eprintln!("bloody-tools: {}", error.message);
                invalid.push(alias.clone());
            }
        }
        for alias in invalid {
            self.servers.remove(&alias);
        }
        self.policy = Some((root.to_path_buf(), false));
        Ok(())
    }
    pub fn load(path: Option<&Path>, hot_swap: bool) -> Result<Self> {
        let Some(path) = path else {
            return Ok(Self::default());
        };
        let file = regular(path)?;
        let last_stamp = hot_swap
            .then(|| file.metadata().map(|m| FileStamp::new(&m)))
            .transpose()?;
        let bytes = limited(file, MAX_CATALOG)?;
        let manifest = Manifest::load_bytes(&bytes, true)?;
        Ok(Self {
            servers: manifest
                .servers
                .into_iter()
                .map(|(alias, config)| (alias, Arc::new(config)))
                .collect(),
            max_live: manifest.max_live,
            live: RefCell::default(),
            policy: None,
            hot_swap: hot_swap.then(|| {
                Box::new(HotSwap {
                    active_digest: Sha256::digest(&bytes).into(),
                    rejected_digest: None,
                    last_error: None,
                    last_stamp,
                    last_stamp_valid: true,
                    backoff_until: None,
                    transient_streak: 0,
                    generation: 1,
                    removed_tools: BTreeMap::new(),
                    changed_tools: BTreeSet::new(),
                })
            }),
        })
    }

    pub fn poll_catalog(&mut self, path: &Path, force_hash: bool) -> Option<Manifest> {
        let watch = self.hot_swap.as_mut()?;
        if force_hash {
            watch.last_stamp = None;
        } else {
            let stamp = path
                .symlink_metadata()
                .ok()
                .filter(|m| m.is_file() && !crate::workspace::is_link(m))
                .map(|m| FileStamp::new(&m));
            if stamp == watch.last_stamp
                && ((stamp.is_some() && watch.last_stamp_valid)
                    || watch
                        .backoff_until
                        .is_some_and(|until| Instant::now() < until))
            {
                return None;
            }
            watch.last_stamp = stamp;
        }
        watch.backoff_until = None;
        watch.last_stamp_valid = false;
        let mut digest = None;
        let mut read = || -> Result<Option<Manifest>> {
            if let Some((root, _)) = &self.policy {
                check_catalog_root(root, path)?;
            }
            let file = regular(path)?;
            // Bind the stamp to the same file as the bytes, even across a rename.
            watch.last_stamp = Some(FileStamp::new(&file.metadata()?));
            let bytes = limited(file, MAX_CATALOG)?;
            let hash = Sha256::digest(&bytes).into();
            if watch.active_digest == hash {
                watch.rejected_digest = None;
                watch.last_error = None;
                return Ok(None);
            }
            if watch.rejected_digest == Some(hash) {
                return Ok(None);
            }
            digest = Some(hash);
            let manifest = Manifest::decode(&bytes)?;
            // Check pins first so even removing the last server or changing
            // interdependent fields identifies the setting that needs a restart.
            for (alias, server) in &manifest.servers {
                if !valid_name(alias) {
                    return Err(config_error("Invalid server alias"));
                }
                let Some(pinned) = self.servers.get(alias) else {
                    return Err(config_error(&format!(
                        "Server {alias} was added. Restart the session to add or remove servers"
                    )));
                };
                if let Some(field) = pinned.launch_mismatch(server) {
                    let reason = match field {
                        "node_bundle_sha256" => "removed pinned node_bundle_sha256".to_owned(),
                        "extras" => "changed offered prompts or resources".to_owned(),
                        _ => format!("changed pinned {field}"),
                    };
                    return Err(config_error(&format!(
                        "Server {alias} {reason}. Restart the session"
                    )));
                }
            }
            if let Some(alias) = self
                .servers
                .keys()
                .find(|a| !manifest.servers.contains_key(*a))
            {
                return Err(config_error(&format!(
                    "Server {alias} was removed. Restart the session to add or remove servers"
                )));
            }
            manifest.check(true)?;
            if let Some((root, require_cwd)) = &self.policy {
                for (alias, server) in &manifest.servers {
                    check_server_roots(root, alias, server, *require_cwd)?;
                }
            }
            watch.active_digest = hash;
            watch.rejected_digest = None;
            watch.last_error = None;
            let changed = manifest.max_live != self.max_live
                || manifest
                    .servers
                    .iter()
                    .any(|(alias, server)| self.servers[alias].as_ref() != server);
            Ok(changed.then_some(manifest))
        };
        match read() {
            Ok(candidate) => {
                watch.transient_streak = 0;
                watch.last_stamp_valid = true;
                candidate
            }
            Err(error) => {
                // Only remember deterministic failures. Path checks and the
                // compile cache directory can recover without a byte change.
                watch.rejected_digest = digest.filter(|_| {
                    error.code == "limit"
                        || error.code == "catalog"
                            && self
                                .servers
                                .values()
                                .all(|s| s.node_compile_cache.is_none())
                });
                watch.last_stamp_valid = watch.rejected_digest.is_some() || error.code == "limit";
                let transient = matches!(error.code, "not_found" | "conflict" | "io")
                    || error.io_kind == Some(std::io::ErrorKind::PermissionDenied);
                watch.transient_streak = if transient {
                    watch.transient_streak.saturating_add(1)
                } else {
                    0
                };
                let key = (error.code, digest);
                if !watch.last_stamp_valid
                    && (watch.last_error == Some(key) || watch.transient_streak >= 2)
                {
                    watch.backoff_until = Some(Instant::now() + Duration::from_secs(1));
                }
                if watch.transient_streak != 1 && watch.last_error != Some(key) {
                    let _ = writeln!(
                        std::io::stderr(),
                        "bloody-tools: catalog reload rejected: {}",
                        error.message
                    );
                    watch.last_error = Some(key);
                }
                None
            }
        }
    }

    pub fn reload_catalog(&mut self, manifest: Manifest) {
        let live = self.live.get_mut();
        let mut retiring = live
            .extract_if(.., |(alias, _)| {
                self.servers[alias].as_ref() != &manifest.servers[alias]
            })
            .collect::<Vec<_>>();
        if manifest.max_live < self.max_live {
            retiring.extend(live.extract_if(.., |(_, client)| !client.running()));
        }
        retiring.extend(live.drain(..live.len().saturating_sub(manifest.max_live)));
        for (_, client) in &mut retiring {
            client.shutdown();
        }
        self.max_live = manifest.max_live;
        let watch = self.hot_swap.as_mut().expect("hot-swap session");
        let mut changed_tools = BTreeSet::new();
        for (alias, server) in manifest.servers {
            let slot = self.servers.get_mut(&alias).expect("pinned server");
            for (previous, incoming) in [
                (&slot.tools, &server.tools),
                (&slot.actions, &server.actions),
            ] {
                for (name, schema) in incoming {
                    let public_name = format!("{alias}__{name}");
                    if previous.get(name) != Some(schema)
                        || watch.changed_tools.contains(&public_name)
                    {
                        changed_tools.insert(public_name);
                    }
                }
            }
            if slot.as_ref() != &server {
                *slot = Arc::new(server);
            }
        }
        watch.changed_tools = changed_tools;
        watch.generation += 1;
    }

    pub fn record_removed(&mut self, before: &[Value], after: &[Value]) {
        let watch = self.hot_swap.as_mut().expect("hot-swap session");
        let present: BTreeSet<_> = after.iter().filter_map(|t| t["name"].as_str()).collect();
        watch
            .removed_tools
            .retain(|name, _| !present.contains(name.as_str()));
        for name in before.iter().filter_map(|t| t["name"].as_str()) {
            if !present.contains(name) {
                watch.removed_tools.insert(name.into(), watch.generation);
            }
        }
        while watch.removed_tools.len() > 256 {
            let (oldest, _) = watch
                .removed_tools
                .iter()
                .min_by_key(|(_, generation)| *generation)
                .unwrap();
            watch.removed_tools.remove(&oldest.clone());
        }
    }

    pub fn preflight(
        &self,
        name: &str,
        args: &Map<String, Value>,
        full: bool,
    ) -> std::result::Result<(), PreflightError> {
        let Some(watch) = &self.hot_swap else {
            return Ok(());
        };
        if let Some(generation) = watch.removed_tools.get(name) {
            return Err(PreflightError::Removed(*generation));
        }
        if !watch.changed_tools.contains(name) {
            return Ok(());
        }
        let Some((alias, tool)) = name.split_once("__") else {
            return Ok(());
        };
        let Some(server) = self.servers.get(alias) else {
            return Ok(());
        };
        let result = if let Some(schema) = server.tools.get(tool) {
            schema.validate_arguments(args)
        } else if full && let Some(action) = server.actions.get(tool) {
            let wrapper = Schema::from(self.describe(name).expect("indexed Gateway action"));
            wrapper.validate_arguments(args).and_then(|()| {
                // A combinator in the action schema defers the property's type
                // check. The Gateway envelope still requires an args object.
                let inner = args
                    .get("args")
                    .and_then(Value::as_object)
                    .ok_or_else(|| "Gateway args must be an object".to_owned())?;
                action.validate_arguments(inner)
            })
        } else {
            return Ok(());
        };
        result.map_err(|message| {
            let schema = self.describe(name).expect("indexed tool")["inputSchema"].take();
            PreflightError::SchemaMismatch {
                generation: watch.generation,
                message,
                current_schema: (encoded_len(&schema) <= 16 * 1024).then_some(schema),
            }
        })
    }
    fn entries(&self) -> impl Iterator<Item = (String, &Schema)> {
        self.servers.iter().flat_map(|(alias, server)| {
            server
                .tools
                .iter()
                .map(move |(name, t)| (format!("{alias}__{name}"), t))
        })
    }

    fn public_tool(name: String, tool: &Schema) -> Value {
        let mut out = tool.value();
        out["name"] = name.into();
        if out.get("annotations").is_none() {
            out["annotations"] =
                json!({"readOnlyHint":false,"destructiveHint":true,"openWorldHint":true});
        }
        out
    }

    pub fn tools(&self) -> impl Iterator<Item = Value> + '_ {
        self.entries()
            .map(|(name, tool)| Self::public_tool(name, tool))
    }

    pub fn action_tools(&self) -> impl Iterator<Item = Value> + '_ {
        self.servers.iter().flat_map(move |(alias, server)| {
            server.actions.keys().map(move |id| {
                let name = format!("{alias}__{id}");
                let mut info = self.describe(&name).expect("indexed gateway action");
                let read = info["risk"] == "read-only";
                let mut tool = json!({
                    "name":name,
                    "description":info["description"],
                    "annotations":{"readOnlyHint":read,"destructiveHint":!read,"openWorldHint":true}
                });
                tool["inputSchema"] = info["inputSchema"].take();
                tool
            })
        })
    }
    pub fn has(&self, name: &str) -> bool {
        self.has_mcp(name) || self.action(name).is_some()
    }
    pub fn has_mcp(&self, name: &str) -> bool {
        name.split_once("__").is_some_and(|(alias, tool)| {
            self.servers
                .get(alias)
                .is_some_and(|s| s.tools.contains_key(tool))
        })
    }
    fn action(&self, name: &str) -> Option<&Schema> {
        let (alias, id) = name.split_once("__")?;
        self.servers.get(alias)?.actions.get(id)
    }
    pub fn describe(&self, name: &str) -> Option<Value> {
        if let Some(action) = self.action(name) {
            let action = action.value();
            return Some(
                json!({"name":name,"description":action["summary"],"risk":action["risk"],
               "cached":true,"via":name,"requiresPermissions":action["requiresPermissions"],
               "arguments":{"reason":"Explain this action","args":{}},
               "inputSchema":{"type":"object","required":["reason","args"],"properties":{"reason":{"type":"string"},"args":action["inputSchema"]},"additionalProperties":false}}),
            );
        }
        let (alias, tool) = name.split_once("__")?;
        let schema = self.servers.get(alias)?.tools.get(tool)?;
        Some(Self::public_tool(name.into(), schema))
    }
    pub fn compact_help(&self, name: &str) -> Option<Value> {
        let mut info = self.describe(name)?;
        if self.action(name).is_some() {
            let (alias, id) = name.split_once("__")?;
            info["via"] = format!("{alias}__tool_call").into();
            info["arguments"]["toolId"] = id.into();
            info["inputSchema"]["required"] = json!(["toolId", "reason", "args"]);
            info["inputSchema"]["properties"]["toolId"] = json!({"type":"string","enum":[id]});
        }
        Some(info)
    }
    pub fn index_tools(&self, index: &mut crate::discovery::Index) {
        for (name, schema) in self.entries() {
            let about = schema.text("description").unwrap_or("");
            let short = &about[..about.floor_char_boundary(220.min(about.len()))];
            index.add(
                json!({"name":name,"description":short}),
                about,
                schema.parameters(),
                &[],
                "",
            );
        }
        for (alias, server) in &self.servers {
            for (id, schema) in &server.actions {
                let summary = schema.text("summary").unwrap_or("");
                let risk = schema.text("risk").unwrap_or("unknown");
                let row = json!({"name":format!("{alias}__{id}"),"description":format!("[{risk}] {summary}"),"via":format!("{alias}__tool_call"),"toolId":id});
                index.add(row, summary, schema.parameters(), &[], "");
            }
        }
    }
    pub fn call(&self, root: &Path, name: &str, mut args: Map<String, Value>) -> Result<Value> {
        let (alias, tool) = name
            .split_once("__")
            .filter(|_| self.has(name))
            .ok_or_else(|| Error::new("unknown_tool", "Unknown or disabled backend tool"))?;
        let server = &self.servers[alias];
        let tool = if self.action(name).is_some() {
            if args
                .keys()
                .any(|k| !matches!(k.as_str(), "reason" | "args"))
                || !args.get("args").is_some_and(Value::is_object)
            {
                return Err(Error::invalid(
                    "Gateway actions take reason and args. Use help for the schema",
                ));
            }
            args.insert("toolId".into(), tool.into());
            "tool_call"
        } else {
            tool
        };
        if server.server_name == "t3-tool-gateway"
            && tool == "tool_call"
            && (!args
                .get("reason")
                .and_then(Value::as_str)
                .is_some_and(|s| !s.trim().is_empty() && !s.contains(['\r', '\n']))
                || !args
                    .get("toolId")
                    .and_then(Value::as_str)
                    .is_some_and(|s| !s.is_empty()))
        {
            return Err(Error::invalid(
                "Provide toolId and a one-line reason for the Gateway",
            ));
        }
        self.deliver(root, alias, Request::Call(tool.into(), args))
    }

    fn deliver(&self, root: &Path, alias: &str, request: Request) -> Result<Value> {
        let server = &self.servers[alias];
        if let Some((policy_root, require_cwd)) = &self.policy {
            check_server_roots(policy_root, alias, server, *require_cwd)?;
        }
        let mut live = self.live.borrow_mut();
        let (request, previous) = if let Some(i) = live.iter().position(|(name, _)| name == alias) {
            let entry = live.remove(i);
            match entry.1.request(request) {
                Delivery::Delivered(value) => {
                    if value.is_ok() {
                        live.push(entry);
                    }
                    return value;
                }
                Delivery::Undelivered(original) => (original, Some(entry.1)),
            }
        } else {
            let previous = (live.len() == self.max_live).then(|| {
                let slot = live
                    .iter()
                    .position(|(_, client)| !client.running())
                    .unwrap_or(0);
                live.remove(slot).1
            });
            (request, previous)
        };
        let client = Client::start(Arc::clone(server), root, previous)?;
        let outcome = client.request(request).into_result();
        if outcome.is_ok() && server.idle_ms > 0 {
            live.push((alias.into(), client));
        }
        outcome
    }

    pub fn offers_prompts(&self) -> bool {
        self.servers
            .values()
            .any(|server| !server.offered.prompts.is_empty())
    }

    pub fn offers_resources(&self) -> bool {
        self.servers.values().any(|server| {
            !server.offered.resources.is_empty() || !server.offered.templates.is_empty()
        })
    }

    pub fn prompts(&self) -> impl Iterator<Item = Value> + '_ {
        self.servers.iter().flat_map(|(alias, server)| {
            server.offered.prompts.iter().map(move |(name, prompt)| {
                let mut out = prompt.value();
                out["name"] = format!("{alias}__{name}").into();
                out
            })
        })
    }

    pub fn resources(&self) -> impl Iterator<Item = Value> + '_ {
        self.servers
            .values()
            .flat_map(|server| server.offered.resources.values().map(Schema::value))
    }

    pub fn templates(&self) -> impl Iterator<Item = Value> + '_ {
        self.servers
            .values()
            .flat_map(|server| server.offered.templates.values().map(Schema::value))
    }

    pub fn prompt(&self, root: &Path, name: &str, args: Map<String, Value>) -> Result<Value> {
        let (alias, prompt) = name
            .split_once("__")
            .filter(|(alias, prompt)| {
                self.servers
                    .get(*alias)
                    .is_some_and(|server| server.offered.prompts.contains_key(*prompt))
            })
            .ok_or_else(|| Error::new("unknown_prompt", "Unknown prompt"))?;
        self.deliver(root, alias, Request::Prompt(prompt.to_owned(), args))
    }

    pub fn read(&self, root: &Path, uri: &str) -> Result<Value> {
        let alias = self
            .servers
            .iter()
            .filter_map(|(alias, server)| {
                server
                    .offered
                    .owns(uri)
                    .map(|score| (alias.as_str(), score))
            })
            .max_by_key(|&(_, score)| score)
            .map(|(alias, _)| alias)
            .ok_or_else(|| Error::new("not_found", "Resource not found"))?;
        self.deliver(root, alias, Request::Read(uri.to_owned()))
    }
}

pub(crate) fn as_rpc(result: Value) -> Value {
    let mut response = if result["isError"] == true {
        json!({"ok":false,"error":{"code":"backend_error","message":"The backend returned a tool error"}})
    } else {
        json!({"ok":true,"truncated":false})
    };
    response["data"] = result;
    response
}

fn check_size(result: &Value) -> Result<()> {
    if encoded_len(result) > MAX_FRAME - 2048 {
        return Err(Error::limit("Backend response exceeds the frame budget"));
    }
    Ok(())
}

fn validate_response(result: &Value) -> Result<()> {
    if !result["content"].is_array() || result.get("isError").is_some_and(|x| !x.is_boolean()) {
        return Err(Error::new("backend", "Invalid MCP tool response"));
    }
    check_size(result)
}

fn validate_prompt(result: &Value) -> Result<()> {
    if !result["messages"].is_array() {
        return Err(Error::new("backend", "Invalid MCP prompt response"));
    }
    check_size(result)
}

fn validate_read(result: &Value) -> Result<()> {
    if !result["contents"].is_array() {
        return Err(Error::new("backend", "Invalid MCP resource response"));
    }
    check_size(result)
}
