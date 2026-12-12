//! `architecttree-gen test`: snapshot tests of a pack
//! (docs/design/code-generators.md 「SDK」). Each folder in the pack's
//! tests/ has model.json (a generation model), options.json (optional, an
//! object) and expected/ (the files the generator should make); with
//! diagnostics.json, also the diagnostics it should give. `update` writes
//! what the generator makes now instead of comparing.

use std::collections::BTreeMap;
use std::path::Path;

use serde_json::{Value, json};

use crate::packs::{self, Local};
use crate::{Output, check_describe, run_component, run_template};

/// One test case and what differs (empty: it passed).
pub struct CaseResult {
    pub name: String,
    pub problems: Vec<String>,
}

pub fn test_pack(dir: &Path, update: bool) -> Result<Vec<CaseResult>, String> {
    let local = packs::load_local(dir)?;
    if let Local::Behavior { .. } = &local {
        return Err(format!(
            "{} is a behavior: try it with `architecttree-gen step`.",
            dir.display()
        ));
    }
    if let Local::Wasm {
        component,
        manifest: Some(manifest),
        ..
    } = &local
    {
        check_describe(component, manifest)?;
    }
    let tests = dir.join("tests");
    let mut cases: Vec<_> = std::fs::read_dir(&tests)
        .map_err(|e| format!("{}: {e}", tests.display()))?
        .filter_map(|e| e.ok())
        .filter(|e| e.path().join("model.json").is_file())
        .map(|e| e.path())
        .collect();
    cases.sort();
    if cases.is_empty() {
        return Err(format!(
            "{} has no test (a folder with model.json).",
            tests.display()
        ));
    }
    let mut results = Vec::new();
    for case in cases {
        let name = case
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let problems = match run_case(&local, &case) {
            Err(error) => vec![format!("the generator failed: {error}")],
            Ok(output) if update => {
                write_snapshot(&case, &output)?;
                Vec::new()
            }
            Ok(output) => compare(&case, &output)?,
        };
        results.push(CaseResult { name, problems });
    }
    Ok(results)
}

fn run_case(local: &Local, case: &Path) -> Result<Output, String> {
    let read = |name: &str| std::fs::read_to_string(case.join(name));
    let model = read("model.json").map_err(|e| format!("model.json: {e}"))?;
    let options: Value = match read("options.json") {
        Ok(text) => serde_json::from_str(&text).map_err(|e| format!("options.json: {e}"))?,
        Err(_) => json!({}),
    };
    match local {
        Local::Template { zip, .. } => run_template(zip, &model, &options, "test", "0.0.0"),
        Local::Wasm {
            component,
            options: declared,
            ..
        } => run_component(
            component,
            &model,
            &packs::with_defaults(&options, declared).to_string(),
        ),
        Local::Behavior { .. } => Err("a behavior generates nothing.".to_string()),
    }
}

fn diagnostics(output: &Output) -> Value {
    serde_json::to_value(&output.diagnostics).unwrap_or(Value::Null)
}

fn compare(case: &Path, output: &Output) -> Result<Vec<String>, String> {
    let mut problems = Vec::new();
    let mut expected = BTreeMap::new();
    let root = case.join("expected");
    if root.is_dir() {
        read_tree(&root, "", &mut expected)?;
    }
    for file in &output.files {
        match expected.remove(&file.path) {
            None => problems.push(format!("{}: made, but not in expected/", file.path)),
            Some(content) if content != file.content => {
                problems.push(format!("{}: differs from expected/", file.path))
            }
            Some(_) => {}
        }
    }
    for path in expected.keys() {
        problems.push(format!("{path}: in expected/, but not made"));
    }
    if let Ok(text) = std::fs::read_to_string(case.join("diagnostics.json")) {
        let wanted: Value =
            serde_json::from_str(&text).map_err(|e| format!("diagnostics.json: {e}"))?;
        if wanted != diagnostics(output) {
            problems.push(format!(
                "diagnostics: expected {wanted}, got {}",
                diagnostics(output)
            ));
        }
    }
    Ok(problems)
}

fn read_tree(
    dir: &Path,
    prefix: &str,
    files: &mut BTreeMap<String, Vec<u8>>,
) -> Result<(), String> {
    for entry in std::fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))? {
        let entry = entry.map_err(|e| e.to_string())?;
        let name = format!("{prefix}{}", entry.file_name().to_string_lossy());
        if entry.file_type().map_err(|e| e.to_string())?.is_dir() {
            read_tree(&entry.path(), &format!("{name}/"), files)?;
        } else {
            let content = std::fs::read(entry.path()).map_err(|e| e.to_string())?;
            files.insert(name, content);
        }
    }
    Ok(())
}

fn write_snapshot(case: &Path, output: &Output) -> Result<(), String> {
    let root = case.join("expected");
    if root.exists() {
        std::fs::remove_dir_all(&root).map_err(|e| format!("{}: {e}", root.display()))?;
    }
    std::fs::create_dir_all(&root).map_err(|e| format!("{}: {e}", root.display()))?;
    for file in &output.files {
        crate::check_path(&file.path)?;
        let target = root.join(&file.path);
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        std::fs::write(&target, &file.content).map_err(|e| format!("{}: {e}", target.display()))?;
    }
    let path = case.join("diagnostics.json");
    if output.diagnostics.is_empty() {
        let _ = std::fs::remove_file(&path);
    } else {
        let text = serde_json::to_string_pretty(&diagnostics(output)).map_err(|e| e.to_string())?;
        std::fs::write(&path, text + "\n").map_err(|e| e.to_string())?;
    }
    Ok(())
}
