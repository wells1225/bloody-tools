use super::{
    SchemaBudget, Server, client::Request, valid_tool, validate_prompt, validate_read,
    validate_response,
};
use crate::{
    Error, MAX_FRAME, Result, VERSION,
    workspace::{Line, line},
};
use serde_json::{Map, Value, json};
use std::io::{BufReader, Write};
use std::process::{ChildStdin, ChildStdout};
use std::sync::Arc;

pub(super) struct Peer {
    input: ChildStdin,
    output: BufReader<ChildStdout>,
    pub(super) config: Arc<Server>,
    next: u64,
    pub(super) tools: Option<Map<String, Value>>,
    /// Tool-list notices received, and how many the last comparison covered.
    notices: u64,
    checked: u64,
    offers_prompts: bool,
    offers_resources: bool,
}

fn invalid() -> Error {
    Error::new("backend", "Invalid or unexpected MCP response")
}

/// Reports whether output is waiting in the pipe, without blocking.
#[cfg(windows)]
fn waiting(pipe: &ChildStdout) -> bool {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::System::Pipes::PeekNamedPipe;
    let mut ready = 0;
    let ok = unsafe {
        PeekNamedPipe(
            pipe.as_raw_handle(),
            std::ptr::null_mut(),
            0,
            std::ptr::null_mut(),
            &mut ready,
            std::ptr::null_mut(),
        )
    };
    ok != 0 && ready > 0
}

#[cfg(unix)]
fn waiting(pipe: &ChildStdout) -> bool {
    use std::os::fd::AsRawFd;
    let mut poll = libc::pollfd {
        fd: pipe.as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };
    (unsafe { libc::poll(&mut poll, 1, 0) }) > 0 && poll.revents & libc::POLLIN != 0
}

impl Peer {
    pub fn new(input: ChildStdin, output: ChildStdout, config: Arc<Server>) -> Self {
        Self {
            input,
            output: BufReader::new(output),
            config,
            next: 0,
            tools: None,
            notices: 0,
            checked: 0,
            offers_prompts: false,
            offers_resources: false,
        }
    }

    fn send(&mut self, msg: Value) -> Result<()> {
        let mut bytes = msg.to_string().into_bytes();
        if bytes.len() >= MAX_FRAME {
            return Err(Error::limit("MCP request exceeds 1 MiB"));
        }
        bytes.push(b'\n');
        self.input.write_all(&bytes)?;
        self.input.flush()?;
        Ok(())
    }

    /// Reads one message. Returns `None` at end of output.
    fn receive(&mut self, buf: &mut Vec<u8>) -> Result<Option<Value>> {
        match line(&mut self.output, buf, MAX_FRAME)? {
            Line::Complete => {}
            Line::Eof => return Ok(None),
            Line::TooLong => return Err(Error::limit("Backend frame exceeds 1 MiB")),
        }
        let msg = crate::document::parse(buf)
            .map_err(|e| if e.code == "limit" { e } else { invalid() })?;
        if msg["jsonrpc"] != "2.0" {
            return Err(invalid());
        }
        Ok(Some(msg))
    }

    /// Answers a server request or counts a notice. Returns false for a reply.
    fn handle_unprompted(&mut self, msg: &Value) -> Result<bool> {
        let Some(m) = msg["method"].as_str() else {
            return Ok(false);
        };
        if let Some(id) = msg.get("id") {
            let reply = if m == "ping" {
                json!({"jsonrpc":"2.0","id":id,"result":{}})
            } else {
                json!({"jsonrpc":"2.0","id":id,"error":{"code":-32601,"message":"Unsupported backend request"}})
            };
            self.send(reply)?;
        } else if m == "notifications/tools/list_changed" {
            self.notices += 1;
        }
        Ok(true)
    }

    /// Reads whatever the server sent since the last reply.
    fn drain(&mut self) -> Result<()> {
        let mut buf = vec![];
        for _ in 0..128 {
            if self.output.buffer().is_empty() && !waiting(self.output.get_ref()) {
                return Ok(());
            }
            let Some(msg) = self.receive(&mut buf)? else {
                return Ok(());
            };
            if !self.handle_unprompted(&msg)? {
                return Err(invalid());
            }
        }
        Err(Error::limit("Too many MCP notifications between calls"))
    }

    pub(super) fn exchange(&mut self, method: &str, params: Value) -> Result<Value> {
        match self.exchange_code(method, params)? {
            Ok(result) => Ok(result),
            Err(code) => Err(Error::new(
                "backend",
                format!("Backend rejected {method} with JSON-RPC code {code}"),
            )),
        }
    }

    fn exchange_code(
        &mut self,
        method: &str,
        params: Value,
    ) -> Result<std::result::Result<Value, i64>> {
        self.next += 1;
        let mut request = json!({"jsonrpc":"2.0","id":self.next,"method":method});
        request["params"] = params;
        self.send(request)?;
        let mut buf = vec![];
        for _ in 0..128 {
            let Some(mut msg) = self.receive(&mut buf)? else {
                return Err(Error::new(
                    "backend",
                    "Backend closed before replying. No automatic retry.",
                ));
            };
            if self.handle_unprompted(&msg)? {
                continue;
            }
            if msg["id"] != self.next {
                return Err(invalid());
            }
            if msg.get("error").is_some() {
                let code = msg["error"]["code"].as_i64().unwrap_or(-32603);
                return Ok(Err(code));
            }
            if !msg["result"].is_object() {
                return Err(invalid());
            }
            return Ok(Ok(msg["result"].take()));
        }
        Err(Error::limit(
            "Too many MCP notifications before the response",
        ))
    }

    fn initialize(&mut self) -> Result<Value> {
        self.exchange(
            "initialize",
            json!({
                "protocolVersion":"2025-11-25","capabilities":{},
                "clientInfo":{"name":"bloody-tools","version":VERSION}
            }),
        )
    }

    fn ready(&mut self, response: &Value) -> Result<()> {
        if !response["protocolVersion"]
            .as_str()
            .is_some_and(|p| crate::protocol::VERSIONS.contains(&p))
            || !response["capabilities"]["tools"].is_object()
        {
            return Err(Error::new(
                "backend",
                "Unsupported MCP version or missing tools capability",
            ));
        }
        self.send(json!({"jsonrpc":"2.0","method":"notifications/initialized"}))
    }

    fn list_tools(&mut self, mut visit: impl FnMut(&str, &mut Value) -> Result<()>) -> Result<()> {
        let mut params = json!({});
        for _ in 0..8 {
            let mut list = self.exchange("tools/list", params)?;
            let current = list["tools"].as_array_mut().ok_or_else(invalid)?;
            for tool in current {
                let name = tool["name"].as_str().ok_or_else(invalid)?.to_owned();
                visit(&name, tool)?;
            }
            if let Some(cursor) = list.get("nextCursor").and_then(Value::as_str) {
                params = json!({"cursor":cursor});
            } else {
                return Ok(());
            }
        }
        Err(Error::limit("Backend catalog exceeds eight pages"))
    }

    fn probe(&mut self) -> Result<Value> {
        let response = self.initialize()?;
        let name = response["serverInfo"]["name"]
            .as_str()
            .filter(|s| !s.is_empty() && s.len() <= 128 && *s != "bloody-tools")
            .ok_or_else(|| {
                Error::new(
                    "backend_identity",
                    "Missing, invalid or recursive server name",
                )
            })?
            .to_owned();
        self.ready(&response)?;
        let mut tools = Map::new();
        let mut budget = SchemaBudget::default();
        self.list_tools(|name, tool| {
            if !valid_tool(tool, name) || tools.contains_key(name) {
                return Err(invalid());
            }
            let summary = json!({
                "name":name, "description":tool["description"].as_str().unwrap_or_default(),
                "readOnlyHint":tool["annotations"]["readOnlyHint"].as_bool(),
                "destructiveHint":tool["annotations"]["destructiveHint"].as_bool()
            });
            budget.add(&summary)?;
            tools.insert(name.to_owned(), summary);
            Ok(())
        })?;
        Ok(json!({"name": name, "tools": tools}))
    }

    fn discover(&mut self, budget: &mut SchemaBudget) -> Result<Map<String, Value>> {
        let response = self.initialize()?;
        if response["serverInfo"]["name"] != self.config.server_name {
            return Err(Error::new(
                "backend_identity",
                "Unexpected backend name. Check the manifest.",
            ));
        }
        if self.config.extras {
            self.offers_prompts = response["capabilities"]["prompts"].is_object();
            self.offers_resources = response["capabilities"]["resources"].is_object();
        }
        self.ready(&response)?;
        self.allowed_tools(budget)
    }

    fn list_extra(
        &mut self,
        method: &str,
        items_key: &str,
        keep: &[&str],
        budget: &mut SchemaBudget,
    ) -> Result<Vec<Value>> {
        let mut params = json!({});
        let mut out = Vec::new();
        for _ in 0..8 {
            let list = match self.exchange_code(method, params)? {
                Ok(list) => list,
                Err(-32601) => return Ok(Vec::new()),
                Err(code) => {
                    return Err(Error::new(
                        "backend",
                        format!("Backend rejected {method} with JSON-RPC code {code}"),
                    ));
                }
            };
            let current = list[items_key].as_array().ok_or_else(invalid)?;
            for item in current {
                let Value::Object(mut item) = item.clone() else {
                    return Err(invalid());
                };
                item.retain(|key, _| keep.contains(&key.as_str()));
                let item = Value::Object(item);
                budget.add(&item)?;
                out.push(item);
            }
            if let Some(cursor) = list.get("nextCursor").and_then(Value::as_str) {
                params = json!({"cursor": cursor});
            } else {
                return Ok(out);
            }
        }
        Err(Error::limit("Backend catalog exceeds eight pages"))
    }

    fn list_extras(&mut self, budget: &mut SchemaBudget) -> Result<Value> {
        let mut offered = Map::new();
        if self.offers_prompts {
            let prompts = self.list_extra(
                "prompts/list",
                "prompts",
                &["name", "title", "description", "arguments"],
                budget,
            )?;
            offered.insert("prompts".into(), Value::Array(prompts));
        }
        if self.offers_resources {
            let resources = self.list_extra(
                "resources/list",
                "resources",
                &[
                    "uri",
                    "name",
                    "title",
                    "description",
                    "mimeType",
                    "size",
                    "annotations",
                ],
                budget,
            )?;
            let templates = self.list_extra(
                "resources/templates/list",
                "resourceTemplates",
                &[
                    "uriTemplate",
                    "name",
                    "title",
                    "description",
                    "mimeType",
                    "annotations",
                ],
                budget,
            )?;
            offered.insert("resources".into(), Value::Array(resources));
            offered.insert("templates".into(), Value::Array(templates));
        }
        Ok(Value::Object(offered))
    }

    /// Lists the allowed tools and compares them with the catalog.
    fn allowed_tools(&mut self, budget: &mut SchemaBudget) -> Result<Map<String, Value>> {
        let config = Arc::clone(&self.config);
        let mut tools = Map::new();
        self.list_tools(|name, tool| {
            if !config.allow.iter().any(|n| n == name) {
                return Ok(());
            }
            if !valid_tool(tool, name) || tools.contains_key(name) {
                return Err(invalid());
            }
            let name = name.to_owned();
            let mut public = tool.take();
            public.as_object_mut().unwrap().retain(|k, _| {
                matches!(
                    k.as_str(),
                    "name"
                        | "description"
                        | "inputSchema"
                        | "outputSchema"
                        | "annotations"
                        | "title"
                )
            });
            if config.tools.is_empty() {
                budget.add(&public)?;
                tools.insert(name, public);
            } else {
                if !config.tools.get(&name).is_some_and(|s| s.matches(&public)) {
                    return Err(Error::new(
                        "catalog_changed",
                        "Backend schema changed. Review the change and re-index.",
                    ));
                }
                tools.insert(name, Value::Null);
            }
            Ok(())
        })?;
        if tools.len() != self.config.allow.len() {
            return Err(Error::new(
                "catalog_changed",
                "Backend lacks an allowed tool. Check the manifest.",
            ));
        }
        Ok(tools)
    }

    /// Compares the tools again after a notice. Nothing has been sent for the
    /// pending call, so a failure here has a known outcome.
    fn verify_tools(&mut self) -> Result<()> {
        self.drain()?;
        for _ in 0..3 {
            if self.checked == self.notices {
                return Ok(());
            }
            let seen = self.notices;
            self.allowed_tools(&mut SchemaBudget::default())?;
            self.checked = seen;
        }
        if self.checked == self.notices {
            return Ok(());
        }
        Err(Error::new(
            "catalog_changed",
            "Backend tools kept changing. Re-index the catalog.",
        ))
    }

    pub fn execute(&mut self, request: Request) -> Result<Value> {
        let mut budget = SchemaBudget::default();
        if self.tools.is_none() && !matches!(request, Request::Probe) {
            self.tools = Some(self.discover(&mut budget)?)
        }
        match request {
            Request::Probe => self.probe(),
            Request::Warm => Ok(Value::Null),
            Request::List => {
                let actions = if self.config.cache_gateway {
                    self.gateway_index(&mut budget)?
                } else {
                    json!({})
                };
                let offered = self.list_extras(&mut budget)?;
                let mut result = json!({});
                result["tools"] = Value::Object(self.tools.take().ok_or_else(invalid)?);
                result["actions"] = actions;
                result["offered"] = offered;
                Ok(result)
            }
            Request::Call(name, args) => {
                if !self.tools.as_ref().is_some_and(|t| t.contains_key(&name)) {
                    return Err(Error::denied("The backend tool is not in the catalog"));
                }
                self.verify_tools()?;
                if self.config.server_name == "t3-tool-gateway" && name == "tool_call" {
                    self.check_gateway_action(args["toolId"].as_str().ok_or_else(invalid)?)?;
                    // The Gateway check is itself a call, so a notice may have followed it.
                    self.verify_tools()?;
                }
                let mut params = json!({"name":name});
                params["arguments"] = Value::Object(args);
                let result = self
                    .exchange("tools/call", params)
                    .map_err(Error::uncertain)?;
                validate_response(&result).map_err(Error::uncertain)?;
                Ok(result)
            }
            Request::Prompt(name, args) => {
                self.verify_tools()?;
                let mut params = json!({"name": name});
                params["arguments"] = Value::Object(args);
                let result = self
                    .exchange("prompts/get", params)
                    .map_err(Error::uncertain)?;
                validate_prompt(&result).map_err(Error::uncertain)?;
                Ok(result)
            }
            Request::Read(uri) => {
                self.verify_tools()?;
                let result = self
                    .exchange("resources/read", json!({"uri": uri}))
                    .map_err(Error::uncertain)?;
                validate_read(&result).map_err(Error::uncertain)?;
                Ok(result)
            }
        }
    }
}
