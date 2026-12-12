//! Generator packs on disk: a folder or a zip with
//! architecttree-generator.toml and either templates/ (a template
//! generator), generator.wasm (a WASM generator) or behavior.wasm (a
//! behavior), or a bare .wasm.

use std::collections::BTreeMap;
use std::io::Read;
use std::path::Path;

use serde_json::{Value, json};

pub const MANIFEST: &str = "architecttree-generator.toml";

/// A generator found on disk.
pub enum Local {
    /// A template generator: the pack as a zip and its declared options.
    Template { zip: Vec<u8>, options: Value },
    /// A WASM generator: the component, its declared options (Null for a
    /// bare .wasm) and its manifest's text.
    Wasm {
        component: Vec<u8>,
        options: Value,
        manifest: Option<String>,
    },
    /// A behavior (docs/design/live-simulation.md 20i): the component and
    /// its declared options (its parameters).
    Behavior { component: Vec<u8>, options: Value },
}

/// Reads a pack folder, a pack zip or a bare .wasm.
pub fn load_local(path: &Path) -> Result<Local, String> {
    let shown = path.display();
    if path.is_dir() {
        let text = std::fs::read_to_string(path.join(MANIFEST))
            .map_err(|e| format!("{shown}/{MANIFEST}: {e}"))?;
        let (kind, options) = manifest(&text)?;
        if kind == "behavior" {
            let component = std::fs::read(path.join("behavior.wasm"))
                .map_err(|e| format!("{shown}/behavior.wasm: {e}"))?;
            return Ok(Local::Behavior { component, options });
        }
        return if kind == "wasm" {
            let component = std::fs::read(path.join("generator.wasm"))
                .map_err(|e| format!("{shown}/generator.wasm: {e}"))?;
            Ok(Local::Wasm {
                component,
                options,
                manifest: Some(text),
            })
        } else {
            Ok(Local::Template {
                zip: zip_dir(path)?,
                options,
            })
        };
    }
    let bytes = std::fs::read(path).map_err(|e| format!("{shown}: {e}"))?;
    if path.extension().is_some_and(|e| e == "zip") {
        return from_zip(bytes, &shown.to_string());
    }
    Ok(Local::Wasm {
        component: bytes,
        options: Value::Null,
        manifest: None,
    })
}

/// A pack zip (as given, or downloaded from the server).
pub fn from_zip(bytes: Vec<u8>, shown: &str) -> Result<Local, String> {
    let entries = unzip(&bytes)?;
    // A zip of a folder may have it as a top folder.
    let find = |name: &str| {
        entries
            .iter()
            .find(|(k, _)| k.as_str() == name || k.ends_with(&format!("/{name}")))
            .map(|(_, v)| v.clone())
            .ok_or(format!("{shown} has no {name}."))
    };
    let text = String::from_utf8_lossy(&find(MANIFEST)?).into_owned();
    let (kind, options) = manifest(&text)?;
    if kind == "behavior" {
        return Ok(Local::Behavior {
            component: find("behavior.wasm")?,
            options,
        });
    }
    if kind == "wasm" {
        Ok(Local::Wasm {
            component: find("generator.wasm")?,
            options,
            manifest: Some(text),
        })
    } else {
        Ok(Local::Template {
            zip: bytes,
            options,
        })
    }
}

/// A manifest's kind and its options as JSON.
pub fn manifest(text: &str) -> Result<(String, Value), String> {
    let manifest: Value = toml::from_str(text).map_err(|e| format!("{MANIFEST}: {e}"))?;
    let kind = manifest["generator"]["kind"].as_str().unwrap_or_default();
    if !matches!(kind, "wasm" | "template" | "behavior") {
        return Err(format!(
            "{MANIFEST}: generator.kind is \"template\", \"wasm\" or \"behavior\"."
        ));
    }
    Ok((
        kind.to_string(),
        manifest.get("options").cloned().unwrap_or(json!([])),
    ))
}

/// Zips a pack folder to register it: everything but tests/ (the
/// snapshots of `architecttree-gen test`), hidden files and target/.
pub fn zip_dir(dir: &Path) -> Result<Vec<u8>, String> {
    let mut files = Vec::new();
    collect(dir, "", &mut files)?;
    files.sort();
    let mut contents = Vec::new();
    for (name, path) in &files {
        let content = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
        contents.push((name.clone(), content));
    }
    let entries: Vec<(&str, &[u8])> = contents
        .iter()
        .map(|(n, c)| (n.as_str(), c.as_slice()))
        .collect();
    Ok(architecttree_generator_core::pack::zip_files(&entries))
}

fn collect(
    dir: &Path,
    prefix: &str,
    files: &mut Vec<(String, std::path::PathBuf)>,
) -> Result<(), String> {
    let entries = std::fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    for entry in entries {
        let entry = entry.map_err(|e| e.to_string())?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') {
            continue;
        }
        let path = entry.path();
        let relative = format!("{prefix}{name}");
        let kind = entry.file_type().map_err(|e| e.to_string())?;
        if kind.is_dir() {
            if prefix.is_empty() && (name == "tests" || name == "target") {
                continue;
            }
            collect(&path, &format!("{relative}/"), files)?;
        } else if kind.is_file() {
            files.push((relative, path));
        }
    }
    Ok(())
}

pub fn unzip(bytes: &[u8]) -> Result<BTreeMap<String, Vec<u8>>, String> {
    let mut archive =
        zip::ZipArchive::new(std::io::Cursor::new(bytes)).map_err(|e| e.to_string())?;
    let mut entries = BTreeMap::new();
    for i in 0..archive.len() {
        let mut file = archive.by_index(i).map_err(|e| e.to_string())?;
        if file.is_dir() {
            continue;
        }
        let name = file.name().map_err(|e| e.to_string())?.to_string();
        if name.split('/').any(|p| p == "..") {
            return Err(format!("{name}: the path leaves the archive."));
        }
        let mut content = Vec::new();
        (&mut file)
            .take(60 * 1024 * 1024)
            .read_to_end(&mut content)
            .map_err(|e| e.to_string())?;
        entries.insert(name, content);
    }
    Ok(entries)
}

/// The options as JSON: the given ones (`name=value`, typed by the
/// declared options: int, bool, string, enum) over the declared defaults.
pub fn option_values(given: &[String], declared: &Value) -> Result<Value, String> {
    let mut values = serde_json::Map::new();
    let declared: Vec<&Value> = declared.as_array().into_iter().flatten().collect();
    for option in &declared {
        if let (Some(name), Some(default)) = (option["name"].as_str(), option.get("default")) {
            values.insert(name.to_string(), default.clone());
        }
    }
    for pair in given {
        let (name, text) = pair
            .split_once('=')
            .ok_or(format!("--option {pair}: write name=value."))?;
        let kind = declared
            .iter()
            .find(|o| o["name"] == name)
            .and_then(|o| o["type"].as_str());
        let value = match kind {
            Some("int") => json!(
                text.parse::<i64>()
                    .map_err(|_| format!("--option {name}: a whole number."))?
            ),
            Some("bool") => json!(match text {
                "true" | "1" | "yes" => true,
                "false" | "0" | "no" => false,
                _ => return Err(format!("--option {name}: true or false.")),
            }),
            Some(_) => json!(text),
            None if declared.is_empty() => json!(text),
            None => {
                return Err(format!(
                    "--option {name}: the generator has no such option."
                ));
            }
        };
        values.insert(name.to_string(), value);
    }
    Ok(Value::Object(values))
}

/// Options from a JSON object over the declared defaults (for a WASM
/// generator; a template generator's are checked by the renderer).
pub fn with_defaults(given: &Value, declared: &Value) -> Value {
    let mut values = serde_json::Map::new();
    for option in declared.as_array().into_iter().flatten() {
        if let (Some(name), Some(default)) = (option["name"].as_str(), option.get("default")) {
            values.insert(name.to_string(), default.clone());
        }
    }
    for (name, value) in given.as_object().into_iter().flatten() {
        values.insert(name.clone(), value.clone());
    }
    Value::Object(values)
}
