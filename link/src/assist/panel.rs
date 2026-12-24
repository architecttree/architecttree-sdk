//! The editor's AI panel (docs/design/local-llm.md of ArchitectTree,
//! 23e): a request from the browser, with what the editor shows, answered
//! through the same conversation loop as the evaluation. The personal
//! access token stays here; the browser never sees it. With `branch`, the
//! work is done on a new branch and what changed is opened as a change
//! proposal.

use std::io::Write as _;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::Context as _;
use serde_json::{Value as Json, json};

use super::conversation::{self, Context, Events, Setup, Transcript};
use super::guide::{GUIDE, GUIDE_PROMPT};
use super::llm::Llm;
use super::tools::{Profile, Tools};

/// The tools that change a model: a branch with a successful call of one
/// of them is proposed.
pub const WRITE_TOOLS: &[&str] = &["edit_model", "import_sysml"];

/// The assistant of the agent, when started with `--assist`.
pub struct Assistant {
    /// The model (Ollama).
    pub llm: Box<dyn Llm + Send + Sync>,
    /// The server's MCP, with the token.
    pub tools: Box<dyn Tools + Send + Sync>,
    /// The server the tools reach (`https://architecttree.com`): only the
    /// editor of that server may ask.
    pub server: String,
    /// The model's name, as the editor shows it.
    pub model: String,
    /// The tools offered.
    pub profile: Profile,
    /// The most turns of one conversation.
    pub max_turns: usize,
    /// Where conversations are kept (JSONL, one file a day); none: kept
    /// nowhere.
    pub log_dir: Option<PathBuf>,
}

/// What the editor asks.
#[derive(Debug, Clone, Default)]
pub struct Request {
    /// The request, as the person wrote it.
    pub text: String,
    /// What the editor shows.
    pub context: Context,
    /// Work on a new branch and propose the changes.
    pub branch: bool,
}

/// How a request was answered.
#[derive(Debug, Clone, Default)]
pub struct Outcome {
    /// The conversation.
    pub transcript: Transcript,
    /// The branch made (`owner/slug@name`), with `branch`.
    pub branch: Option<String>,
    /// The number of the change proposal opened, when the branch changed.
    pub proposal: Option<u64>,
}

/// `origin` and `server` name the same site (a trailing slash aside).
pub fn same_site(origin: &str, server: &str) -> bool {
    origin.trim_end_matches('/') == server.trim_end_matches('/')
}

fn secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// The title of the proposal: `AI: ` and the request's first line, cut.
pub fn proposal_title(request: &str) -> String {
    let line = request.lines().next().unwrap_or_default().trim();
    let cut: String = line.chars().take(80).collect();
    if cut.chars().count() < line.chars().count() {
        format!("AI: {cut}…")
    } else {
        format!("AI: {cut}")
    }
}

impl Assistant {
    /// The model's name and the server, for `hello`.
    pub fn describe(&self) -> (String, String) {
        (
            self.model.clone(),
            self.server.trim_end_matches('/').to_string(),
        )
    }

    fn tool_json(&self, name: &str, arguments: Json) -> anyhow::Result<Json> {
        let out = self.tools.call(name, &arguments)?;
        anyhow::ensure!(!out.is_error, "{name}: {}", out.text);
        serde_json::from_str(&out.text).with_context(|| format!("{name}: {}", out.text))
    }

    /// Answers `request`, telling `events` how it goes. An `Err` is a
    /// failure before or after the conversation (the server's tools, the
    /// branch, the proposal); the conversation's own end is in the
    /// transcript.
    pub fn answer(&self, request: &Request, events: &mut dyn Events) -> anyhow::Result<Outcome> {
        let guide = self
            .tools
            .prompt(GUIDE_PROMPT)?
            .unwrap_or_else(|| GUIDE.to_string());
        let definitions = self.profile.select(&self.tools.list()?);
        let mut context = request.context.clone();
        let base = context.project.clone();
        let mut branch = None;
        if request.branch
            && let Some(project) = base.as_deref().filter(|p| !p.contains('@'))
        {
            let name = crate::eval::run_id(secs()).replacen("ev", "ai-", 1);
            let made =
                self.tool_json("create_branch", json!({"project": project, "name": name}))?;
            let full = made["branch"]
                .as_str()
                .context("create_branch gave no branch")?
                .to_string();
            context.project = Some(full.clone());
            branch = Some(full);
        }
        let setup = Setup {
            llm: self.llm.as_ref(),
            tools: self.tools.as_ref(),
            definitions: &definitions,
            guide: &guide,
            max_turns: self.max_turns,
        };
        let transcript = conversation::run_with(&setup, &context, &request.text, events);
        let changed = transcript.steps.iter().any(|s| {
            WRITE_TOOLS.contains(&s.tool.as_str()) && !s.is_error && s.call_error.is_none()
        });
        let mut proposal = None;
        if let (Some(source), Some(project), true) = (&branch, &base, changed) {
            let body = format!(
                "{}\n\n_Made in the AI panel with {} (architecttree-link)._",
                transcript.answer.trim(),
                self.model
            );
            let made = self.tool_json(
                "create_proposal",
                json!({"project": project, "source": source,
                       "title": proposal_title(&request.text), "body": body}),
            )?;
            proposal = made["number"].as_u64();
        }
        if let Some(dir) = &self.log_dir
            && let Err(e) = self.log(dir, request, &context, &transcript)
        {
            eprintln!("architecttree-link: keeping the conversation: {e:#}");
        }
        Ok(Outcome {
            transcript,
            branch,
            proposal,
        })
    }

    /// Adds the conversation to the day's file in `dir`.
    fn log(
        &self,
        dir: &std::path::Path,
        request: &Request,
        context: &Context,
        transcript: &Transcript,
    ) -> anyhow::Result<()> {
        std::fs::create_dir_all(dir)?;
        let time = crate::eval::rfc3339(secs());
        let path = dir.join(format!("assist-{}.jsonl", &time[..10]));
        let line = json!({
            "time": time,
            "model": self.model,
            "server": self.server,
            "project": context.project,
            "diagram": context.diagram,
            "selection": context.selection,
            "request": request.text,
            "transcript": transcript,
        });
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .with_context(|| path.display().to_string())?;
        writeln!(file, "{line}")?;
        Ok(())
    }
}
