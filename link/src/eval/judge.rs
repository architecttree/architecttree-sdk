//! Judging a case: the model as `read_model` (format json) gives it, the
//! errors `validate_model` found, and the answer.

use std::collections::HashMap;

use serde_json::Value as Json;

use super::cases::{Case, ElementExpect, RelationshipExpect};

/// What the case is judged on.
#[derive(Debug, Default)]
pub struct Outcome<'a> {
    /// The model at the end (`read_model`, format json), when read.
    pub model: Option<&'a Json>,
    /// How many errors `validate_model` found at the end.
    pub errors: Option<u64>,
    /// The model's last answer.
    pub answer: &'a str,
    /// Whether the model's version changed during the conversation.
    pub changed: Option<bool>,
}

/// A name as compared: lowercase, without spaces, `_` and `-`.
pub fn normalize(name: &str) -> String {
    name.chars()
        .filter(|c| !c.is_whitespace() && *c != '_' && *c != '-')
        .flat_map(char::to_lowercase)
        .collect()
}

struct Model<'a> {
    elements: Vec<&'a Json>,
    relationships: Vec<&'a Json>,
    by_id: HashMap<&'a str, &'a Json>,
}

impl<'a> Model<'a> {
    fn new(json: &'a Json) -> Model<'a> {
        let elements: Vec<&Json> = json["elements"].as_array().into_iter().flatten().collect();
        let relationships = json["relationships"]
            .as_array()
            .into_iter()
            .flatten()
            .collect();
        let by_id = elements
            .iter()
            .filter_map(|e| e["id"].as_str().map(|id| (id, *e)))
            .collect();
        Model {
            elements,
            relationships,
            by_id,
        }
    }

    fn name_of(&self, id: &Json) -> Option<String> {
        id.as_str()
            .and_then(|id| self.by_id.get(id))
            .and_then(|e| e["name"].as_str())
            .map(normalize)
    }

    fn matches(&self, element: &Json, want: &ElementExpect) -> bool {
        if want.ty.as_deref().is_some_and(|t| element["type"] != t) {
            return false;
        }
        if element["name"].as_str().map(normalize) != Some(normalize(&want.name)) {
            return false;
        }
        if let Some(owner) = &want.owner
            && self.name_of(&element["owner"]) != Some(normalize(owner))
        {
            return false;
        }
        if let Some(def) = &want.typed_by {
            let typed = self.relationships.iter().any(|r| {
                r["type"] == "FeatureTyping"
                    && r["source"] == element["id"]
                    && self.name_of(&r["target"]) == Some(normalize(def))
            });
            if !typed {
                return false;
            }
        }
        want.properties.iter().all(|(key, expected)| {
            let actual = &element["properties"][key];
            match expected {
                toml::Value::String(s) => actual
                    .as_str()
                    .is_some_and(|a| normalize(a).contains(&normalize(s))),
                other => serde_json::to_value(other).ok().as_ref() == Some(actual),
            }
        })
    }

    fn has_relationship(&self, want: &RelationshipExpect) -> bool {
        self.relationships.iter().any(|r| {
            r["type"] == want.ty.as_str()
                && want
                    .source
                    .as_ref()
                    .is_none_or(|s| self.name_of(&r["source"]) == Some(normalize(s)))
                && want
                    .target
                    .as_ref()
                    .is_none_or(|t| self.name_of(&r["target"]) == Some(normalize(t)))
                && want
                    .source_via
                    .as_ref()
                    .is_none_or(|v| self.name_of(&r["source_via"]) == Some(normalize(v)))
                && want
                    .target_via
                    .as_ref()
                    .is_none_or(|v| self.name_of(&r["target_via"]) == Some(normalize(v)))
        })
    }
}

fn describe(e: &ElementExpect) -> String {
    let mut s = format!("{} {}", e.ty.as_deref().unwrap_or("element"), e.name);
    if let Some(o) = &e.owner {
        s += &format!(" in {o}");
    }
    if let Some(t) = &e.typed_by {
        s += &format!(" : {t}");
    }
    for (k, v) in &e.properties {
        s += &format!(" {k}={v}");
    }
    s
}

/// What the outcome misses of `case`; empty when it passes.
pub fn judge(case: &Case, outcome: &Outcome<'_>) -> Vec<String> {
    let mut failures = Vec::new();
    if case.checks_model() {
        match outcome.model {
            None => failures.push("the model could not be read".to_string()),
            Some(json) => {
                let model = Model::new(json);
                for want in &case.elements {
                    if !model.elements.iter().any(|e| model.matches(e, want)) {
                        failures.push(format!("missing {}", describe(want)));
                    }
                }
                for want in &case.relationships {
                    if !model.has_relationship(want) {
                        let end = |via: &Option<String>, name: &Option<String>| match via {
                            Some(v) => format!("{v}.{}", name.as_deref().unwrap_or("*")),
                            None => name.as_deref().unwrap_or("*").to_string(),
                        };
                        failures.push(format!(
                            "missing {} {} -> {}",
                            want.ty,
                            end(&want.source_via, &want.source),
                            end(&want.target_via, &want.target)
                        ));
                    }
                }
                for gone in &case.absent {
                    if model.elements.iter().any(|e| model.matches(e, gone)) {
                        failures.push(format!("still has {}", describe(gone)));
                    }
                }
            }
        }
        match outcome.errors {
            Some(0) => {}
            Some(n) => failures.push(format!("validate_model found {n} error(s)")),
            None => failures.push("the model could not be checked".to_string()),
        }
    }
    let answer = normalize(outcome.answer);
    for words in &case.answer_contains {
        if !words.iter().any(|w| answer.contains(&normalize(w))) {
            failures.push(format!("the answer lacks {}", words.join(" / ")));
        }
    }
    if case.unchanged && outcome.changed != Some(false) {
        failures.push("the model was changed".to_string());
    }
    failures
}
