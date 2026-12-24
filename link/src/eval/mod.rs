//! `architecttree-link eval`: measures how well a model on Ollama works
//! ArchitectTree models through the server's MCP (docs/design/local-llm.md
//! of ArchitectTree, 23a). Each case gets a fresh project; the result is a
//! Markdown table and JSON.

pub mod cases;
pub mod judge;
pub mod report;
pub mod run;

use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::Context as _;

use crate::assist::conversation::{DEFAULT_MAX_TURNS, Setup};
use crate::assist::guide::{GUIDE, GUIDE_PROMPT};
use crate::assist::llm::{DEFAULT_NUM_CTX, DEFAULT_OLLAMA, Ollama};
use crate::assist::tools::{Profile, ServerMcp, Tools};

/// The server the evaluation runs on when not told: the development stack
/// on this machine (`docker compose up`), so nothing leaves the house.
pub const DEFAULT_EVAL_SERVER: &str = "http://localhost:5173";

/// The options of `architecttree-link eval`.
#[derive(Debug, clap::Args)]
pub struct EvalArgs {
    /// The model, as `ollama list` names it (not needed with --check-cases).
    #[arg(long, required_unless_present = "check_cases")]
    pub model: Option<String>,
    /// The tools offered: modeling (read, edit, import, check) or full.
    #[arg(long, value_enum, default_value = "modeling")]
    pub profile: Profile,
    /// A folder of case files (*.toml) instead of the built-in cases.
    #[arg(long, value_name = "DIR")]
    pub cases: Option<PathBuf>,
    /// Only cases whose category or id contains this (repeatable).
    #[arg(long = "only", value_name = "TEXT")]
    pub only: Vec<String>,
    /// The languages of the requests, comma-separated: ja, en.
    #[arg(long, value_delimiter = ',', default_value = "ja")]
    pub lang: Vec<String>,
    /// How many times to run each case.
    #[arg(long, default_value_t = 1)]
    pub repeat: usize,
    /// The ArchitectTree server (with ARCHITECTTREE_TOKEN, a personal
    /// access token with write scope).
    #[arg(long, value_name = "URL", default_value = DEFAULT_EVAL_SERVER)]
    pub server: String,
    /// The user or organization that owns the projects made [default:
    /// the token's user].
    #[arg(long)]
    pub owner: Option<String>,
    /// Ollama.
    #[arg(long, value_name = "URL", default_value = DEFAULT_OLLAMA)]
    pub ollama: String,
    /// The context length, in tokens.
    #[arg(long, default_value_t = DEFAULT_NUM_CTX)]
    pub num_ctx: u32,
    /// The temperature [default: the model's].
    #[arg(long)]
    pub temperature: Option<f64>,
    /// The most turns of one conversation.
    #[arg(long, default_value_t = DEFAULT_MAX_TURNS)]
    pub max_turns: usize,
    /// Where to write report.md and report.json [default:
    /// eval-results/<run>-<model>].
    #[arg(long, value_name = "DIR")]
    pub out: Option<PathBuf>,
    /// Checks the cases themselves instead (no model): each start
    /// imports, each reference passes and each start alone does not.
    #[arg(long)]
    pub check_cases: bool,
}

fn now() -> (u64, String) {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    (secs, rfc3339(secs))
}

/// `secs` since 1970 as `YYYY-MM-DDTHH:MM:SSZ`.
pub fn rfc3339(secs: u64) -> String {
    let (days, rest) = (secs / 86400, secs % 86400);
    // Civil from days (Howard Hinnant's algorithm).
    let z = days as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
        rest / 3600,
        rest / 60 % 60,
        rest % 60
    )
}

/// A run's id from its start: `ev` and the time in base 36, short enough
/// for slugs and unique enough for one person's runs.
pub fn run_id(secs: u64) -> String {
    let mut n = secs;
    let mut digits = Vec::new();
    while n > 0 {
        digits.push(char::from_digit((n % 36) as u32, 36).unwrap_or('0'));
        n /= 36;
    }
    digits.reverse();
    format!("ev{}", digits.into_iter().collect::<String>())
}

/// Runs `architecttree-link eval`; the process's exit code.
pub fn command(args: &EvalArgs) -> anyhow::Result<i32> {
    let mut all = match &args.cases {
        Some(dir) => cases::load_dir(dir)?,
        None => cases::built_in()?,
    };
    let fingerprint = format!("{} ({} cases)", cases::fingerprint(&all), all.len());
    if !args.only.is_empty() {
        all.retain(|c| {
            args.only
                .iter()
                .any(|o| c.category.contains(o.as_str()) || c.id.contains(o.as_str()))
        });
    }
    anyhow::ensure!(!all.is_empty(), "no case to run");
    for l in &args.lang {
        anyhow::ensure!(l == "ja" || l == "en", "--lang: ja or en, not {l}");
    }
    let token = std::env::var("ARCHITECTTREE_TOKEN").ok();
    anyhow::ensure!(
        token.as_deref().is_some_and(|t| !t.is_empty()),
        "set ARCHITECTTREE_TOKEN to a personal access token (write scope) of {}",
        args.server
    );
    let server = ServerMcp::new(&args.server, token);
    let server_name = server
        .initialize()
        .with_context(|| format!("reaching the MCP of {}", args.server))?;
    let (secs, started) = now();
    let options = run::Options {
        langs: args.lang.clone(),
        repeat: args.repeat,
        owner: args.owner.clone(),
        run_id: run_id(secs),
    };

    if args.check_cases {
        eprintln!(
            "Checking {} case(s) on {} ({server_name}), projects {}-*",
            all.len(),
            args.server,
            options.run_id
        );
        let checked = run::check_cases(&server, &all, &options, &mut |id, problems| {
            if problems.is_empty() {
                eprintln!("ok    {id}");
            } else {
                eprintln!("FAIL  {id}: {}", problems.join("; "));
            }
        });
        let bad = checked.iter().filter(|(_, p)| !p.is_empty()).count();
        eprintln!(
            "{} of {} case(s) sound.",
            checked.len() - bad,
            checked.len()
        );
        return Ok(if bad == 0 { 0 } else { 1 });
    }

    let model = args.model.clone().unwrap_or_default();
    let llm = Ollama::new(&args.ollama, &model, args.num_ctx).with_temperature(args.temperature);
    let definitions = args.profile.select(&server.list()?);
    let (guide, guide_from) = match server.prompt(GUIDE_PROMPT)? {
        Some(text) => (text, "server"),
        None => (GUIDE.to_string(), "built-in"),
    };
    let setup = Setup {
        llm: &llm,
        tools: &server,
        definitions: &definitions,
        guide: &guide,
        max_turns: args.max_turns,
    };
    let runs = all.len() * args.lang.len() * args.repeat.max(1);
    eprintln!(
        "Evaluating {model} ({}, {} tools) on {runs} run(s), server {} ({server_name}), projects {}-*",
        args.profile.name(),
        definitions.len(),
        args.server,
        options.run_id
    );
    let mut done = 0;
    let results = run::evaluate(&setup, &server, &all, &options, &mut |r| {
        done += 1;
        let secs = r
            .transcript
            .as_ref()
            .map(|t| t.elapsed.as_secs_f64())
            .unwrap_or(0.0);
        eprintln!(
            "[{done}/{runs}] {} {}/{} ({}, {secs:.0}s){}",
            if r.passed { "pass" } else { "FAIL" },
            r.category,
            r.id,
            r.lang,
            if r.passed {
                String::new()
            } else {
                format!(": {}", r.failures.join("; "))
            }
        );
    });
    let report = report::Report {
        settings: report::Settings {
            model: model.clone(),
            profile: args.profile.name().to_string(),
            num_ctx: args.num_ctx,
            temperature: args.temperature,
            langs: args.lang.clone(),
            repeat: args.repeat.max(1),
            server: format!("{} ({server_name})", args.server),
            guide: guide_from.to_string(),
            agent: env!("CARGO_PKG_VERSION").to_string(),
            cases: fingerprint,
            started,
            run_id: options.run_id.clone(),
        },
        memory: llm
            .loaded()
            .into_iter()
            .map(|(name, size, size_vram)| report::Memory {
                name,
                size,
                size_vram,
            })
            .collect(),
        summary: report::summarize(&results),
        results,
    };
    let out = args.out.clone().unwrap_or_else(|| {
        let safe: String = model
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '.' {
                    c
                } else {
                    '-'
                }
            })
            .collect();
        PathBuf::from("eval-results").join(format!("{}-{safe}", options.run_id))
    });
    std::fs::create_dir_all(&out).with_context(|| out.display().to_string())?;
    let md = report::markdown(&report);
    std::fs::write(out.join("report.md"), &md)?;
    std::fs::write(
        out.join("report.json"),
        serde_json::to_string_pretty(&report)?,
    )?;
    println!("{md}");
    eprintln!("Wrote {}/report.md and report.json.", out.display());
    Ok(0)
}
