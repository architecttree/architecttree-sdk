//! The tools the model may call: the ArchitectTree server's MCP
//! (`POST /api/v1/mcp/`, JSON-RPC 2.0, one message a request) with a
//! personal access token, narrowed by a [`Profile`].

use std::time::Duration;

use serde_json::{Value as Json, json};

use crate::mcp::PROTOCOL_VERSIONS;

/// What a tool call gave.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolOutput {
    /// The result's text.
    pub text: String,
    /// Whether the tool said it failed (`isError`).
    pub is_error: bool,
}

/// Where tools are called.
pub trait Tools {
    /// The tool definitions (`tools/list`).
    fn list(&self) -> anyhow::Result<Vec<Json>>;
    /// Calls `name` with `arguments` (`tools/call`). An `Err` is a failure
    /// to reach the server, not a tool's error.
    fn call(&self, name: &str, arguments: &Json) -> anyhow::Result<ToolOutput>;
    /// The text of the prompt `name` (`prompts/get`), when the server has
    /// it.
    fn prompt(&self, name: &str) -> anyhow::Result<Option<String>>;
}

/// The MCP of an ArchitectTree server.
pub struct ServerMcp {
    url: String,
    token: Option<String>,
    agent: ureq::Agent,
}

impl ServerMcp {
    /// The MCP of the server at `url` (such as `https://architecttree.com`),
    /// with `token` (a personal access token, `atp_...`).
    pub fn new(url: &str, token: Option<String>) -> ServerMcp {
        let agent = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .timeout_global(Some(Duration::from_secs(300)))
            .build()
            .new_agent();
        ServerMcp {
            url: format!("{}/api/v1/mcp/", url.trim_end_matches('/')),
            token: token.filter(|t| !t.is_empty()),
            agent,
        }
    }

    /// Sends `method` with `params`: the result, or the JSON-RPC error as
    /// `Err((code, message))`.
    pub fn request(
        &self,
        method: &str,
        params: Json,
    ) -> anyhow::Result<Result<Json, (i64, String)>> {
        let body = json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params});
        let mut request = self
            .agent
            .post(&self.url)
            .header("Accept", "application/json, text/event-stream")
            .header("Content-Type", "application/json");
        if let Some(t) = &self.token {
            request = request.header("Authorization", format!("Bearer {t}"));
        }
        let mut response = request
            .send(body.to_string())
            .map_err(|e| anyhow::anyhow!("{}: {e}", self.url))?;
        let status = response.status();
        let text = response
            .body_mut()
            .with_config()
            .limit(64 * 1024 * 1024)
            .read_to_string()?;
        if status == 401 {
            anyhow::bail!(
                "{}: HTTP 401: set ARCHITECTTREE_TOKEN to a personal access token of this server",
                self.url
            );
        }
        let answer: Json = serde_json::from_str(&text)
            .map_err(|_| anyhow::anyhow!("{}: HTTP {status}: {text}", self.url))?;
        if let Some(e) = answer.get("error") {
            return Ok(Err((
                e["code"].as_i64().unwrap_or(0),
                e["message"].as_str().unwrap_or_default().to_string(),
            )));
        }
        Ok(Ok(answer["result"].clone()))
    }

    /// `initialize`: the server's name and version.
    pub fn initialize(&self) -> anyhow::Result<String> {
        let result = self
            .request(
                "initialize",
                json!({
                    "protocolVersion": PROTOCOL_VERSIONS[0],
                    "capabilities": {},
                    "clientInfo": {"name": "architecttree-link", "version": env!("CARGO_PKG_VERSION")},
                }),
            )?
            .map_err(|(c, m)| anyhow::anyhow!("initialize: {c} {m}"))?;
        Ok(format!(
            "{} {}",
            result["serverInfo"]["name"].as_str().unwrap_or("?"),
            result["serverInfo"]["version"].as_str().unwrap_or("?")
        ))
    }
}

impl Tools for ServerMcp {
    fn list(&self) -> anyhow::Result<Vec<Json>> {
        let result = self
            .request("tools/list", json!({}))?
            .map_err(|(c, m)| anyhow::anyhow!("tools/list: {c} {m}"))?;
        Ok(result["tools"].as_array().cloned().unwrap_or_default())
    }

    fn call(&self, name: &str, arguments: &Json) -> anyhow::Result<ToolOutput> {
        match self.request("tools/call", json!({"name": name, "arguments": arguments}))? {
            Ok(result) => Ok(ToolOutput {
                text: result["content"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|c| c["text"].as_str())
                    .collect::<Vec<_>>()
                    .join("\n"),
                is_error: result["isError"] == true,
            }),
            // An unknown tool or bad arguments: the model reads it and can
            // try again.
            Err((code, message)) => Ok(ToolOutput {
                text: format!("Error {code}: {message}"),
                is_error: true,
            }),
        }
    }

    fn prompt(&self, name: &str) -> anyhow::Result<Option<String>> {
        match self.request("prompts/get", json!({"name": name}))? {
            Ok(result) => Ok(Some(
                result["messages"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|m| m["content"]["text"].as_str())
                    .collect::<Vec<_>>()
                    .join("\n\n"),
            )
            .filter(|t| !t.is_empty())),
            // A server without prompts (older than #606).
            Err(_) => Ok(None),
        }
    }
}

/// Which tools the model is offered: fewer for a small model.
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Profile {
    /// Reading, changing and checking a model.
    Modeling,
    /// Every tool of the server.
    Full,
}

/// The tools of [`Profile::Modeling`].
pub const MODELING_TOOLS: &[&str] = &[
    "list_projects",
    "read_model",
    "edit_model",
    "import_sysml",
    "validate_model",
];

impl Profile {
    /// The tools of `all` this profile offers, in their order.
    pub fn select(self, all: &[Json]) -> Vec<Json> {
        all.iter()
            .filter(|t| match self {
                Profile::Full => true,
                Profile::Modeling => t["name"]
                    .as_str()
                    .is_some_and(|n| MODELING_TOOLS.contains(&n)),
            })
            .cloned()
            .collect()
    }

    /// The profile's name.
    pub fn name(self) -> &'static str {
        match self {
            Profile::Modeling => "modeling",
            Profile::Full => "full",
        }
    }
}

/// What is wrong with calling `tool` (a definition) with `arguments`, as
/// the model should read it: not an object, a required argument missing,
/// an argument the tool does not have, or one of the wrong JSON type.
pub fn check_arguments(tool: &Json, arguments: &Json) -> Result<(), String> {
    let Some(args) = arguments.as_object() else {
        return Err("The arguments must be a JSON object.".to_string());
    };
    let schema = &tool["inputSchema"];
    let properties = schema["properties"].as_object();
    for required in schema["required"].as_array().into_iter().flatten() {
        if let Some(r) = required.as_str()
            && !args.contains_key(r)
        {
            return Err(format!("The argument {r} is required."));
        }
    }
    let Some(properties) = properties else {
        return Ok(());
    };
    let open = schema
        .get("additionalProperties")
        .is_some_and(|a| a != false);
    for (name, value) in args {
        let Some(property) = properties.get(name) else {
            if open {
                continue;
            }
            let mut known: Vec<&str> = properties.keys().map(String::as_str).collect();
            known.sort_unstable();
            return Err(format!(
                "There is no argument {name}. The arguments are: {}.",
                known.join(", ")
            ));
        };
        if let Some(ty) = property["type"].as_str()
            && !value.is_null()
            && !of_type(value, ty)
        {
            return Err(format!("The argument {name} must be of type {ty}."));
        }
    }
    Ok(())
}

fn of_type(value: &Json, ty: &str) -> bool {
    match ty {
        "string" => value.is_string(),
        "integer" => value.is_i64() || value.is_u64(),
        "number" => value.is_number(),
        "boolean" => value.is_boolean(),
        "array" => value.is_array(),
        "object" => value.is_object(),
        _ => true,
    }
}
