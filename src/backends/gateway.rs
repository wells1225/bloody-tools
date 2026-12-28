use super::{SchemaBudget, valid_name, wire::Peer};
use crate::{Error, Result};
use serde_json::{Map, Value, json};

fn invalid() -> Error {
    Error::new(
        "gateway",
        "Gateway metadata unavailable. Check the server and catalog.",
    )
}

impl Peer {
    fn metadata(&mut self, name: &str, args: Value) -> Result<Value> {
        let response = self.exchange("tools/call", json!({"name":name,"arguments":args}))?;
        if response["isError"] == true {
            return Err(invalid());
        }
        let text = response["content"][0]["text"]
            .as_str()
            .ok_or_else(invalid)?;
        crate::document::parse(text.as_bytes())
            .map_err(|e| if e.code == "limit" { e } else { invalid() })
    }

    fn describe_action(&mut self, id: &str) -> Result<Value> {
        let mut action = self.metadata("tool_describe", json!({"toolId":id}))?;
        if action["id"] != id
            || !action["risk"].is_string()
            || !action["summary"].is_string()
            || action["inputSchema"]["type"] != "object"
        {
            return Err(invalid());
        }
        action.as_object_mut().ok_or_else(invalid)?.retain(|k, _| {
            matches!(
                k.as_str(),
                "id" | "packId" | "risk" | "requiresPermissions" | "summary" | "inputSchema"
            )
        });
        Ok(action)
    }

    pub(super) fn gateway_index(&mut self, budget: &mut SchemaBudget) -> Result<Value> {
        let list = self.metadata("tool_search", json!({"query":"*","limit":25}))?;
        let hits = self.complete_search(list)?;
        let mut actions = Map::new();
        for hit in &hits {
            let id = hit["id"]
                .as_str()
                .filter(|s| valid_name(s))
                .ok_or_else(invalid)?;
            let action = self.describe_action(id)?;
            budget.add(&action)?;
            if actions.insert(id.into(), action).is_some() {
                return Err(invalid());
            }
        }
        Ok(Value::Object(actions))
    }

    fn complete_search(&mut self, list: Value) -> Result<Vec<Value>> {
        let hits = list["hits"].as_array().ok_or_else(invalid)?;
        if hits.len() < 25 {
            return Ok(hits.clone());
        }
        let too_many = || {
            Error::limit(
                "Gateway search reached its limit. Disable cache_gateway for live discovery",
            )
        };
        let options = self
            .tools
            .as_ref()
            .and_then(|t| t.get("tool_search"))
            .and_then(|t| t["inputSchema"]["properties"]["category"]["enum"].as_array())
            .filter(|c| !c.is_empty() && c.len() <= 20)
            .cloned()
            .ok_or_else(too_many)?;
        let mut all = vec![];
        for category in options {
            let group = self.metadata(
                "tool_search",
                json!({"query":"*","category":category,"limit":25}),
            )?;
            let part = group["hits"].as_array().ok_or_else(invalid)?;
            if part.len() >= 25 || all.len() + part.len() > super::MAX_TOOLS {
                return Err(too_many());
            }
            all.extend(part.iter().map(|hit| json!({"id":hit["id"]})));
        }
        if hits.iter().any(|v| !all.iter().any(|h| h["id"] == v["id"])) {
            return Err(too_many());
        }
        Ok(all)
    }

    pub(super) fn check_gateway_action(&mut self, id: &str) -> Result<()> {
        let current = self.describe_action(id)?;
        if self.config.cache_gateway
            && !self
                .config
                .actions
                .get(id)
                .is_some_and(|s| s.matches(&current))
        {
            return Err(Error::new(
                "catalog_changed",
                "Gateway action changed. Review it and re-index before calling.",
            ));
        }
        Ok(())
    }
}
