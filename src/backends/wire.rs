use super::{SchemaBudget, Server, client::Request, valid_tool, validate_response};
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
}

fn invalid() -> Error {
    Error::new("backend", "Invalid or unexpected MCP response")
}

impl Peer {
    pub fn new(input: ChildStdin, output: ChildStdout, config: Arc<Server>) -> Self {
        Self {
            input,
            output: BufReader::new(output),
            config,
            next: 0,
            tools: None,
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

    pub(super) fn exchange(&mut self, method: &str, params: Value) -> Result<Value> {
        self.next += 1;
        let mut request = json!({"jsonrpc":"2.0","id":self.next,"method":method});
        request["params"] = params;
        self.send(request)?;
        let mut buf = vec![];
        for _ in 0..128 {
            match line(&mut self.output, &mut buf, MAX_FRAME)? {
                Line::Complete => {}
                Line::Eof => {
                    return Err(Error::new(
                        "backend",
                        "Backend closed before replying. No automatic retry.",
                    ));
                }
                Line::TooLong => return Err(Error::limit("Backend frame exceeds 1 MiB")),
            }
            let mut msg = crate::document::parse(&buf)
                .map_err(|e| if e.code == "limit" { e } else { invalid() })?;
            if msg["jsonrpc"] != "2.0" {
                return Err(invalid());
            }
            if let Some(m) = msg["method"].as_str() {
                if let Some(id) = msg.get("id") {
                    let reply = if m == "ping" {
                        json!({"jsonrpc":"2.0","id":id,"result":{}})
                    } else {
                        json!({"jsonrpc":"2.0","id":id,"error":{"code":-32601,"message":"Unsupported backend request"}})
                    };
                    self.send(reply)?;
                } else if m == "notifications/tools/list_changed" {
                    return Err(Error::new(
                        "catalog_changed",
                        "Backend tools changed. Re-index the catalog.",
                    ));
                }
                continue;
            }
            if msg["id"] != self.next {
                return Err(invalid());
            }
            if msg.get("error").is_some() {
                let code = msg["error"]["code"].as_i64().unwrap_or(-32603);
                return Err(Error::new(
                    "backend",
                    format!("Backend rejected {method} with JSON-RPC code {code}"),
                ));
            }
            if !msg["result"].is_object() {
                return Err(invalid());
            }
            return Ok(msg["result"].take());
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
                "clientInfo":{"name":"brisk","version":VERSION}
            }),
        )
    }

    fn list_tools(
        &mut self,
        response: Value,
        mut visit: impl FnMut(&str, &mut Value) -> Result<()>,
    ) -> Result<()> {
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
        self.send(json!({"jsonrpc":"2.0","method":"notifications/initialized"}))?;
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
            .filter(|s| !s.is_empty() && s.len() <= 128 && *s != "brisk")
            .ok_or_else(|| {
                Error::new(
                    "backend_identity",
                    "Missing, invalid or recursive server name",
                )
            })?
            .to_owned();
        let mut tools = Map::new();
        let mut budget = SchemaBudget::default();
        self.list_tools(response, |name, tool| {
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
        let config = Arc::clone(&self.config);
        let mut tools = Map::new();
        self.list_tools(response, |name, tool| {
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

    pub fn execute(&mut self, request: Request) -> Result<Value> {
        let mut budget = SchemaBudget::default();
        if self.tools.is_none() && !matches!(request, Request::Probe) {
            self.tools = Some(self.discover(&mut budget)?)
        }
        match request {
            Request::Probe => self.probe(),
            Request::List => {
                let actions = if self.config.cache_gateway {
                    self.gateway_index(&mut budget)?
                } else {
                    json!({})
                };
                let mut result = json!({});
                result["tools"] = Value::Object(self.tools.take().ok_or_else(invalid)?);
                result["actions"] = actions;
                Ok(result)
            }
            Request::Call(name, args) => {
                if !self.tools.as_ref().is_some_and(|t| t.contains_key(&name)) {
                    return Err(Error::denied("The backend tool is not in the catalog"));
                }
                if self.config.server_name == "t3-tool-gateway" && name == "tool_call" {
                    self.check_gateway_action(args["toolId"].as_str().ok_or_else(invalid)?)?;
                }
                let mut params = json!({"name":name});
                params["arguments"] = Value::Object(args);
                let result = self
                    .exchange("tools/call", params)
                    .map_err(Error::uncertain)?;
                validate_response(&result).map_err(Error::uncertain)?;
                Ok(result)
            }
        }
    }
}
