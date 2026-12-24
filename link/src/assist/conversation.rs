//! The conversation loop: the model answers, the tools it calls are
//! called and their results given back, until it answers without calling
//! any (or the turns run out). The evaluation and the editor's AI panel
//! go through this same loop, so what is measured is what is used.

use std::time::{Duration, Instant};

use serde::Serialize;
use serde_json::Value as Json;

use super::llm::{Llm, Message};
use super::tools::{Tools, check_arguments};

/// The most turns (model answers) of one conversation when not told.
pub const DEFAULT_MAX_TURNS: usize = 24;
/// The longest tool result given to the model, in characters; the rest is
/// cut with a note, so a large model does not push the guide out of the
/// context.
pub const MAX_RESULT_CHARS: usize = 24_000;

/// Why a conversation ended when the person stopped it.
pub const STOPPED: &str = "stopped";

/// What the conversation is about.
#[derive(Debug, Clone, Default, PartialEq, serde::Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Context {
    /// The project to work on (`owner/slug` or `owner/slug@branch`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    /// The diagram open in the editor (its id).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diagram: Option<String>,
    /// The elements selected in the editor (their ids).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub selection: Vec<String>,
}

/// What a conversation tells as it goes (the editor's AI panel shows it),
/// and whether to stop.
pub trait Events {
    /// A piece of the model's text.
    fn delta(&mut self, _text: &str) {}
    /// A tool call, made or refused.
    fn step(&mut self, _step: &Step) {}
    /// Whether the person asked to stop.
    fn cancelled(&self) -> bool {
        false
    }
}

/// Tells nothing and never stops.
pub struct Quiet;

impl Events for Quiet {}

/// The setting of a conversation.
pub struct Setup<'a> {
    /// The model.
    pub llm: &'a dyn Llm,
    /// Where tools are called.
    pub tools: &'a dyn Tools,
    /// The tool definitions offered (already narrowed by the profile).
    pub definitions: &'a [Json],
    /// The guide (instructions).
    pub guide: &'a str,
    /// The most turns.
    pub max_turns: usize,
}

/// One tool call of a conversation.
#[derive(Debug, Clone, Serialize)]
pub struct Step {
    /// The tool's name, as the model wrote it.
    pub tool: String,
    /// The arguments (null when the model's were not JSON).
    pub arguments: Json,
    /// The result (cut), or the reason the call was refused.
    pub result: String,
    /// Whether the tool said it failed.
    pub is_error: bool,
    /// Why the call was not made: an unknown tool, arguments that are not
    /// JSON or do not fit the tool's schema. Counted as the model's
    /// mistakes in calling tools.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub call_error: Option<String>,
}

/// How a conversation went.
#[derive(Debug, Clone, Default, Serialize)]
pub struct Transcript {
    /// The model's last answer.
    pub answer: String,
    /// The tool calls, in order.
    pub steps: Vec<Step>,
    /// How many times the model was asked.
    pub turns: usize,
    /// Tokens read, all turns.
    pub prompt_tokens: u64,
    /// Tokens written, all turns.
    pub output_tokens: u64,
    /// Time spent writing them.
    #[serde(with = "seconds")]
    pub generation: Duration,
    /// Time the whole conversation took.
    #[serde(with = "seconds")]
    pub elapsed: Duration,
    /// Why it ended before the model finished: turns ran out, or the
    /// model or the server could not be reached.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stopped: Option<String>,
}

impl Transcript {
    /// The calls the model got wrong (see [`Step::call_error`]).
    pub fn call_errors(&self) -> usize {
        self.steps.iter().filter(|s| s.call_error.is_some()).count()
    }

    /// Tokens written a second, when known.
    pub fn tokens_per_second(&self) -> Option<f64> {
        let s = self.generation.as_secs_f64();
        (s > 0.0).then_some(self.output_tokens as f64 / s)
    }
}

mod seconds {
    use std::time::Duration;

    pub fn serialize<S: serde::Serializer>(d: &Duration, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_f64((d.as_secs_f64() * 1000.0).round() / 1000.0)
    }
}

/// The system message: the guide, and what the conversation is about.
pub fn system_message(guide: &str, context: &Context) -> String {
    let mut m = guide.to_string();
    if let Some(p) = &context.project {
        m.push_str(&format!(
            "\n\nThe project to work on is {p}: pass \"{p}\" as the project argument of the tools."
        ));
    }
    if let Some(d) = &context.diagram {
        m.push_str(&format!(
            "\n\nThe diagram open in the editor is {d} (its id)."
        ));
    }
    if !context.selection.is_empty() {
        m.push_str(&format!(
            "\n\nThese elements are selected in the editor: {} (ids). \"This\" or \"these\" in the request mean them.",
            context.selection.join(", ")
        ));
    }
    m
}

/// Cuts `text` to [`MAX_RESULT_CHARS`].
pub fn cut(text: &str) -> String {
    if text.chars().count() <= MAX_RESULT_CHARS {
        return text.to_string();
    }
    let kept: String = text.chars().take(MAX_RESULT_CHARS).collect();
    format!(
        "{kept}\n[... cut: the result was longer. Read less at a time, e.g. read_model with root, types or limit.]"
    )
}

/// Runs a conversation on `request` and returns how it went.
pub fn run(setup: &Setup<'_>, context: &Context, request: &str) -> Transcript {
    run_with(setup, context, request, &mut Quiet)
}

/// Runs a conversation, telling `events` its text and tool calls as they
/// come, and stopping when `events` asks to.
pub fn run_with(
    setup: &Setup<'_>,
    context: &Context,
    request: &str,
    events: &mut dyn Events,
) -> Transcript {
    let started = Instant::now();
    let mut transcript = Transcript::default();
    let mut messages = vec![
        Message::System(system_message(setup.guide, context)),
        Message::User(request.to_string()),
    ];
    loop {
        if events.cancelled() {
            transcript.stopped = Some(STOPPED.to_string());
            break;
        }
        if transcript.turns >= setup.max_turns {
            transcript.stopped = Some(format!("no answer after {} turns", setup.max_turns));
            break;
        }
        transcript.turns += 1;
        let reply = setup
            .llm
            .chat_stream(&messages, setup.definitions, &mut |text| {
                events.delta(text);
                !events.cancelled()
            });
        let reply = match reply {
            Ok(r) => r,
            Err(_) if events.cancelled() => {
                transcript.stopped = Some(STOPPED.to_string());
                break;
            }
            Err(e) => {
                transcript.stopped = Some(format!("the model failed: {e:#}"));
                break;
            }
        };
        transcript.prompt_tokens += reply.prompt_tokens;
        transcript.output_tokens += reply.output_tokens;
        transcript.generation += reply.generation;
        transcript.answer = reply.content.clone();
        if reply.tool_calls.is_empty() {
            break;
        }
        messages.push(Message::Assistant {
            content: reply.content.clone(),
            tool_calls: reply.tool_calls.clone(),
        });
        let mut failed = None;
        for call in &reply.tool_calls {
            if events.cancelled() {
                // The calls left are answered so the model could go on.
                messages.push(Message::Tool {
                    name: call.name.clone(),
                    content: "Not called: the person stopped the conversation.".to_string(),
                });
                continue;
            }
            let step = call_tool(setup, &call.name, &call.arguments, call.raw.as_deref());
            let step = match step {
                Ok(s) => s,
                Err(e) => {
                    failed = Some(format!("the server failed: {e:#}"));
                    break;
                }
            };
            messages.push(Message::Tool {
                name: call.name.clone(),
                content: step.result.clone(),
            });
            events.step(&step);
            transcript.steps.push(step);
        }
        if failed.is_some() {
            transcript.stopped = failed;
            break;
        }
    }
    transcript.elapsed = started.elapsed();
    transcript
}

fn call_tool(
    setup: &Setup<'_>,
    name: &str,
    arguments: &Json,
    raw: Option<&str>,
) -> anyhow::Result<Step> {
    let refuse = |why: String| Step {
        tool: name.to_string(),
        arguments: arguments.clone(),
        result: why.clone(),
        is_error: true,
        call_error: Some(why),
    };
    let Some(definition) = setup.definitions.iter().find(|d| d["name"] == name) else {
        let names: Vec<&str> = setup
            .definitions
            .iter()
            .filter_map(|d| d["name"].as_str())
            .collect();
        return Ok(refuse(format!(
            "There is no tool {name}. The tools are: {}.",
            names.join(", ")
        )));
    };
    if let Some(raw) = raw {
        return Ok(refuse(format!(
            "The arguments are not JSON: {}",
            raw.chars().take(200).collect::<String>()
        )));
    }
    if let Err(why) = check_arguments(definition, arguments) {
        return Ok(refuse(why));
    }
    let output = setup.tools.call(name, arguments)?;
    Ok(Step {
        tool: name.to_string(),
        arguments: arguments.clone(),
        result: cut(&output.text),
        is_error: output.is_error,
        call_error: None,
    })
}
