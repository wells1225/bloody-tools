use crate::backends::PreflightError;
use crate::catalog::{self, Access, Args, TOOLS};
use crate::workspace::{Line, limited, line};
use crate::{Error, MAX_FRAME, Result, VERSION, Workspace, discovery::Index, execute};
use serde_json::{Map, Value, json};
use std::borrow::Cow;
use std::io::{self, BufRead, Write};
use std::path::Path;
use std::sync::mpsc;
use std::time::{Duration, Instant};

pub(crate) const VERSIONS: &[&str] = &["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];

fn id_ok(id: &Value) -> bool {
    id.is_i64() || id.is_u64() || id.as_str().is_some_and(|v| v.len() <= 128)
}

fn payload(value: Value) -> Result<Args> {
    match value {
        Value::Object(m) => Ok(Args(m)),
        _ => Err(Error::invalid("Expected an arguments object")),
    }
}

fn invoke(ws: &Workspace, mut v: Value) -> Result<Value> {
    let request = v
        .as_object_mut()
        .ok_or_else(|| Error::invalid("Expected an object with tool and args"))?;
    let name = request
        .remove("tool")
        .ok_or_else(|| Error::invalid("Missing tool"))?;
    let name = name
        .as_str()
        .ok_or_else(|| Error::invalid("Expected a tool name"))?;
    let args = payload(request.remove("args").unwrap_or_else(|| json!({})))?;
    if !request.is_empty() {
        return Err(Error::invalid("Expected only tool, args and optional id"));
    }
    if name == "help" {
        return discover(ws, &args, false).map(|v| crate::Reply::new(v).wire());
    }
    if ws.backends.has(name) {
        return ws
            .backends
            .call(&ws.root, name, args.0)
            .map(crate::backends::as_rpc);
    }
    let t = catalog::lookup(name)?;
    execute(ws, t, &args).map(|r| r.wire())
}

fn rpc(ws: &Workspace, mut value: Value) -> Value {
    let id = value.as_object_mut().and_then(|m| m.remove("id"));
    if id.as_ref().is_some_and(|id| !id_ok(id)) {
        return Error::invalid("id must be an integer or short string").wire();
    }
    let mut response = invoke(ws, value).unwrap_or_else(Error::wire);
    if let Some(id) = id {
        response["id"] = id
    }
    response
}

fn descriptor(name: &str, about: &str, input: Value, read_only: bool, open: bool) -> Value {
    json!({"name":name,"description":about,"inputSchema":input,
        "annotations":{"readOnlyHint":read_only,"destructiveHint":!read_only,"openWorldHint":open}})
}

fn advertised(ws: &Workspace, full: bool) -> Vec<Value> {
    let mut result = vec![];
    if !full {
        let read: Vec<_> = TOOLS
            .iter()
            .filter(|t| t.access == Access::Read)
            .map(|t| t.name)
            .collect();
        result.push(descriptor("bloody_tools_help",
            "List with {}, search by query, get one schema by name. For all read fields and examples use name=bloody_tools_run once.",
            json!({"type":"object","properties":{"name":{"type":"string"},"query":{"type":"string"}},"additionalProperties":false}),true,false));
        result.push(descriptor("bloody_tools_run",
            "Read-only. Skip file calls for arithmetic or questions about the supplied text alone. For changes use diff(left,right). Call separately listed bloody_tools_* format tools directly. \
             json takes pointer=\"/field\". For jsonl filter with where=\"/field\" and eq for text or equals_json=\"true\" for boolean true. Select with pointer OR count=true. \
             For line numbers use grep(path,pattern), literal unless regex=true. Add context=1 for neighbors or count=true for totals. \
             For text read(path) with tail=N, start/end or offset separately. ls one level, find recursive glob, stat file size, du tree, hash SHA-256, count lines/bytes. \
             Check truncated and skipped. Reread clipped or context_clipped lines. data.eof marks the end, data.complete the whole file.",
            json!({"type":"object","properties":{"tool":{"type":"string","enum":read},"args":{"type":"object"}},"required":["tool"],"additionalProperties":false}),true,false));
    }
    for t in TOOLS {
        if ws.check(t).is_err() || !full && t.access == Access::Read {
            continue;
        }
        result.push(descriptor(
            &format!("bloody_tools_{}", t.name),
            t.about,
            t.schema(),
            !matches!(
                t.access,
                Access::Change | Access::Browser | Access::Firecrawl
            ),
            matches!(t.access, Access::Git | Access::Browser | Access::Firecrawl),
        ));
    }
    result.extend(ws.backends.tools());
    if full {
        result.extend(ws.backends.action_tools())
    }
    result
}

fn discover(ws: &Workspace, a: &Args, compact_mcp: bool) -> Result<Value> {
    if a.0
        .iter()
        .any(|(k, v)| !matches!(k.as_str(), "name" | "query") || !v.is_string())
        || a.0.len() > 1
    {
        return Err(Error::invalid("Give either name or query, or omit both"));
    }
    if let Some(name) = a.get("name") {
        if compact_mcp && name == "bloody_tools_run" {
            let commands: Vec<_> = TOOLS
                .iter()
                .filter(|t| t.access == Access::Read && ws.check(t).is_ok())
                .map(|t| t.compact_guide())
                .collect();
            return Ok(json!({
                "via":"bloody_tools_run",
                "note":"Pass tool and args. Examples are args objects. Ask by command name for types. For read choose tail, start/end or offset. Omit numbers with tail or offset. Use grep for line numbers. With count=true omit context, pointer, limit and skip.",
                "commands":commands
            }));
        }
        let backend = if compact_mcp {
            ws.backends.compact_help(name)
        } else {
            ws.backends.describe(name)
        };
        if let Some(t) = backend {
            return Ok(t);
        }
        let t = catalog::lookup(name.strip_prefix("bloody_tools_").unwrap_or(name))?;
        ws.check(t)?;
        let target = if !compact_mcp {
            t.name.to_owned()
        } else if t.access == Access::Read {
            "bloody_tools_run".to_owned()
        } else {
            format!("bloody_tools_{}", t.name)
        };
        let mut detail =
            json!({"tool":t.name,"via":target,"description":t.about,"inputSchema":t.schema()});
        let sample = t.example();
        if compact_mcp && t.access != Access::Read {
            detail["arguments"] = sample;
        } else {
            let key = if compact_mcp { "arguments" } else { "request" };
            detail[key] = json!({"tool":t.name,"args":sample});
        }
        return Ok(detail);
    }
    let index = ws
        .discovery
        .get_or_init(|| Index::new(&ws.backends, |t| ws.check(t).is_ok(), false));
    let query = a.text("query").trim();
    let rows = index.search(query);
    Ok(if query.is_empty() {
        tool_list(rows)
    } else {
        crate::discovery::matches_json(rows)
    })
}

fn tool_list(items: Vec<Value>) -> Value {
    let mut list = json!({});
    list["tools"] = Value::Array(items);
    list
}

fn mcp_tool(ws: &Workspace, full: bool, name: &str, args: Args) -> Result<Value> {
    if !full && name == "bloody_tools_help" {
        return discover(ws, &args, true);
    }
    if !full && name == "bloody_tools_run" {
        let tool = catalog::lookup(args.text("tool"))?;
        if tool.access != Access::Read {
            return Err(Error::denied(
                "bloody_tools_run only accepts workspace reads",
            ));
        }
        return invoke(ws, Value::Object(args.0));
    }
    let native = name
        .strip_prefix("bloody_tools_")
        .ok_or_else(|| Error::new("unknown_tool", "Unknown MCP tool"))?;
    let t = catalog::lookup(native)?;
    if t.access == Access::Read && !full {
        return Err(Error::new(
            "unknown_tool",
            "Use bloody_tools_run for workspace reads",
        ));
    }
    execute(ws, t, &args).map(|r| r.wire())
}

fn fail(id: Value, code: i32, message: &str) -> Value {
    json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":message}})
}

fn success(id: Value, result: Value) -> Value {
    let mut response = json!({"jsonrpc":"2.0","id":id});
    response["result"] = result;
    response
}

#[derive(PartialEq)]
enum State {
    New,
    Initializing,
    Ready,
}

pub(crate) trait McpTools {
    fn name(&self) -> &'static str;
    fn list(&self, ws: &Workspace) -> Vec<Value>;
    fn call(&self, ws: &Workspace, name: &str, args: Args) -> Result<Value>;
}

pub(crate) struct BloodyTools {
    pub full: bool,
}

impl McpTools for BloodyTools {
    fn name(&self) -> &'static str {
        "bloody-tools"
    }

    fn list(&self, ws: &Workspace) -> Vec<Value> {
        advertised(ws, self.full)
    }

    fn call(&self, ws: &Workspace, name: &str, args: Args) -> Result<Value> {
        let refresh = if self.full {
            "Refresh with tools/list."
        } else {
            "Refresh with tools/list or bloody_tools_help."
        };
        match ws.backends.preflight(name, &args.0, self.full) {
            Ok(()) => {}
            Err(PreflightError::Removed(generation)) => {
                return Err(Error::new(
                    "unknown_tool",
                    format!("{name} was removed in catalog generation {generation}. {refresh}"),
                ));
            }
            Err(PreflightError::SchemaMismatch {
                generation,
                message,
                current_schema,
            }) => {
                let mut error = json!({"code":"schema_mismatch","generation":generation,"tool":name,
                    "message":format!("{message}. {refresh}")});
                if let Some(schema) = current_schema {
                    error["current_schema"] = schema;
                }
                return Ok(
                    json!({"content":[{"type":"text","text":error.to_string()}],"isError":true}),
                );
            }
        }
        if ws.backends.has_mcp(name) || self.full && ws.backends.has(name) {
            return ws.backends.call(&ws.root, name, args.0);
        }
        let mut value = mcp_tool(ws, self.full, name, args)?;
        let image = if name == "bloody_tools_browse" && value["data"]["base64"].is_string() {
            value["data"].as_object_mut().unwrap().remove("base64")
        } else {
            None
        };
        let mut content = vec![json!({"type":"text","text":value.to_string()})];
        if let Some(data) = image {
            content.push(json!({"type":"image","mimeType":"image/png","data":data}));
        }
        if name == "bloody_tools_help" && value["tools"].as_array().is_some_and(Vec::is_empty) {
            content.push(
                json!({"type":"text","text":"Call bloody_tools_help with {} to list enabled tools."}),
            );
        }
        Ok(json!({"content":content,"isError":false}))
    }
}

struct Mcp<'a> {
    tools: &'a dyn McpTools,
    state: State,
    hot_swap: bool,
}

impl Mcp<'_> {
    fn request(&mut self, ws: &Workspace, mut frame: Value) -> Option<Value> {
        if frame["jsonrpc"] != "2.0" {
            return Some(fail(Value::Null, -32600, "Invalid Request"));
        }
        let Some(method) = frame["method"].as_str() else {
            if frame.get("result").is_some() || frame.get("error").is_some() {
                return None;
            }
            return Some(fail(Value::Null, -32600, "Missing method"));
        };
        let Some(id) = frame.get("id") else {
            if method == "notifications/initialized" && self.state == State::Initializing {
                self.state = State::Ready
            }
            return None;
        };
        if !id_ok(id) {
            return Some(fail(Value::Null, -32600, "Invalid id"));
        }
        let id = id.clone();
        if frame.get("params").is_some_and(|p| !p.is_object()) {
            return Some(fail(id, -32602, "Invalid params"));
        }
        let result = match method {
            "ping" => json!({}),
            "initialize" => {
                if self.state != State::New {
                    return Some(fail(id, -32600, "Already initialized"));
                }
                let Some(v) = frame["params"]["protocolVersion"].as_str() else {
                    return Some(fail(id, -32602, "Missing protocolVersion"));
                };
                self.state = State::Initializing;
                let mut capabilities = json!({"tools":{"listChanged":self.hot_swap}});
                if ws.backends.offers_prompts() {
                    capabilities["prompts"] = json!({"listChanged":false});
                }
                if ws.backends.offers_resources() {
                    capabilities["resources"] = json!({"subscribe":false,"listChanged":false});
                }
                json!({"protocolVersion":if VERSIONS.contains(&v){v}else{VERSIONS[0]},
                    "serverInfo":{"name":self.tools.name(),"version":VERSION},"capabilities":capabilities})
            }
            _ if self.state != State::Ready => {
                return Some(fail(id, -32002, "Initialize this session first"));
            }
            "tools/list" => tool_list(self.tools.list(ws)),
            "tools/call" => {
                let params = frame["params"].take();
                let Value::Object(mut params) = params else {
                    return Some(fail(id, -32602, "Missing params"));
                };
                let name = params.remove("name").unwrap_or_default();
                let Some(name) = name.as_str() else {
                    return Some(fail(id, -32602, "Missing tool name"));
                };
                let args = params
                    .remove("arguments")
                    .unwrap_or_else(|| Value::Object(Map::new()));
                let Ok(args) = payload(args) else {
                    return Some(fail(id, -32602, "Invalid arguments"));
                };
                match self.tools.call(ws, name, args) {
                    Ok(result) => result,
                    Err(e) if e.code == "unknown_tool" => {
                        return Some(fail(id, -32602, &e.message));
                    }
                    Err(e) => {
                        json!({"content":[{"type":"text","text":e.wire().to_string()}],"isError":true})
                    }
                }
            }
            "prompts/list" => {
                if !ws.backends.offers_prompts() {
                    return Some(fail(id, -32601, "Method not found"));
                }
                json!({"prompts": ws.backends.prompts().collect::<Vec<_>>()})
            }
            "resources/list" => {
                if !ws.backends.offers_resources() {
                    return Some(fail(id, -32601, "Method not found"));
                }
                json!({"resources": ws.backends.resources().collect::<Vec<_>>()})
            }
            "resources/templates/list" => {
                if !ws.backends.offers_resources() {
                    return Some(fail(id, -32601, "Method not found"));
                }
                json!({"resourceTemplates": ws.backends.templates().collect::<Vec<_>>()})
            }
            "prompts/get" => {
                if !ws.backends.offers_prompts() {
                    return Some(fail(id, -32601, "Method not found"));
                }
                let params = frame["params"].take();
                let Value::Object(mut params) = params else {
                    return Some(fail(id, -32602, "Missing params"));
                };
                let name = params.remove("name").unwrap_or_default();
                let Some(name) = name.as_str() else {
                    return Some(fail(id, -32602, "Missing prompt name"));
                };
                let arguments = match params.remove("arguments") {
                    None => Map::new(),
                    Some(Value::Object(map)) => {
                        if map.values().any(|value| !value.is_string()) {
                            return Some(fail(id, -32602, "Prompt arguments must be text"));
                        }
                        map
                    }
                    Some(_) => {
                        return Some(fail(
                            id,
                            -32602,
                            "Prompt arguments must be an object of text values",
                        ));
                    }
                };
                match ws.backends.prompt(&ws.root, name, arguments) {
                    Ok(result) => return Some(success(id, result)),
                    Err(e) if e.code == "unknown_prompt" => {
                        return Some(fail(id, -32602, "Unknown prompt"));
                    }
                    Err(e) => return Some(fail(id, -32603, &e.message)),
                }
            }
            "resources/read" => {
                if !ws.backends.offers_resources() {
                    return Some(fail(id, -32601, "Method not found"));
                }
                let params = frame["params"].take();
                let Value::Object(mut params) = params else {
                    return Some(fail(id, -32602, "Missing params"));
                };
                let uri = params.remove("uri").unwrap_or_default();
                let Some(uri) = uri.as_str() else {
                    return Some(fail(id, -32602, "Missing resource uri"));
                };
                match ws.backends.read(&ws.root, uri) {
                    Ok(result) => return Some(success(id, result)),
                    Err(e) if e.code == "not_found" => {
                        return Some(fail(id, -32002, "Resource not found"));
                    }
                    Err(e) => return Some(fail(id, -32603, &e.message)),
                }
            }
            _ => return Some(fail(id, -32601, "Method not found")),
        };
        Some(success(id, result))
    }
}

fn hex4(bytes: &[u8]) -> Option<u16> {
    if bytes.len() < 4 {
        return None;
    }
    let mut v = 0u16;
    for &b in &bytes[..4] {
        let d = match b {
            b'0'..=b'9' => b - b'0',
            b'a'..=b'f' => b - b'a' + 10,
            b'A'..=b'F' => b - b'A' + 10,
            _ => return None,
        };
        v = (v << 4) | u16::from(d);
    }
    Some(v)
}

/// Replace any unpaired UTF-16 surrogate escape (`\uD800`..`\uDFFF`) inside JSON strings with
/// `\ufffd` so `serde_json` parses the request and returns a normal reply carrying the call's `id`.
fn sanitize_lone_surrogates(bytes: &[u8]) -> Cow<'_, [u8]> {
    if !bytes.windows(2).any(|w| w == b"\\u") {
        return Cow::Borrowed(bytes);
    }
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    let mut in_string = false;
    while i < bytes.len() {
        let b = bytes[i];
        if !in_string {
            if b == b'"' {
                in_string = true;
            }
            out.push(b);
            i += 1;
            continue;
        }
        if b == b'"' {
            in_string = false;
            out.push(b);
            i += 1;
            continue;
        }
        if b == b'\\' && i + 1 < bytes.len() {
            if bytes[i + 1] == b'u'
                && i + 6 <= bytes.len()
                && let Some(cp) = hex4(&bytes[i + 2..i + 6])
            {
                if (0xD800..=0xDBFF).contains(&cp) {
                    if i + 12 <= bytes.len()
                        && bytes[i + 6] == b'\\'
                        && bytes[i + 7] == b'u'
                        && let Some(lo) = hex4(&bytes[i + 8..i + 12])
                        && (0xDC00..=0xDFFF).contains(&lo)
                    {
                        out.extend_from_slice(&bytes[i..i + 12]);
                        i += 12;
                        continue;
                    }
                    out.extend_from_slice(b"\\ufffd");
                    i += 6;
                    continue;
                }
                if (0xDC00..=0xDFFF).contains(&cp) {
                    out.extend_from_slice(b"\\ufffd");
                    i += 6;
                    continue;
                }
            }
            out.push(b);
            out.push(bytes[i + 1]);
            i += 2;
            continue;
        }
        out.push(b);
        i += 1;
    }
    Cow::Owned(out)
}

fn parse(bytes: &[u8]) -> Result<Value> {
    let clean = sanitize_lone_surrogates(crate::without_bom(bytes));
    crate::document::parse(&clean).map_err(|e| {
        if e.code == "limit" {
            e
        } else {
            Error::new("invalid_json", "Malformed JSON request")
        }
    })
}

fn send(w: &mut impl Write, v: Value, mcp: bool) -> Result<()> {
    let mut body = serde_json::to_vec(&v).expect("JSON values serialize");
    if body.len() >= MAX_FRAME {
        let id = &v["id"];
        let mut error = if mcp {
            fail(id.clone(), -32001, "Response exceeds 1 MiB")
        } else {
            Error::limit("Response exceeds 1 MiB").wire()
        };
        if !id.is_null() {
            error["id"] = id.clone()
        }
        body = error.to_string().into_bytes();
    }
    body.push(b'\n');
    w.write_all(&body)?;
    w.flush()?;
    Ok(())
}

#[cfg(windows)]
fn release_private_console() {
    use windows_sys::Win32::{
        Storage::FileSystem::{FILE_TYPE_PIPE, GetFileType},
        System::Console::{
            FreeConsole, GetConsoleProcessList, GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE,
            STD_OUTPUT_HANDLE,
        },
    };
    let mut pid = 0;
    // CREATE_NO_WINDOW can allocate a private console host. Only detach when all
    // three streams are independent pipes and this process owns the entire console.
    unsafe {
        if GetConsoleProcessList(&mut pid, 1) == 1
            && pid == std::process::id()
            && [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE]
                .into_iter()
                .all(|stream| GetFileType(GetStdHandle(stream)) == FILE_TYPE_PIPE)
        {
            FreeConsole();
        }
    }
}

pub(crate) fn serve(
    mode: &str,
    ws: &Workspace,
    tools: &dyn McpTools,
    mut input: impl BufRead,
    w: &mut impl Write,
) -> Result<u8> {
    if mode == "call" {
        let request = parse(&limited(input, MAX_FRAME)?)?;
        let r = rpc(ws, request);
        let exit = if r["ok"] == true { 0 } else { 2 };
        send(w, r, false)?;
        return Ok(exit);
    }
    #[cfg(windows)]
    release_private_console();
    let mcp = mode == "mcp";
    let mut session = Mcp {
        hot_swap: false,
        tools,
        state: State::New,
    };
    let mut buf = vec![];
    loop {
        let result = match line(&mut input, &mut buf, MAX_FRAME)? {
            Line::Eof => break,
            Line::TooLong => Err(Error::limit("Request exceeds 1 MiB")),
            Line::Complete if buf.iter().all(u8::is_ascii_whitespace) => continue,
            Line::Complete => parse(&buf),
        };
        let response = match result {
            Ok(v) if mcp => session.request(ws, v),
            Ok(v) => Some(rpc(ws, v)),
            Err(e) if mcp => Some(fail(
                Value::Null,
                if e.code == "limit" { -32600 } else { -32700 },
                &e.message,
            )),
            Err(e) => Some(e.wire()),
        };
        if let Some(v) = response {
            send(w, v, mcp)?
        }
    }
    Ok(0)
}

enum StdinEvent {
    Frame(Vec<u8>),
    TooLong,
    Eof,
}

fn read_stdin(tx: mpsc::SyncSender<io::Result<StdinEvent>>) {
    let mut input = io::stdin().lock();
    let mut buf = Vec::new();
    loop {
        let event = match line(&mut input, &mut buf, MAX_FRAME) {
            Ok(Line::Complete) if buf.iter().all(u8::is_ascii_whitespace) => continue,
            Ok(Line::Complete) => StdinEvent::Frame(std::mem::take(&mut buf)),
            Ok(Line::TooLong) => StdinEvent::TooLong,
            Ok(Line::Eof) => {
                let _ = tx.send(Ok(StdinEvent::Eof));
                return;
            }
            Err(e) => {
                let _ = tx.send(Err(e));
                return;
            }
        };
        if tx.send(Ok(event)).is_err() {
            return;
        }
    }
}

fn refresh_catalog(ws: &mut Workspace, session: &Mcp<'_>, path: &Path, force_hash: bool) -> bool {
    let Some(candidate) = ws.backends.poll_catalog(path, force_hash) else {
        return false;
    };
    let before = session.tools.list(ws);
    ws.backends.reload_catalog(candidate);
    ws.discovery.take();
    let after = session.tools.list(ws);
    if before == after {
        return false;
    }
    ws.backends.record_removed(&before, &after);
    session.state != State::New
}

pub(crate) fn serve_hot_swap(
    ws: &mut Workspace,
    tools: &dyn McpTools,
    catalog_path: &Path,
    w: &mut impl Write,
) -> Result<u8> {
    const POLL: Duration = Duration::from_millis(150);
    #[cfg(windows)]
    release_private_console();
    let (tx, rx) = mpsc::sync_channel(16);
    let reader = std::thread::Builder::new().spawn(move || read_stdin(tx))?;
    let mut session = Mcp {
        tools,
        state: State::New,
        hot_swap: true,
    };
    let mut pending_list_changed = false;
    let mut deadline = Instant::now() + POLL;
    let mut ticks = 0;
    let mut poll = |ws: &mut Workspace, session: &Mcp<'_>, explicit: bool| {
        // Same-length in-place edits can share a timestamp on coarse filesystems.
        ticks += 1;
        let force_hash = explicit || ticks == 20;
        if force_hash {
            ticks = 0;
        }
        refresh_catalog(ws, session, catalog_path, force_hash)
    };
    let notify = json!({"jsonrpc":"2.0","method":"notifications/tools/list_changed"});
    loop {
        let frame = match rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            Err(mpsc::RecvTimeoutError::Timeout) => None,
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                return Err(Error::new("io", "Stdin reader stopped"));
            }
            Ok(event) => Some(match event? {
                StdinEvent::Frame(bytes) => parse(&bytes),
                StdinEvent::TooLong => Err(Error::limit("Request exceeds 1 MiB")),
                StdinEvent::Eof => {
                    // Only EOF guarantees the reader isn't blocked on an open stdin.
                    drop(rx);
                    reader
                        .join()
                        .map_err(|_| Error::new("io", "Stdin reader failed"))?;
                    return Ok(0);
                }
            }),
        };
        // Snapshot before initialize too, so edits made before the handshake
        // cannot turn into a queued notification during a fast handshake.
        let refresh = match &frame {
            Some(Ok(v)) => matches!(
                (v["method"].as_str(), v.get("id")),
                (Some("initialize" | "tools/list"), Some(_))
                    | (Some("notifications/initialized"), None)
            ),
            None | Some(Err(_)) => false,
        };
        if refresh || frame.is_none() || Instant::now() >= deadline {
            pending_list_changed |= poll(ws, &session, refresh);
            deadline = Instant::now() + POLL;
        }
        if pending_list_changed && session.state == State::Ready {
            send(w, notify.clone(), true)?;
            pending_list_changed = false;
        }
        let Some(frame) = frame else { continue };
        let response = match frame {
            Ok(v) => session.request(ws, v),
            Err(e) => Some(fail(
                Value::Null,
                if e.code == "limit" { -32600 } else { -32700 },
                &e.message,
            )),
        };
        if let Some(response) = response {
            send(w, response, true)?;
        }
        // A slow call owns its generation until its reply has been flushed.
        if Instant::now() >= deadline {
            pending_list_changed |= poll(ws, &session, false);
            deadline = Instant::now() + POLL;
        }
        if pending_list_changed && session.state == State::Ready {
            send(w, notify.clone(), true)?;
            pending_list_changed = false;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lone_surrogate_escape_becomes_replacement_char_preserving_id() {
        let raw = br#"{"jsonrpc":"2.0","id":42,"method":"tools/call","params":{"name":"bloody_tools_help","arguments":{"query":"hi \ud83d there \ude00 ok \ud83d\ude00 lit \\ud83d"}}}"#;
        let parsed = parse(raw).expect("lone surrogate should parse");
        assert_eq!(parsed["id"], 42);
        assert_eq!(
            parsed["params"]["arguments"]["query"],
            "hi \u{FFFD} there \u{FFFD} ok \u{1F600} lit \\ud83d"
        );
    }
}
