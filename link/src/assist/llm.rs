//! The language model: Ollama's `/api/chat` with tool calls
//! (<https://github.com/ollama/ollama/blob/main/docs/api.md>), one
//! request a turn: whole for the evaluation, streamed for the editor's
//! AI panel.

use std::time::Duration;

use serde_json::{Value as Json, json};

/// The context length asked for when not told. Ollama's default is much
/// shorter and cuts what does not fit without saying so: the tool
/// definitions and the guide alone are several thousand tokens.
pub const DEFAULT_NUM_CTX: u32 = 32768;
/// Where Ollama listens by default.
pub const DEFAULT_OLLAMA: &str = "http://127.0.0.1:11434";

/// One message of a conversation.
#[derive(Debug, Clone, PartialEq)]
pub enum Message {
    /// The instructions.
    System(String),
    /// What the person asked.
    User(String),
    /// The model's answer and the tools it called.
    Assistant {
        /// The text (may be empty when it only calls tools).
        content: String,
        /// The tool calls, in order.
        tool_calls: Vec<ToolCall>,
    },
    /// A tool's result.
    Tool {
        /// The tool's name.
        name: String,
        /// The result, as text.
        content: String,
    },
}

impl Message {
    /// The message as Ollama takes it.
    pub fn to_json(&self) -> Json {
        match self {
            Message::System(c) => json!({"role": "system", "content": c}),
            Message::User(c) => json!({"role": "user", "content": c}),
            Message::Assistant {
                content,
                tool_calls,
            } => {
                let mut m = json!({"role": "assistant", "content": content});
                if !tool_calls.is_empty() {
                    m["tool_calls"] = tool_calls
                        .iter()
                        .map(|c| json!({"function": {"name": c.name, "arguments": c.arguments}}))
                        .collect();
                }
                m
            }
            Message::Tool { name, content } => {
                json!({"role": "tool", "tool_name": name, "content": content})
            }
        }
    }
}

/// A tool the model asked to call.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolCall {
    /// The tool's name.
    pub name: String,
    /// The arguments; [`Json::Null`] when the model gave something that
    /// is not JSON (then [`ToolCall::raw`] has it).
    pub arguments: Json,
    /// The arguments as the model wrote them, when they were not JSON.
    pub raw: Option<String>,
}

/// What the model answered in one turn.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Reply {
    /// The text.
    pub content: String,
    /// The tools it asked to call.
    pub tool_calls: Vec<ToolCall>,
    /// Tokens read (the prompt).
    pub prompt_tokens: u64,
    /// Tokens written.
    pub output_tokens: u64,
    /// How long writing them took.
    pub generation: Duration,
}

/// A language model that can call tools.
pub trait Llm {
    /// The model's next turn after `messages`, with `tools` (MCP tool
    /// definitions: name, description, inputSchema) to choose from.
    fn chat(&self, messages: &[Message], tools: &[Json]) -> anyhow::Result<Reply>;

    /// The same turn, giving the text to `on_text` piece by piece as it
    /// is written; `on_text` answers false to stop (then an `Err`). By
    /// default the whole text at once.
    fn chat_stream(
        &self,
        messages: &[Message],
        tools: &[Json],
        on_text: &mut dyn FnMut(&str) -> bool,
    ) -> anyhow::Result<Reply> {
        let reply = self.chat(messages, tools)?;
        if !reply.content.is_empty() && !on_text(&reply.content) {
            anyhow::bail!("stopped");
        }
        Ok(reply)
    }
}

/// A model served by Ollama.
pub struct Ollama {
    url: String,
    model: String,
    num_ctx: u32,
    temperature: Option<f64>,
    agent: ureq::Agent,
}

impl Ollama {
    /// `model` (as `ollama list` names it) on the Ollama at `url`, with a
    /// context of `num_ctx` tokens.
    pub fn new(url: &str, model: &str, num_ctx: u32) -> Ollama {
        let agent = ureq::Agent::config_builder()
            .http_status_as_error(false)
            // A large model on a long conversation can take minutes a turn.
            .timeout_global(Some(Duration::from_secs(900)))
            .build()
            .new_agent();
        Ollama {
            url: url.trim_end_matches('/').to_string(),
            model: model.to_string(),
            num_ctx,
            temperature: None,
            agent,
        }
    }

    /// Samples at `temperature` instead of the model's default.
    pub fn with_temperature(mut self, temperature: Option<f64>) -> Ollama {
        self.temperature = temperature;
        self
    }

    /// The request body for `messages` and `tools`, not streamed.
    pub fn request(&self, messages: &[Message], tools: &[Json]) -> Json {
        self.body(messages, tools, false)
    }

    fn body(&self, messages: &[Message], tools: &[Json], stream: bool) -> Json {
        let mut options = json!({"num_ctx": self.num_ctx});
        if let Some(t) = self.temperature {
            options["temperature"] = json!(t);
        }
        json!({
            "model": self.model,
            "messages": messages.iter().map(Message::to_json).collect::<Vec<_>>(),
            "tools": tools.iter().map(ollama_tool).collect::<Vec<_>>(),
            "stream": stream,
            "options": options,
        })
    }

    /// What the loaded models take in memory (`/api/ps`): name, size and
    /// the part of it on the GPU, in bytes. Empty when it cannot be read.
    pub fn loaded(&self) -> Vec<(String, u64, u64)> {
        let Ok(mut r) = self.agent.get(format!("{}/api/ps", self.url)).call() else {
            return Vec::new();
        };
        let Ok(text) = r.body_mut().read_to_string() else {
            return Vec::new();
        };
        let Ok(body) = serde_json::from_str::<Json>(&text) else {
            return Vec::new();
        };
        body["models"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|m| {
                (
                    m["name"].as_str().unwrap_or_default().to_string(),
                    m["size"].as_u64().unwrap_or(0),
                    m["size_vram"].as_u64().unwrap_or(0),
                )
            })
            .collect()
    }
}

/// An MCP tool definition as Ollama (and OpenAI) take it.
pub fn ollama_tool(tool: &Json) -> Json {
    json!({
        "type": "function",
        "function": {
            "name": tool["name"],
            "description": tool["description"],
            "parameters": tool.get("inputSchema").cloned().unwrap_or(json!({"type": "object"})),
        }
    })
}

/// Ollama's answer to `/api/chat` as a [`Reply`].
pub fn parse_reply(body: &Json) -> anyhow::Result<Reply> {
    let message = body
        .get("message")
        .ok_or_else(|| anyhow::anyhow!("no message in the answer: {body}"))?;
    let tool_calls = message["tool_calls"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|c| {
            let f = &c["function"];
            let name = f["name"].as_str().unwrap_or_default().to_string();
            match &f["arguments"] {
                // Some models write the arguments as a JSON string.
                Json::String(s) => match serde_json::from_str::<Json>(s) {
                    Ok(v) => ToolCall {
                        name,
                        arguments: v,
                        raw: None,
                    },
                    Err(_) => ToolCall {
                        name,
                        arguments: Json::Null,
                        raw: Some(s.clone()),
                    },
                },
                Json::Null => ToolCall {
                    name,
                    arguments: json!({}),
                    raw: None,
                },
                v => ToolCall {
                    name,
                    arguments: v.clone(),
                    raw: None,
                },
            }
        })
        .collect();
    Ok(Reply {
        content: message["content"].as_str().unwrap_or_default().to_string(),
        tool_calls,
        prompt_tokens: body["prompt_eval_count"].as_u64().unwrap_or(0),
        output_tokens: body["eval_count"].as_u64().unwrap_or(0),
        generation: Duration::from_nanos(body["eval_duration"].as_u64().unwrap_or(0)),
    })
}

/// Adds a piece of a streamed answer (one line of Ollama's) to `reply`:
/// its text, tool calls and, on the last piece, the counts. The piece's
/// text, and whether it was the last.
pub fn add_piece(reply: &mut Reply, piece: &Json) -> anyhow::Result<(String, bool)> {
    if let Some(e) = piece.get("error") {
        anyhow::bail!("{}", e.as_str().unwrap_or(&e.to_string()));
    }
    let part = parse_reply(piece)?;
    reply.content.push_str(&part.content);
    reply.tool_calls.extend(part.tool_calls);
    reply.prompt_tokens += part.prompt_tokens;
    reply.output_tokens += part.output_tokens;
    reply.generation += part.generation;
    Ok((part.content, piece["done"] == true))
}

impl Ollama {
    fn post(
        &self,
        messages: &[Message],
        tools: &[Json],
        stream: bool,
    ) -> anyhow::Result<ureq::http::Response<ureq::Body>> {
        let url = format!("{}/api/chat", self.url);
        let mut response = self
            .agent
            .post(&url)
            .header("Content-Type", "application/json")
            .send(self.body(messages, tools, stream).to_string())
            .map_err(|e| anyhow::anyhow!("{url}: {e} (is Ollama running?)"))?;
        let status = response.status();
        if !status.is_success() {
            let body = response.body_mut().read_to_string().unwrap_or_default();
            let hint = if status == 404 {
                format!(" (is the model pulled? ollama pull {})", self.model)
            } else {
                String::new()
            };
            anyhow::bail!("{url}: HTTP {status}: {body}{hint}");
        }
        Ok(response)
    }
}

impl Llm for Ollama {
    fn chat(&self, messages: &[Message], tools: &[Json]) -> anyhow::Result<Reply> {
        let mut response = self.post(messages, tools, false)?;
        let body = response
            .body_mut()
            .with_config()
            .limit(64 * 1024 * 1024)
            .read_to_string()?;
        parse_reply(&serde_json::from_str(&body)?)
    }

    fn chat_stream(
        &self,
        messages: &[Message],
        tools: &[Json],
        on_text: &mut dyn FnMut(&str) -> bool,
    ) -> anyhow::Result<Reply> {
        use std::io::BufRead as _;
        let response = self.post(messages, tools, true)?;
        let reader = std::io::BufReader::new(response.into_body().into_reader());
        let mut reply = Reply::default();
        for line in reader.lines() {
            let line = line?;
            if line.trim().is_empty() {
                continue;
            }
            let (text, done) = add_piece(&mut reply, &serde_json::from_str(&line)?)?;
            // Dropping the response closes the connection: Ollama stops.
            if !text.is_empty() && !on_text(&text) {
                anyhow::bail!("stopped");
            }
            if done {
                break;
            }
        }
        Ok(reply)
    }
}
