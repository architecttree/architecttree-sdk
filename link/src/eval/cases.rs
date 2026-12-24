//! The evaluation cases: `evals/*.toml`, one file a category, built into
//! the agent (or read from a folder with `--cases`).
//!
//! ```toml
//! [[case]]
//! id = "structure-motor"            # unique, short (it goes into a project's slug)
//! start = "package Robot { part def Robot; }"   # SysML v2 the project starts with (optional)
//! ja = "Robot にモーターを持たせてください。"
//! en = "Give the Robot a motor."
//! reference = "..."                 # the whole model as it should end, for --check-cases
//! elements = [
//!   { type = "PartDefinition", name = "Motor" },
//!   { type = "PartUsage", name = "motor", owner = "Robot", typed_by = "Motor" },
//! ]
//! relationships = [{ type = "Specialization", source = "Car", target = "Vehicle" },
//!   { type = "ConnectionUsage", source = "scan", source_via = "lidar", target = "scan", target_via = "nav" }]
//! absent = [{ name = "OldName" }]   # what must no longer be there
//! answer_contains = [["4", "four", "四"]]   # each list: one of these in the answer
//! answer = "..."                    # an answer that passes, for --check-cases
//! unchanged = true                  # the model must not be changed (questions)
//! ```

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use anyhow::Context as _;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// The cases built into the agent: (category, file).
pub const BUILT_IN: &[(&str, &str)] = &[
    ("structure", include_str!("../../evals/structure.toml")),
    (
        "requirements",
        include_str!("../../evals/requirements.toml"),
    ),
    ("usecases", include_str!("../../evals/usecases.toml")),
    ("states", include_str!("../../evals/states.toml")),
    ("actions", include_str!("../../evals/actions.toml")),
    ("edits", include_str!("../../evals/edits.toml")),
    ("questions", include_str!("../../evals/questions.toml")),
    ("sysml-text", include_str!("../../evals/sysml-text.toml")),
];

/// A file of cases.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    #[serde(default)]
    case: Vec<Case>,
}

/// One case.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Case {
    /// Unique, of lowercase letters, digits and hyphens.
    pub id: String,
    /// The file's name without `.toml`.
    #[serde(default)]
    pub category: String,
    /// The SysML v2 text the project starts with.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start: Option<String>,
    /// The request in Japanese.
    pub ja: String,
    /// The request in English.
    pub en: String,
    /// The whole model as it should end (to check the case itself).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reference: Option<String>,
    /// An answer that passes (to check the case itself).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answer: Option<String>,
    /// Elements the model must have.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub elements: Vec<ElementExpect>,
    /// Relationships the model must have.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub relationships: Vec<RelationshipExpect>,
    /// Elements the model must not have.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub absent: Vec<ElementExpect>,
    /// For each list, one of its words must be in the answer.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub answer_contains: Vec<Vec<String>>,
    /// The model must not be changed.
    #[serde(default)]
    pub unchanged: bool,
}

/// An element as a case expects it. Names compare without case, spaces,
/// `_` and `-`.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ElementExpect {
    /// The metaclass (any when left out).
    #[serde(default, rename = "type", skip_serializing_if = "Option::is_none")]
    pub ty: Option<String>,
    /// The name.
    pub name: String,
    /// The name of its owner.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner: Option<String>,
    /// The name of the definition it is typed by (FeatureTyping).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub typed_by: Option<String>,
    /// Properties it must have: a string must be contained (compared like
    /// names), anything else equal.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub properties: BTreeMap<String, toml::Value>,
}

/// A relationship as a case expects it: its ends by name.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RelationshipExpect {
    /// The metaclass.
    #[serde(rename = "type")]
    pub ty: String,
    /// The source's name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    /// The target's name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    /// The name of the part the source is reached through (a port of a
    /// part in a connection).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_via: Option<String>,
    /// The name of the part the target is reached through.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_via: Option<String>,
}

impl Case {
    /// Whether the case checks the model (not only the answer).
    pub fn checks_model(&self) -> bool {
        !self.elements.is_empty() || !self.relationships.is_empty() || !self.absent.is_empty()
    }

    /// The request in `lang` (`ja` or `en`).
    pub fn request(&self, lang: &str) -> &str {
        if lang == "en" { &self.en } else { &self.ja }
    }
}

/// The cases of a file's text, of `category`.
pub fn parse(category: &str, text: &str) -> anyhow::Result<Vec<Case>> {
    let file: File = toml::from_str(text).with_context(|| format!("evals/{category}.toml"))?;
    Ok(file
        .case
        .into_iter()
        .map(|mut c| {
            c.category = category.to_string();
            c
        })
        .collect())
}

/// What is wrong with `cases` as a whole: ids that are not unique or not
/// of the allowed characters, and cases that check nothing.
pub fn check(cases: &[Case]) -> anyhow::Result<()> {
    let mut seen = BTreeSet::new();
    for c in cases {
        anyhow::ensure!(
            !c.id.is_empty()
                && c.id.len() <= 40
                && c.id
                    .chars()
                    .all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '-'),
            "case id {:?}: lowercase letters, digits and hyphens, at most 40",
            c.id
        );
        anyhow::ensure!(seen.insert(c.id.clone()), "case id {} twice", c.id);
        anyhow::ensure!(
            c.checks_model() || !c.answer_contains.is_empty(),
            "case {} checks nothing",
            c.id
        );
        anyhow::ensure!(
            !c.ja.trim().is_empty() && !c.en.trim().is_empty(),
            "case {}: ja and en are both needed",
            c.id
        );
    }
    Ok(())
}

/// The built-in cases.
pub fn built_in() -> anyhow::Result<Vec<Case>> {
    let mut all = Vec::new();
    for (category, text) in BUILT_IN {
        all.extend(parse(category, text)?);
    }
    check(&all)?;
    Ok(all)
}

/// The cases of the `*.toml` files in `dir`, by file name.
pub fn load_dir(dir: &Path) -> anyhow::Result<Vec<Case>> {
    let mut files: Vec<_> = std::fs::read_dir(dir)
        .with_context(|| dir.display().to_string())?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|x| x == "toml"))
        .collect();
    files.sort();
    let mut all = Vec::new();
    for path in files {
        let category = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("cases")
            .to_string();
        let text = std::fs::read_to_string(&path).with_context(|| path.display().to_string())?;
        all.extend(parse(&category, &text)?);
    }
    check(&all)?;
    Ok(all)
}

/// A short hash of `cases`, to tell which set a result was measured on.
pub fn fingerprint(cases: &[Case]) -> String {
    let mut h = Sha256::new();
    h.update(serde_json::to_vec(cases).unwrap_or_default());
    h.finalize()[..6]
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}
