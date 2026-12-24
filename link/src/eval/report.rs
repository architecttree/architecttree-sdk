//! The result of a run: JSON with everything, and a Markdown table to
//! read and paste.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use serde::Serialize;

use super::run::CaseResult;

/// What was measured and how.
#[derive(Debug, Clone, Serialize)]
pub struct Settings {
    /// The model, as Ollama names it.
    pub model: String,
    /// The tool profile.
    pub profile: String,
    /// The context length asked for.
    pub num_ctx: u32,
    /// The temperature, when set.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub temperature: Option<f64>,
    /// The languages of the requests.
    pub langs: Vec<String>,
    /// Rounds.
    pub repeat: usize,
    /// The server, and its name and version.
    pub server: String,
    /// Where the guide came from (`server` or `built-in`).
    pub guide: String,
    /// The agent's version.
    pub agent: String,
    /// The case set's fingerprint and size.
    pub cases: String,
    /// When the run started (UTC, RFC 3339).
    pub started: String,
    /// The run's id (the start of its projects' slugs).
    pub run_id: String,
}

/// Memory a loaded model took, from Ollama's `/api/ps`.
#[derive(Debug, Clone, Serialize)]
pub struct Memory {
    /// The model.
    pub name: String,
    /// Bytes in all.
    pub size: u64,
    /// Bytes on the GPU.
    pub size_vram: u64,
}

/// A whole run.
#[derive(Debug, Clone, Serialize)]
pub struct Report {
    /// How it was run.
    pub settings: Settings,
    /// The loaded models at the end.
    pub memory: Vec<Memory>,
    /// Pass rates and the rest, by category, and `all`.
    pub summary: BTreeMap<String, Summary>,
    /// Each case.
    pub results: Vec<CaseResult>,
}

/// Figures of a group of results.
#[derive(Debug, Clone, Default, Serialize, PartialEq)]
pub struct Summary {
    /// Results.
    pub total: usize,
    /// Passed.
    pub passed: usize,
    /// Tool calls the model got wrong (unknown tool, bad arguments).
    pub call_errors: usize,
    /// Tool calls made, all results.
    pub tool_calls: usize,
    /// Conversations that stopped before the model finished.
    pub stopped: usize,
    /// Seconds, all results.
    pub seconds: f64,
    /// Tokens written, all results.
    pub output_tokens: u64,
    /// Seconds spent writing them.
    pub generation_seconds: f64,
}

impl Summary {
    fn add(&mut self, r: &CaseResult) {
        self.total += 1;
        self.passed += usize::from(r.passed);
        if let Some(t) = &r.transcript {
            self.call_errors += t.call_errors();
            self.tool_calls += t.steps.len();
            self.stopped += usize::from(t.stopped.is_some());
            self.seconds += t.elapsed.as_secs_f64();
            self.output_tokens += t.output_tokens;
            self.generation_seconds += t.generation.as_secs_f64();
        }
    }

    /// The pass rate in percent.
    pub fn rate(&self) -> f64 {
        if self.total == 0 {
            0.0
        } else {
            100.0 * self.passed as f64 / self.total as f64
        }
    }
}

/// Figures by category, and `all` for everything.
pub fn summarize(results: &[CaseResult]) -> BTreeMap<String, Summary> {
    let mut by: BTreeMap<String, Summary> = BTreeMap::new();
    for r in results {
        by.entry(r.category.clone()).or_default().add(r);
        by.entry("all".to_string()).or_default().add(r);
    }
    by
}

/// The pass rate of each case over its rounds and languages: how much a
/// case's result varies.
fn per_case(results: &[CaseResult]) -> BTreeMap<(String, String), (usize, usize)> {
    let mut by = BTreeMap::new();
    for r in results {
        let e = by
            .entry((r.category.clone(), r.id.clone()))
            .or_insert((0, 0));
        e.0 += usize::from(r.passed);
        e.1 += 1;
    }
    by
}

fn row(name: &str, s: &Summary) -> String {
    let n = s.total.max(1) as f64;
    let tps = if s.generation_seconds > 0.0 {
        format!("{:.1}", s.output_tokens as f64 / s.generation_seconds)
    } else {
        "–".to_string()
    };
    format!(
        "| {name} | {}/{} | {:.0}% | {} | {:.1} | {} | {:.0} | {tps} |\n",
        s.passed,
        s.total,
        s.rate(),
        s.call_errors,
        s.tool_calls as f64 / n,
        s.stopped,
        s.seconds / n,
    )
}

/// The report as Markdown.
pub fn markdown(report: &Report) -> String {
    let s = &report.settings;
    let mut out = String::new();
    let _ = writeln!(out, "# Evaluation: {} ({})\n", s.model, s.profile);
    let _ = writeln!(
        out,
        "- Started {} (run `{}`), agent {}, server {}, guide {}",
        s.started, s.run_id, s.agent, s.server, s.guide
    );
    let _ = writeln!(
        out,
        "- num_ctx {}, temperature {}, languages {}, {} round(s), cases {}",
        s.num_ctx,
        s.temperature
            .map(|t| t.to_string())
            .unwrap_or_else(|| "default".into()),
        s.langs.join(", "),
        s.repeat,
        s.cases
    );
    for m in &report.memory {
        let _ = writeln!(
            out,
            "- Memory: {} {:.1} GB ({:.1} GB on the GPU)",
            m.name,
            m.size as f64 / 1e9,
            m.size_vram as f64 / 1e9
        );
    }
    out.push_str(
        "\n| Category | Passed | Rate | Call errors | Tool calls / case | Stopped | Seconds / case | Tokens / s |\n\
         |---|---|---|---|---|---|---|---|\n",
    );
    for (name, summary) in &report.summary {
        if name != "all" {
            out.push_str(&row(name, summary));
        }
    }
    if let Some(all) = report.summary.get("all") {
        out.push_str(&row("**all**", all));
    }
    let varying: Vec<_> = per_case(&report.results)
        .into_iter()
        .filter(|(_, (p, n))| *p > 0 && p < n)
        .collect();
    if !varying.is_empty() {
        out.push_str("\n## Cases that passed only sometimes\n\n");
        for ((category, id), (p, n)) in varying {
            let _ = writeln!(out, "- {category}/{id}: {p}/{n}");
        }
    }
    let failed: Vec<_> = report.results.iter().filter(|r| !r.passed).collect();
    if !failed.is_empty() {
        out.push_str("\n## Failures\n\n");
        for r in failed {
            let _ = writeln!(
                out,
                "- {}/{} ({}, round {}, {}): {}",
                r.category,
                r.id,
                r.lang,
                r.round,
                r.project,
                r.failures.join("; ")
            );
        }
    }
    out
}
