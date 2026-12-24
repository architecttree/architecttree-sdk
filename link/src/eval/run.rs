//! Running the cases: a fresh project for each case, language and round
//! (`create_project`, then `import_sysml` of the start), the conversation,
//! then judging the model as the server has it.

use serde::Serialize;
use serde_json::{Value as Json, json};

use super::cases::Case;
use super::judge::{Outcome, judge};
use crate::assist::conversation::{self, Context, Setup, Transcript};
use crate::assist::tools::Tools;

/// How to run.
#[derive(Debug, Clone)]
pub struct Options {
    /// The languages of the requests (`ja`, `en`).
    pub langs: Vec<String>,
    /// How many times each case runs, to see how much results vary.
    pub repeat: usize,
    /// Who owns the projects made (the token's user when not given).
    pub owner: Option<String>,
    /// Starts every project's slug, so one run's projects are found
    /// together.
    pub run_id: String,
}

/// How one case went.
#[derive(Debug, Clone, Serialize)]
pub struct CaseResult {
    /// The case.
    pub id: String,
    /// Its category.
    pub category: String,
    /// The language of the request.
    pub lang: String,
    /// Which round (from 1).
    pub round: usize,
    /// The project it ran in.
    pub project: String,
    /// Whether it passed.
    pub passed: bool,
    /// What it missed.
    pub failures: Vec<String>,
    /// The conversation (none when the project could not be set up).
    pub transcript: Option<Transcript>,
}

/// The JSON a tool returned, or why it failed.
fn call_json(tools: &dyn Tools, name: &str, arguments: Json) -> anyhow::Result<Json> {
    let output = tools.call(name, &arguments)?;
    anyhow::ensure!(!output.is_error, "{name}: {}", output.text);
    serde_json::from_str(&output.text)
        .map_err(|e| anyhow::anyhow!("{name}: not JSON ({e}): {}", output.text))
}

/// Makes the project `slug` and returns its `owner/slug`.
pub fn create_project(
    tools: &dyn Tools,
    slug: &str,
    owner: Option<&str>,
) -> anyhow::Result<String> {
    let mut arguments = json!({"slug": slug, "visibility": "private"});
    if let Some(o) = owner {
        arguments["owner"] = json!(o);
    }
    let created = call_json(tools, "create_project", arguments)?;
    created["project"]
        .as_str()
        .map(str::to_string)
        .ok_or_else(|| anyhow::anyhow!("create_project gave no project: {created}"))
}

/// Builds `project`'s model from `text`, failing on anything skipped.
pub fn import(tools: &dyn Tools, project: &str, text: &str) -> anyhow::Result<()> {
    call_json(
        tools,
        "import_sysml",
        json!({"project": project, "text": text, "strict": true}),
    )?;
    Ok(())
}

/// The elements and relationships of `project`, and its version.
pub fn read(tools: &dyn Tools, project: &str) -> anyhow::Result<Json> {
    call_json(
        tools,
        "read_model",
        json!({"project": project, "format": "json", "kinds": ["elements", "relationships"]}),
    )
}

/// How many errors `validate_model` finds in `project`.
pub fn errors(tools: &dyn Tools, project: &str) -> anyhow::Result<u64> {
    let checked = call_json(
        tools,
        "validate_model",
        json!({"project": project, "severity": "error"}),
    )?;
    Ok(checked["counts"]["error"].as_u64().unwrap_or(0))
}

/// The slug of a run's project.
pub fn slug(run_id: &str, case: &str, suffix: &str) -> String {
    format!("{run_id}-{case}-{suffix}")
}

fn set_up(
    tools: &dyn Tools,
    case: &Case,
    slug: &str,
    owner: Option<&str>,
) -> anyhow::Result<String> {
    let project = create_project(tools, slug, owner)?;
    if let Some(start) = &case.start {
        import(tools, &project, start).map_err(|e| anyhow::anyhow!("the start: {e:#}"))?;
    }
    Ok(project)
}

/// Runs `case` once in `lang`.
pub fn run_case(
    setup: &Setup<'_>,
    server: &dyn Tools,
    case: &Case,
    lang: &str,
    round: usize,
    options: &Options,
) -> CaseResult {
    let slug = slug(&options.run_id, &case.id, &format!("{lang}{round}"));
    let mut result = CaseResult {
        id: case.id.clone(),
        category: case.category.clone(),
        lang: lang.to_string(),
        round,
        project: slug.clone(),
        passed: false,
        failures: Vec::new(),
        transcript: None,
    };
    let project = match set_up(server, case, &slug, options.owner.as_deref()) {
        Ok(p) => p,
        Err(e) => {
            result.failures.push(format!("setting up: {e:#}"));
            return result;
        }
    };
    result.project = project.clone();
    let before = read(server, &project).ok().map(|m| m["version"].clone());
    let context = Context {
        project: Some(project.clone()),
        ..Context::default()
    };
    let transcript = conversation::run(setup, &context, case.request(lang));
    let model = read(server, &project).ok();
    let errors = errors(server, &project).ok();
    let changed = match (&before, &model) {
        (Some(b), Some(m)) => Some(*b != m["version"]),
        _ => None,
    };
    result.failures = judge(
        case,
        &Outcome {
            model: model.as_ref(),
            errors,
            answer: &transcript.answer,
            changed,
        },
    );
    if let Some(why) = &transcript.stopped {
        result.failures.insert(0, format!("stopped: {why}"));
    }
    result.passed = result.failures.is_empty();
    result.transcript = Some(transcript);
    result
}

/// Runs every case in every language, `options.repeat` times, calling
/// `progress` after each.
pub fn evaluate(
    setup: &Setup<'_>,
    server: &dyn Tools,
    cases: &[Case],
    options: &Options,
    progress: &mut dyn FnMut(&CaseResult),
) -> Vec<CaseResult> {
    let mut results = Vec::new();
    for round in 1..=options.repeat.max(1) {
        for case in cases {
            for lang in &options.langs {
                let r = run_case(setup, server, case, lang, round, options);
                progress(&r);
                results.push(r);
            }
        }
    }
    results
}

/// Checks the cases themselves against a server, with no model: the
/// start imports, the reference passes and the start alone does not.
/// Returns each case's problems (empty when it is sound).
pub fn check_cases(
    server: &dyn Tools,
    cases: &[Case],
    options: &Options,
    progress: &mut dyn FnMut(&str, &[String]),
) -> Vec<(String, Vec<String>)> {
    let mut all = Vec::new();
    for case in cases {
        let problems = check_case(server, case, options);
        progress(&case.id, &problems);
        all.push((case.id.clone(), problems));
    }
    all
}

fn check_case(server: &dyn Tools, case: &Case, options: &Options) -> Vec<String> {
    let owner = options.owner.as_deref();
    let mut problems = Vec::new();
    let answer = case.answer.as_deref().unwrap_or_default();
    if !case.answer_contains.is_empty() && case.answer.is_none() {
        problems.push("no answer to check answer_contains with".to_string());
    }
    if case.checks_model() {
        let Some(reference) = &case.reference else {
            problems.push("no reference".to_string());
            return problems;
        };
        let slug = slug(&options.run_id, &case.id, "ref");
        let judged = create_project(server, &slug, owner)
            .and_then(|p| import(server, &p, reference).map(|()| p))
            .and_then(|p| Ok((read(server, &p)?, errors(server, &p)?)));
        match judged {
            Err(e) => problems.push(format!("the reference: {e:#}")),
            Ok((model, errors)) => {
                let failures = judge(
                    case,
                    &Outcome {
                        model: Some(&model),
                        errors: Some(errors),
                        answer,
                        changed: Some(false),
                    },
                );
                problems.extend(failures.into_iter().map(|f| format!("the reference: {f}")));
            }
        }
    } else if !case.answer_contains.is_empty() {
        let failures = judge(
            case,
            &Outcome {
                answer,
                changed: Some(false),
                ..Outcome::default()
            },
        );
        problems.extend(failures.into_iter().map(|f| format!("the answer: {f}")));
    }
    if let Some(start) = &case.start {
        let slug = slug(&options.run_id, &case.id, "start");
        let judged = create_project(server, &slug, owner)
            .and_then(|p| import(server, &p, start).map(|()| p))
            .and_then(|p| Ok((read(server, &p)?, errors(server, &p)?)));
        match judged {
            Err(e) => problems.push(format!("the start: {e:#}")),
            Ok((model, errors)) if case.checks_model() => {
                let failures = judge(
                    case,
                    &Outcome {
                        model: Some(&model),
                        errors: Some(errors),
                        answer,
                        changed: Some(false),
                    },
                );
                if failures.is_empty() {
                    problems.push("the start already passes".to_string());
                }
            }
            Ok(_) => {}
        }
    } else if case.unchanged {
        problems.push("a question needs a start to ask about".to_string());
    }
    problems
}
