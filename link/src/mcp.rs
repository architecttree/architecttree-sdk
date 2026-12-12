//! `architecttree-link mcp`: the agent as a local MCP server, for Claude
//! Code, Claude Desktop and other MCP clients on this machine. It speaks
//! JSON-RPC 2.0 over stdio, one message a line; stdout carries only the
//! protocol and logs go to stderr.
//!
//! The tools use the same [`Ros2`] and [`Rtm`] as the WebSocket for the
//! browser, with the same rule: read-only unless the agent was started
//! with `--allow-write` or the name is given with `--write-topic`.
//! Services in [`READ_ONLY_SERVICES`] may always be called.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use serde_json::{Map, Value as Json, json};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::mpsc;

use crate::backend::{LinkError, READ_ONLY_SERVICES, Received, Ros2, Rtm};
use crate::binding;
use crate::models::{Models, valid_project};
use crate::params;

/// The MCP versions spoken, newest first.
pub const PROTOCOL_VERSIONS: &[&str] = &["2025-11-25", "2025-06-18", "2025-03-26"];
/// The most messages `echo` returns.
pub const MAX_COUNT: u64 = 20;
/// The longest `echo` or `rate` waits, in seconds.
pub const MAX_SECONDS: f64 = 10.0;
/// How long `echo` waits when not told.
const DEFAULT_ECHO_SECONDS: f64 = 3.0;
/// How long `rate` measures when not told.
const DEFAULT_RATE_SECONDS: f64 = 3.0;
/// How long a service may take when not told.
const DEFAULT_TIMEOUT: f64 = 5.0;
/// The longest wait for a service.
const MAX_TIMEOUT: f64 = 60.0;

const INSTRUCTIONS: &str = "architecttree-link connects to the ROS 2 and OpenRTM-aist systems running on this machine. \
Call graph first to see the nodes, topics, services and RT components. Names: ROS 2 topics, services and nodes by \
their full name (/scan, /talker); OpenRTM-aist components by their path in the naming service \
(host.host_cxt/Talker0.rtc) and their data ports as path:port (host.host_cxt/Talker0.rtc:Talker0.out). \
The agent is read-only unless it was started with --allow-write (or the name with --write-topic): then \
set_parameters, call_service of services that change things, and publish are refused. echo returns at most \
20 messages and waits at most 10 seconds. compare_model reads a system of an ArchitectTree project (owner/slug) \
and lists which parts run as nodes or components and what differs (missing topics or ports, other types, nodes \
not in the model).";

/// The agent as an MCP server.
pub struct Mcp {
    /// ROS 2.
    pub ros2: Arc<dyn Ros2>,
    /// OpenRTM-aist, when the agent was given a naming service.
    pub rtm: Option<Arc<dyn Rtm>>,
    /// Whether everything may be written.
    pub allow_write: bool,
    /// Topics, services, nodes and components that may be written anyway.
    pub write_topics: Vec<String>,
    /// Where `compare_model` reads models.
    pub models: Arc<dyn Models>,
}

impl std::fmt::Debug for Mcp {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Mcp")
            .field("allow_write", &self.allow_write)
            .field("write_topics", &self.write_topics)
            .finish_non_exhaustive()
    }
}

/// Serves `mcp` on `input` and `output` until the input ends. Requests
/// are answered as they finish, so a slow `echo` does not hold a `ping`.
pub async fn serve<R, W>(mcp: Arc<Mcp>, input: R, mut output: W) -> std::io::Result<()>
where
    R: AsyncBufRead + Unpin,
    W: AsyncWrite + Unpin + Send + 'static,
{
    let (tx, mut rx) = mpsc::channel::<Json>(64);
    let writer = tokio::spawn(async move {
        while let Some(m) = rx.recv().await {
            let mut line = serde_json::to_vec(&m).expect("serializable");
            line.push(b'\n');
            output.write_all(&line).await?;
            output.flush().await?;
        }
        Ok::<_, std::io::Error>(())
    });
    let mut lines = input.lines();
    let mut tasks = tokio::task::JoinSet::new();
    while let Some(line) = lines.next_line().await? {
        if line.trim().is_empty() {
            continue;
        }
        let message: Json = match serde_json::from_str(&line) {
            Ok(m) => m,
            Err(e) => {
                let _ = tx
                    .send(rpc_error(Json::Null, -32700, &format!("parse error: {e}")))
                    .await;
                continue;
            }
        };
        let mcp = mcp.clone();
        let tx = tx.clone();
        tasks.spawn(async move {
            if let Some(r) = mcp.handle(message).await {
                let _ = tx.send(r).await;
            }
        });
    }
    while tasks.join_next().await.is_some() {}
    drop(tx);
    writer.await.expect("the writer does not panic")
}

fn rpc_error(id: Json, code: i64, message: &str) -> Json {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
}

/// A tool's failure: shown to the model as the tool's result.
struct ToolError(String);

impl From<LinkError> for ToolError {
    fn from(e: LinkError) -> ToolError {
        ToolError(e.message)
    }
}

fn bad(m: impl Into<String>) -> ToolError {
    ToolError(m.into())
}

type ToolResult = Result<Json, ToolError>;

async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> Result<T, LinkError> + Send + 'static,
) -> Result<T, ToolError> {
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|e| bad(format!("the middleware failed: {e}")))?
        .map_err(ToolError::from)
}

fn tool(name: &str, description: &str, read_only: bool, schema: Json) -> Json {
    json!({
        "name": name,
        "description": description,
        "inputSchema": schema,
        "annotations": {
            "readOnlyHint": read_only,
            "destructiveHint": !read_only,
            "openWorldHint": false,
        },
    })
}

fn tools() -> Json {
    let name = json!({"type": "string", "description": "A ROS 2 topic (/scan), or an OpenRTM-aist data port as component path:port (host.host_cxt/Talker0.rtc:Talker0.out)."});
    let ty = json!({"type": "string", "description": "The type (pkg/msg/Name); when left out, the type the running system uses."});
    let node = json!({"type": "string", "description": "A ROS 2 node (/talker), or an OpenRTM-aist component path ending in .rtc (its active configuration set)."});
    json!([
        tool(
            "graph",
            "The running system: ROS 2 nodes with their publishers, subscribers, services and clients, the topics with their types; OpenRTM-aist components with their state, ports and active configuration (null when the agent has no naming service).",
            true,
            json!({"type": "object", "properties": {}, "additionalProperties": false}),
        ),
        tool(
            "echo",
            "Reads a few messages of a topic or data port: up to count messages (default 1, at most 20), waiting at most seconds (default 3, at most 10). Images and point clouds come as sizes only unless summary is false.",
            true,
            json!({"type": "object", "properties": {
                "name": name, "type": ty,
                "count": {"type": "integer", "minimum": 1, "maximum": MAX_COUNT},
                "seconds": {"type": "number", "exclusiveMinimum": 0, "maximum": MAX_SECONDS},
                "summary": {"type": "boolean", "description": "Leave the values out (sizes only)."}
            }, "required": ["name"], "additionalProperties": false}),
        ),
        tool(
            "rate",
            "Measures how often a topic or data port gets messages over seconds (default 3, at most 10): the count, the rate in Hz and the average size in bytes.",
            true,
            json!({"type": "object", "properties": {
                "name": name, "type": ty,
                "seconds": {"type": "number", "exclusiveMinimum": 0, "maximum": MAX_SECONDS}
            }, "required": ["name"], "additionalProperties": false}),
        ),
        tool(
            "get_parameters",
            "Reads parameters of a ROS 2 node (through its get_parameters service), or of an OpenRTM-aist component's active configuration set. A parameter not set is null.",
            true,
            json!({"type": "object", "properties": {
                "node": node,
                "names": {"type": "array", "items": {"type": "string"}, "minItems": 1}
            }, "required": ["node", "names"], "additionalProperties": false}),
        ),
        tool(
            "set_parameters",
            "Sets parameters of a ROS 2 node or of an OpenRTM-aist component's active configuration set. Refused unless the agent was started with --allow-write or --write-topic for the node. Each result is null when set, else the reason.",
            false,
            json!({"type": "object", "properties": {
                "node": node,
                "values": {"type": "object", "description": "Name to value: booleans, numbers, strings or arrays of one of them."}
            }, "required": ["node", "values"], "additionalProperties": false}),
        ),
        tool(
            "call_service",
            "Calls a ROS 2 service and returns its response. Services that only read (lifecycle_msgs GetState and the rcl_interfaces parameter queries, with their type given) are always called; others only with --allow-write or --write-topic for the service.",
            false,
            json!({"type": "object", "properties": {
                "name": {"type": "string", "description": "The service (/add_two_ints)."},
                "type": {"type": "string", "description": "pkg/srv/Name; when left out, the type the server has."},
                "request": {"type": "object", "description": "The request (default: {})."},
                "timeout": {"type": "number", "exclusiveMinimum": 0, "maximum": MAX_TIMEOUT, "description": "Seconds to wait (default 5)."}
            }, "required": ["name"], "additionalProperties": false}),
        ),
        tool(
            "publish",
            "Publishes one message on a ROS 2 topic, or writes one to an OpenRTM-aist data in port. Refused unless the agent was started with --allow-write or --write-topic for the name.",
            false,
            json!({"type": "object", "properties": {
                "name": name, "type": ty,
                "value": {"type": "object", "description": "The message as JSON, field by field."}
            }, "required": ["name", "value"], "additionalProperties": false}),
        ),
        tool(
            "compare_model",
            "Compares a system of an ArchitectTree project with what runs: each part of the system (a part def with parts) is the ROS 2 node of its nodeName attribute or name, else the OpenRTM-aist component of its instanceName or <definition>0, with the topics or data ports of its ports. Lists the expected nodes and the findings: running, notRunning, notInModel, topicMissing, notConnected, portMissing, typeMismatch. The model is read from the server the agent was started with (ARCHITECTTREE_TOKEN for a project that is not public).",
            true,
            json!({"type": "object", "properties": {
                "project": {"type": "string", "description": "owner/slug, or owner/slug@branch."},
                "system": {"type": "string", "description": "The part def that is the system, by name; may be left out when the model has only one."}
            }, "required": ["project"], "additionalProperties": false}),
        ),
    ])
}

/// Whether `name` is an OpenRTM-aist port or component rather than ROS 2.
fn is_rtm(name: &str) -> bool {
    name.ends_with(".rtc") || name.contains(".rtc:")
}

fn str_arg<'a>(args: &'a Map<String, Json>, key: &str) -> Result<&'a str, ToolError> {
    args.get(key)
        .and_then(Json::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| bad(format!("{key} is required")))
}

fn opt_str<'a>(args: &'a Map<String, Json>, key: &str) -> Result<Option<&'a str>, ToolError> {
    match args.get(key) {
        None | Some(Json::Null) => Ok(None),
        Some(Json::String(s)) => Ok(Some(s)),
        Some(_) => Err(bad(format!("{key} is a string"))),
    }
}

fn seconds_arg(
    args: &Map<String, Json>,
    key: &str,
    default: f64,
    max: f64,
) -> Result<f64, ToolError> {
    match args.get(key) {
        None | Some(Json::Null) => Ok(default),
        Some(v) => match v.as_f64() {
            Some(s) if s > 0.0 && s <= max => Ok(s),
            _ => Err(bad(format!("{key} is more than 0 and at most {max}"))),
        },
    }
}

/// Unix time in seconds, to the millisecond.
fn unix(at: SystemTime) -> f64 {
    at.duration_since(SystemTime::UNIX_EPOCH)
        .map(|d| d.as_millis() as f64 / 1000.0)
        .unwrap_or(0.0)
}

impl Mcp {
    /// Answers one JSON-RPC message; `None` for a notification.
    pub async fn handle(&self, message: Json) -> Option<Json> {
        let id = message.get("id").cloned();
        let method = message.get("method").and_then(Json::as_str);
        let Some(id) = id else {
            // Notifications (initialized, cancelled) need nothing.
            return None;
        };
        let Some(method) = method else {
            return Some(rpc_error(id, -32600, "invalid request"));
        };
        let params = message.get("params").cloned().unwrap_or(json!({}));
        let result = match method {
            "initialize" => {
                let asked = params.get("protocolVersion").and_then(Json::as_str);
                let version = asked
                    .filter(|v| PROTOCOL_VERSIONS.contains(v))
                    .unwrap_or(PROTOCOL_VERSIONS[0]);
                json!({
                    "protocolVersion": version,
                    "capabilities": {"tools": {"listChanged": false}},
                    "serverInfo": {
                        "name": "architecttree-link",
                        "title": "ArchitectTree link",
                        "version": env!("CARGO_PKG_VERSION"),
                    },
                    "instructions": INSTRUCTIONS,
                })
            }
            "ping" => json!({}),
            "tools/list" => json!({"tools": tools()}),
            "tools/call" => {
                let name = params.get("name").and_then(Json::as_str).unwrap_or("");
                let empty = Map::new();
                let args = match params.get("arguments") {
                    None | Some(Json::Null) => &empty,
                    Some(Json::Object(m)) => m,
                    Some(_) => return Some(rpc_error(id, -32602, "arguments is an object")),
                };
                let outcome = match name {
                    "graph" => self.graph().await,
                    "echo" => self.echo(args).await,
                    "rate" => self.rate(args).await,
                    "get_parameters" => self.get_parameters(args).await,
                    "set_parameters" => self.set_parameters(args).await,
                    "call_service" => self.call_service(args).await,
                    "publish" => self.publish(args).await,
                    "compare_model" => self.compare_model(args).await,
                    _ => return Some(rpc_error(id, -32602, &format!("no tool {name}"))),
                };
                match outcome {
                    Ok(v) => json!({
                        "content": [{"type": "text", "text": serde_json::to_string_pretty(&v).expect("serializable")}],
                        "structuredContent": v,
                    }),
                    Err(ToolError(m)) => json!({
                        "content": [{"type": "text", "text": m}],
                        "isError": true,
                    }),
                }
            }
            _ => return Some(rpc_error(id, -32601, &format!("no method {method}"))),
        };
        Some(json!({"jsonrpc": "2.0", "id": id, "result": result}))
    }

    fn may_write(&self, name: &str) -> Result<(), ToolError> {
        if self.allow_write || self.write_topics.iter().any(|t| t == name) {
            Ok(())
        } else {
            Err(bad(format!(
                "the agent is read-only: start it with --allow-write, or --write-topic {name}, to write to {name}"
            )))
        }
    }

    fn rtm(&self) -> Result<Arc<dyn Rtm>, ToolError> {
        self.rtm.clone().ok_or_else(|| {
            bad("OpenRTM-aist is off: start the agent with --naming host:port to reach it")
        })
    }

    async fn graph(&self) -> ToolResult {
        let ros2 = self.ros2.clone();
        let ros2 = blocking(move || ros2.graph()).await?;
        let rtm = match self.rtm.clone() {
            Some(r) => Some(blocking(move || r.graph()).await?),
            None => None,
        };
        Ok(json!({"ros2": ros2, "rtm": rtm}))
    }

    /// Subscribes to a topic or port; the messages until `seconds` pass,
    /// `count` come or the subscription ends.
    async fn collect(
        &self,
        args: &Map<String, Json>,
        count: Option<u64>,
        seconds: f64,
        summary: Option<bool>,
    ) -> Result<(String, Vec<Received>), ToolError> {
        let name = str_arg(args, "name")?.to_string();
        let ty = opt_str(args, "type")?.map(str::to_string);
        let mut sub = if is_rtm(&name) {
            let rtm = self.rtm()?;
            blocking(move || rtm.subscribe(&name, summary)).await?
        } else {
            let ros2 = self.ros2.clone();
            blocking(move || ros2.subscribe(&name, ty.as_deref(), summary)).await?
        };
        let deadline = tokio::time::Instant::now() + Duration::from_secs_f64(seconds);
        let mut got = Vec::new();
        while count.is_none_or(|c| (got.len() as u64) < c) {
            match tokio::time::timeout_at(deadline, sub.samples.recv()).await {
                Ok(Some(r)) => got.push(r),
                Ok(None) | Err(_) => break,
            }
        }
        Ok((sub.ty, got))
    }

    async fn echo(&self, args: &Map<String, Json>) -> ToolResult {
        let count = match args.get("count") {
            None | Some(Json::Null) => 1,
            Some(v) => match v.as_u64() {
                Some(c) if (1..=MAX_COUNT).contains(&c) => c,
                _ => return Err(bad(format!("count is from 1 to {MAX_COUNT}"))),
            },
        };
        let seconds = seconds_arg(args, "seconds", DEFAULT_ECHO_SECONDS, MAX_SECONDS)?;
        let summary = match args.get("summary") {
            None | Some(Json::Null) => None,
            Some(Json::Bool(b)) => Some(*b),
            Some(_) => return Err(bad("summary is true or false")),
        };
        let (ty, got) = self.collect(args, Some(count), seconds, summary).await?;
        let messages: Vec<Json> = got
            .into_iter()
            .map(|r| match r.value {
                Some(v) => json!({"t": unix(r.at), "value": v}),
                None => json!({"t": unix(r.at), "size": r.size}),
            })
            .collect();
        Ok(json!({"type": ty, "messages": messages}))
    }

    async fn rate(&self, args: &Map<String, Json>) -> ToolResult {
        let seconds = seconds_arg(args, "seconds", DEFAULT_RATE_SECONDS, MAX_SECONDS)?;
        let (ty, got) = self.collect(args, None, seconds, Some(true)).await?;
        let over = seconds;
        let n = got.len() as f64;
        let bytes = if got.is_empty() {
            0.0
        } else {
            got.iter().map(|r| r.size as f64).sum::<f64>() / n
        };
        Ok(json!({
            "type": ty,
            "messages": got.len(),
            "seconds": over,
            "hz": n / over,
            "averageBytes": bytes,
        }))
    }

    async fn get_parameters(&self, args: &Map<String, Json>) -> ToolResult {
        let node = str_arg(args, "node")?.to_string();
        let names: Vec<String> = args
            .get("names")
            .and_then(Json::as_array)
            .and_then(|a| a.iter().map(|n| n.as_str().map(str::to_string)).collect())
            .filter(|n: &Vec<String>| !n.is_empty())
            .ok_or_else(|| bad("names is a list of parameter names"))?;
        let values = if is_rtm(&node) {
            let rtm = self.rtm()?;
            blocking(move || rtm.get_config(&node, &names)).await?
        } else {
            let ros2 = self.ros2.clone();
            blocking(move || {
                let response = ros2.call(
                    &format!("{node}/get_parameters"),
                    Some(params::GET_TYPE),
                    &params::get_request(&names),
                    Duration::from_secs_f64(DEFAULT_TIMEOUT),
                )?;
                params::get_response(&names, &response)
            })
            .await?
        };
        Ok(json!({"values": values}))
    }

    async fn set_parameters(&self, args: &Map<String, Json>) -> ToolResult {
        let node = str_arg(args, "node")?.to_string();
        let values: BTreeMap<String, Json> = match args.get("values") {
            Some(Json::Object(m)) if !m.is_empty() => {
                m.iter().map(|(k, v)| (k.clone(), v.clone())).collect()
            }
            _ => return Err(bad("values is an object of names to values")),
        };
        self.may_write(&node)?;
        let results = if is_rtm(&node) {
            let rtm = self.rtm()?;
            blocking(move || rtm.set_config(&node, &values)).await?
        } else {
            let request = params::set_request(&values)?;
            let names: Vec<String> = values.into_keys().collect();
            let ros2 = self.ros2.clone();
            blocking(move || {
                let response = ros2.call(
                    &format!("{node}/set_parameters"),
                    Some(params::SET_TYPE),
                    &request,
                    Duration::from_secs_f64(DEFAULT_TIMEOUT),
                )?;
                params::set_response(&names, &response)
            })
            .await?
        };
        Ok(json!({"results": results}))
    }

    async fn call_service(&self, args: &Map<String, Json>) -> ToolResult {
        let name = str_arg(args, "name")?.to_string();
        let ty = opt_str(args, "type")?.map(str::to_string);
        if !ty
            .as_deref()
            .is_some_and(|t| READ_ONLY_SERVICES.contains(&t))
        {
            self.may_write(&name)?;
        }
        let request = match args.get("request") {
            None | Some(Json::Null) => json!({}),
            Some(v @ Json::Object(_)) => v.clone(),
            Some(_) => return Err(bad("request is an object")),
        };
        let timeout = seconds_arg(args, "timeout", DEFAULT_TIMEOUT, MAX_TIMEOUT)?;
        let ros2 = self.ros2.clone();
        let response = blocking(move || {
            ros2.call(
                &name,
                ty.as_deref(),
                &request,
                Duration::from_secs_f64(timeout),
            )
        })
        .await?;
        Ok(json!({"response": response}))
    }

    async fn compare_model(&self, args: &Map<String, Json>) -> ToolResult {
        let project = str_arg(args, "project")?.to_string();
        if !valid_project(&project) {
            return Err(bad("project is owner/slug or owner/slug@branch"));
        }
        let system = opt_str(args, "system")?.map(str::to_string);
        let models = self.models.clone();
        let p = project.clone();
        let model = blocking(move || models.generation_model(&p)).await?;
        let (system, expected) = binding::expected_nodes(&model, system.as_deref())?;
        let ros2 = self.ros2.clone();
        let graph = blocking(move || ros2.graph()).await?;
        let rtm = match self.rtm.clone() {
            Some(r) => Some(blocking(move || r.graph()).await?),
            None => None,
        };
        let findings = binding::compare(&expected, &graph, rtm.as_ref());
        let count = |k: &str| {
            findings
                .iter()
                .filter(|f| serde_json::to_value(f).ok().is_some_and(|v| v["kind"] == k))
                .count()
        };
        let summary = json!({
            "parts": expected.len(),
            "running": count("running"),
            "notRunning": count("notRunning"),
            "notInModel": count("notInModel"),
            "differences": count("topicMissing") + count("notConnected") + count("portMissing") + count("typeMismatch"),
        });
        Ok(json!({
            "project": project,
            "system": system,
            "summary": summary,
            "findings": findings,
            "expected": expected,
        }))
    }

    async fn publish(&self, args: &Map<String, Json>) -> ToolResult {
        let name = str_arg(args, "name")?.to_string();
        let ty = opt_str(args, "type")?.map(str::to_string);
        let value = match args.get("value") {
            Some(v @ Json::Object(_)) => v.clone(),
            _ => return Err(bad("value is the message as an object")),
        };
        self.may_write(&name)?;
        if is_rtm(&name) {
            let rtm = self.rtm()?;
            blocking(move || rtm.publish(&name, &value)).await?;
        } else {
            let ros2 = self.ros2.clone();
            blocking(move || ros2.publish(&name, ty.as_deref(), &value)).await?;
        }
        Ok(json!({"published": true}))
    }
}
