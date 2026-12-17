//! Rendering a template generator (docs/design/code-generators.md): Tera 2
//! templates over the generation model, with ArchitectTree's filters,
//! tests and functions. Tera touches no files, network or environment;
//! templates may only include or extend the pack's own templates.

use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value as Json, json};
use tera::{Context, Kwargs, State, Tera, Value};

use crate::pack::{Pack, check_option};

/// The output limits (files and their total size).
pub const MAX_FILES: usize = 2000;
pub const MAX_OUTPUT_BYTES: usize = 20 * 1024 * 1024;
/// The longest list `range` makes.
const MAX_RANGE: i128 = 10_000;
/// The most a file rule's `path` or `where` may print.
pub const MAX_RULE_BYTES: usize = 4096;
const _: () = assert!(MAX_RULE_BYTES == 4096);
/// The most diagnostics a generation may report, and the longest message.
pub const MAX_DIAGNOSTICS: usize = 500;
pub const MAX_DIAGNOSTIC_BYTES: usize = 1024;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct File {
    pub path: String,
    pub content: String,
    pub mode: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Diagnostic {
    pub severity: String,
    pub element: Option<String>,
    pub message: String,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Output {
    pub files: Vec<File>,
    pub diagnostics: Vec<Diagnostic>,
}

impl Output {
    /// Whether no diagnostic is an error.
    pub fn ok(&self) -> bool {
        self.diagnostics.iter().all(|d| d.severity != "error")
    }
}

/// `PathPlanner`, `pathPlanner`, `path_planner`, `path-planner`,
/// `PATH_PLANNER` and `Path Planner` as words: path, planner.
fn words(name: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut current = String::new();
    let chars: Vec<char> = name.chars().collect();
    for (i, &c) in chars.iter().enumerate() {
        if !c.is_alphanumeric() {
            if !current.is_empty() {
                words.push(std::mem::take(&mut current));
            }
            continue;
        }
        let boundary = c.is_uppercase()
            && !current.is_empty()
            && (chars[i - 1].is_lowercase()
                || chars[i - 1].is_ascii_digit()
                || chars.get(i + 1).is_some_and(|n| n.is_lowercase()));
        if boundary {
            words.push(std::mem::take(&mut current));
        }
        current.extend(c.to_lowercase());
    }
    if !current.is_empty() {
        words.push(current);
    }
    words
}

fn capitalized(word: &str) -> String {
    let mut chars = word.chars();
    chars
        .next()
        .map(|first| first.to_uppercase().chain(chars).collect())
        .unwrap_or_default()
}

pub fn snake_case(name: &str) -> String {
    words(name).join("_")
}

pub fn pascal_case(name: &str) -> String {
    words(name).iter().map(|w| capitalized(w)).collect()
}

pub fn camel_case(name: &str) -> String {
    let pascal = pascal_case(name);
    let mut chars = pascal.chars();
    chars
        .next()
        .map(|first| first.to_lowercase().chain(chars).collect())
        .unwrap_or_default()
}

/// SysML v2 scalar value types and their ROS 2 interface (`.msg`) and
/// OMG IDL names. Other names pass through.
const TYPES: [(&str, &str, &str); 10] = [
    ("Boolean", "bool", "boolean"),
    ("Integer", "int64", "long long"),
    ("Natural", "uint64", "unsigned long long"),
    ("Positive", "uint64", "unsigned long long"),
    ("Real", "float64", "double"),
    ("Rational", "float64", "double"),
    ("String", "string", "string"),
    ("Float", "float32", "float"),
    ("Double", "float64", "double"),
    ("Byte", "uint8", "octet"),
];

fn scalar(name: &str) -> Option<&'static (&'static str, &'static str, &'static str)> {
    let short = name.rsplit("::").next().unwrap_or(name);
    TYPES.iter().find(|(sysml, _, _)| *sysml == short)
}

pub fn ros2_type(name: &str) -> String {
    scalar(name).map_or_else(|| name.to_string(), |t| t.1.to_string())
}

pub fn idl_type(name: &str) -> String {
    scalar(name).map_or_else(|| name.to_string(), |t| t.2.to_string())
}

/// What the templates' functions and tests need of the model.
#[derive(Default)]
struct Lookup {
    elements: HashMap<String, Value>,
    names: HashMap<String, (String, String)>,
    generals: HashMap<String, Vec<String>>,
    typing: HashMap<String, String>,
}

impl Lookup {
    fn new(model: &Json) -> Self {
        let mut lookup = Lookup::default();
        for element in model["elements"].as_array().into_iter().flatten() {
            let Some(id) = element["id"].as_str() else {
                continue;
            };
            lookup
                .elements
                .insert(id.to_string(), Value::from_serializable(element));
            lookup.names.insert(
                id.to_string(),
                (
                    element["name"].as_str().unwrap_or_default().to_string(),
                    element["qualifiedName"]
                        .as_str()
                        .unwrap_or_default()
                        .to_string(),
                ),
            );
            let generals: Vec<String> = element["specializes"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|g| g.as_str().map(str::to_string))
                .collect();
            lookup.generals.insert(id.to_string(), generals);
            if let Some(ty) = element["typeId"].as_str() {
                lookup.typing.insert(id.to_string(), ty.to_string());
            }
        }
        lookup
    }

    /// Whether `id`, or the definition it is typed by, is or specializes
    /// (directly or not) an element named `name` (or with that qualified
    /// name).
    fn specializes(&self, id: &str, name: &str) -> bool {
        let mut queue = vec![id.to_string()];
        queue.extend(self.typing.get(id).cloned());
        let mut seen = HashSet::new();
        while let Some(current) = queue.pop() {
            if !seen.insert(current.clone()) {
                continue;
            }
            if let Some((short, qualified)) = self.names.get(&current)
                && (short == name || qualified == name)
            {
                return true;
            }
            queue.extend(self.generals.get(&current).into_iter().flatten().cloned());
        }
        false
    }
}

fn element_id(value: &Value) -> Option<String> {
    if let Some(id) = value.as_str() {
        return Some(id.to_string());
    }
    value
        .get_from_path("id")
        .and_then(Value::as_str)
        .map(str::to_string)
}

/// A Tera engine with the pack's templates and ArchitectTree's filters,
/// tests and functions. With no model the functions see an empty one
/// (checking a pack). Err: the first template that does not compile.
pub fn engine(
    templates: &std::collections::BTreeMap<String, String>,
    model: Option<&Json>,
) -> Result<Tera, String> {
    engine_with(templates, model, Arc::default())
}

fn engine_with(
    templates: &std::collections::BTreeMap<String, String>,
    model: Option<&Json>,
    diagnostics: Arc<Mutex<Vec<Diagnostic>>>,
) -> Result<Tera, String> {
    let mut tera = Tera::new();
    tera.autoescape_on(Vec::<&str>::new());
    for (name, filter) in [
        ("snake_case", snake_case as fn(&str) -> String),
        ("pascal_case", pascal_case),
        ("camel_case", camel_case),
        ("upper_snake_case", |s: &str| snake_case(s).to_uppercase()),
        ("kebab_case", |s: &str| words(s).join("-")),
        ("ros2_type", ros2_type),
        ("idl_type", idl_type),
    ] {
        tera.register_filter(name, move |s: &str, _: Kwargs, _: &State| filter(s));
    }
    // Pick items of a list by an attribute (a dotted path) and its value.
    tera.register_filter(
        "find",
        |items: Vec<Value>, kwargs: Kwargs, _: &State| -> tera::TeraResult<Value> {
            let (path, wanted) = matching(&kwargs)?;
            Ok(items
                .into_iter()
                .find(|item| item.get_from_path(path) == Some(&wanted))
                .unwrap_or_else(Value::none))
        },
    );
    tera.register_filter(
        "filter",
        |items: Vec<Value>, kwargs: Kwargs, _: &State| -> tera::TeraResult<Vec<Value>> {
            let (path, wanted) = matching(&kwargs)?;
            Ok(items
                .into_iter()
                .filter(|item| item.get_from_path(path) == Some(&wanted))
                .collect())
        },
    );
    tera.register_filter(
        "attribute_value",
        |element: &Value, kwargs: Kwargs, _: &State| -> tera::TeraResult<Value> {
            let name: &str = kwargs.must_get("name")?;
            let wanted = Value::from(name);
            Ok(element
                .get_from_path("attributes")
                .and_then(Value::as_array)
                .and_then(|a| a.iter().find(|x| x.get_from_path("name") == Some(&wanted)))
                .and_then(|a| a.get_from_path("value"))
                .map_or_else(Value::none, Value::clone))
        },
    );
    let lookup = Arc::new(model.map(Lookup::new).unwrap_or_default());
    let found = lookup.clone();
    tera.register_function("element", move |kwargs: Kwargs, _: &State| {
        let id: &str = kwargs.must_get("id")?;
        Ok::<Value, tera::Error>(found.elements.get(id).cloned().unwrap_or_else(Value::none))
    });
    let found = lookup.clone();
    tera.register_test(
        "specializing",
        move |value: &Value, kwargs: Kwargs, _: &State| -> tera::TeraResult<bool> {
            let name: &str = kwargs.must_get("name")?;
            Ok(element_id(value).is_some_and(|id| found.specializes(&id, name)))
        },
    );
    tera.register_function("diagnostic", move |kwargs: Kwargs, _: &State| {
        let severity: &str = kwargs.get("severity")?.unwrap_or("error");
        if !matches!(severity, "error" | "warning" | "info") {
            return Err(tera::Error::message(
                "diagnostic: severity is error, warning or info",
            ));
        }
        let message: &str = kwargs.must_get("message")?;
        let element = kwargs.get::<&Value>("element")?.and_then(element_id);
        let mut diagnostics = diagnostics.lock().expect("diagnostics");
        if diagnostics.len() >= MAX_DIAGNOSTICS {
            return Err(tera::Error::message(format!(
                "diagnostic: more than {MAX_DIAGNOSTICS} diagnostics"
            )));
        }
        diagnostics.push(Diagnostic {
            severity: severity.to_string(),
            element,
            message: cut(message, MAX_DIAGNOSTIC_BYTES).to_string(),
        });
        Ok::<&str, tera::Error>("")
    });
    tera.register_function("range", |kwargs: Kwargs, _: &State| {
        let start = kwargs.get::<i128>("start")?.unwrap_or_default();
        let end = kwargs.must_get::<i128>("end")?;
        let step = kwargs.get::<i128>("step_by")?.unwrap_or(1);
        if step <= 0 || end < start || (end - start) / step > MAX_RANGE {
            return Err(tera::Error::message(format!(
                "range: from start to end by a positive step_by, at most {MAX_RANGE} numbers"
            )));
        }
        Ok::<Vec<i128>, tera::Error>((start..end).step_by(step as usize).collect())
    });
    tera.add_raw_templates(templates.iter().map(|(k, v)| (k.as_str(), v.as_str())))
        .map_err(|e| error_text(&e))?;
    Ok(tera)
}

/// The `attribute` and `value` arguments of `find` and `filter`.
fn matching(kwargs: &Kwargs) -> tera::TeraResult<(&str, Value)> {
    Ok((kwargs.must_get("attribute")?, kwargs.must_get("value")?))
}

/// A Tera error with its causes (Tera puts the template's report there).
fn error_text(error: &tera::Error) -> String {
    let mut text = error.to_string();
    let mut source = std::error::Error::source(error);
    while let Some(cause) = source {
        text.push_str(&format!("\n{cause}"));
        source = cause.source();
    }
    text
}

/// `text` cut to at most `max` bytes, at a character boundary.
fn cut(text: &str, max: usize) -> &str {
    let mut end = text.len().min(max);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

/// A writer that refuses to go over the output budget.
struct Budget<'a> {
    out: Vec<u8>,
    left: &'a mut usize,
    /// What the error says when the budget runs out.
    over: &'static str,
}

impl Write for Budget<'_> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        if buf.len() > *self.left {
            return Err(std::io::Error::other(self.over));
        }
        *self.left -= buf.len();
        self.out.extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// A generated file's path: relative, `/`-separated, no `..`, not under
/// `.architecttree/` (where the zip's record goes).
pub fn check_path(path: &str) -> Result<(), String> {
    let bad = path.is_empty()
        || path.len() > 512
        || path.starts_with('/')
        || path.contains('\\')
        || path.contains('\0')
        || path.contains(':')
        || path
            .split('/')
            .any(|part| part.is_empty() || part == "." || part == "..")
        || path.starts_with(".architecttree/");
    if bad {
        Err(format!("\"{path}\" is not a relative file path."))
    } else {
        Ok(())
    }
}

/// The options with their defaults, checked against the manifest.
pub fn options(
    pack_options: &[crate::pack::OptionDef],
    given: &Map<String, Json>,
) -> Result<Map<String, Json>, String> {
    let mut values = Map::new();
    for (name, value) in given {
        let Some(option) = pack_options.iter().find(|o| &o.name == name) else {
            return Err(format!("The generator has no option \"{name}\"."));
        };
        check_option(option, value).map_err(|e| format!("Option \"{name}\" {e}"))?;
        values.insert(name.clone(), value.clone());
    }
    for option in pack_options {
        if !values.contains_key(&option.name) {
            values.insert(
                option.name.clone(),
                option.default.clone().unwrap_or(Json::Null),
            );
        }
    }
    Ok(values)
}

/// The elements a `for_each` names, in the model's order.
fn select<'a>(model: &'a Json, root: Option<&'a Json>, selector: &str) -> Vec<&'a Json> {
    let mut elements: Vec<&Json> = model["elements"].as_array().into_iter().flatten().collect();
    let uml = model["language"] == "uml";
    if uml {
        // A UML model also holds the classifiers outside the root that
        // those under it refer to: files are made only for those under it.
        elements.retain(|e| e["inRoot"] != false);
    }
    let of_type = |ty: &str| -> Vec<&'a Json> {
        elements
            .iter()
            .copied()
            .filter(|e| e["type"] == ty)
            .collect()
    };
    let by_id = |id: &str| elements.iter().copied().find(|e| e["id"] == id);
    match selector {
        "elements" => elements.clone(),
        "packages" => of_type("Package"),
        "classifiers" if uml => elements
            .iter()
            .copied()
            .filter(|e| e["type"] != "Package")
            .collect(),
        "classes" if uml => of_type("Class"),
        "interfaces" if uml => of_type("Interface"),
        "enumerations" if uml => of_type("Enumeration"),
        "data_types" if uml => of_type("DataType"),
        _ if uml => Vec::new(),
        "part_definitions" => of_type("PartDefinition"),
        "port_definitions" => of_type("PortDefinition"),
        "attribute_definitions" => of_type("AttributeDefinition"),
        "item_definitions" => of_type("ItemDefinition"),
        "interface_definitions" => of_type("InterfaceDefinition"),
        "part_usages_of_root" => root
            .map(|r| {
                r["parts"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|p| by_id(p["id"].as_str()?))
                    .collect()
            })
            .unwrap_or_default(),
        "parts_of_root" => {
            let mut seen = HashSet::new();
            root.map(|r| {
                r["parts"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|p| p["typeId"].as_str())
                    .filter(|id| seen.insert(*id))
                    .filter_map(by_id)
                    .collect()
            })
            .unwrap_or_default()
        }
        _ => Vec::new(),
    }
}

const OUTPUT_TOO_LARGE: &str = "the output is larger than 20 MB";
const _: () = assert!(MAX_OUTPUT_BYTES == 20 * 1024 * 1024);

/// A rule's `path` or `where`, rendered within [`MAX_RULE_BYTES`].
fn render_rule(tera: &Tera, input: &str, context: &Context) -> Result<String, String> {
    let mut left = MAX_RULE_BYTES;
    let mut out = Budget {
        out: Vec::new(),
        left: &mut left,
        over: "longer than 4096 bytes",
    };
    tera.render_str_to(input, context, false, &mut out)
        .map_err(|e| error_text(&e))?;
    String::from_utf8(out.out).map_err(|_| "not UTF-8".to_string())
}

/// Generates the files of a template pack from a generation model.
/// Err: the generation failed (a template error, a bad path, a limit).
pub fn generate(
    pack: &Pack,
    model: &Json,
    options: &Map<String, Json>,
    generator: &Json,
) -> Result<Output, String> {
    let diagnostics = Arc::new(Mutex::new(Vec::new()));
    let tera = engine_with(&pack.templates, Some(model), diagnostics.clone())?;
    let root = model["root"]
        .as_str()
        .and_then(|id| model["elements"].as_array()?.iter().find(|e| e["id"] == id));
    let roots = &pack.manifest.generator.roots;
    if !roots.is_empty() {
        let ty = root.and_then(|r| r["type"].as_str()).unwrap_or("");
        if !roots.iter().any(|r| r == ty) {
            return Err(format!(
                "The generator starts from {}; the root is {}.",
                roots.join(" or "),
                if ty.is_empty() { "the whole model" } else { ty }
            ));
        }
    }
    let mut base = Context::new();
    base.insert("model", model);
    base.insert("root", &root.cloned().unwrap_or(Json::Null));
    base.insert("options", options);
    base.insert("generator", generator);
    let mut files: Vec<File> = Vec::new();
    let mut paths = HashSet::new();
    let mut left = MAX_OUTPUT_BYTES;
    for (i, rule) in pack.manifest.files.iter().enumerate() {
        let targets: Vec<Option<&Json>> = match &rule.for_each {
            Some(selector) => select(model, root, selector)
                .into_iter()
                .map(Some)
                .collect(),
            None => vec![None],
        };
        for target in targets {
            let mut context = base.clone();
            if let Some(e) = target {
                context.insert("e", e);
            }
            if let Some(condition) = &rule.condition {
                let kept = render_rule(
                    &tera,
                    &format!("{{% if {condition} %}}1{{% endif %}}"),
                    &context,
                )
                .map_err(|e| format!("files[{i}].where: {e}"))?;
                if kept != "1" {
                    continue;
                }
            }
            let path = render_rule(&tera, &rule.path, &context)
                .map_err(|e| format!("files[{i}].path: {e}"))?;
            let path = path.trim().to_string();
            if path.is_empty() {
                // The path's template left the file out.
                continue;
            }
            check_path(&path).map_err(|e| format!("files[{i}].path: {e}"))?;
            if !paths.insert(path.clone()) {
                return Err(format!("files[{i}]: {path} is made twice."));
            }
            if files.len() >= MAX_FILES {
                return Err(format!("The generator makes more than {MAX_FILES} files."));
            }
            let mut out = Budget {
                out: Vec::new(),
                left: &mut left,
                over: OUTPUT_TOO_LARGE,
            };
            tera.render_to(&rule.template, &context, &mut out)
                .map_err(|e| format!("{path} ({}): {}", rule.template, error_text(&e)))?;
            let content = String::from_utf8(out.out)
                .map_err(|_| format!("{path}: the output is not UTF-8."))?;
            files.push(File {
                path,
                content,
                mode: rule.mode.clone(),
            });
        }
    }
    let diagnostics = diagnostics.lock().expect("diagnostics").clone();
    Ok(Output { files, diagnostics })
}

/// The zip of an output, with `.architecttree/generated.json` recording
/// what made it and each file's mode.
pub fn zip_output(output: &Output, record: &Json) -> Vec<u8> {
    use crate::sha256_hex;
    let mut record = record.clone();
    record["files"] = json!(
        output
            .files
            .iter()
            .map(|f| json!({
                "path": f.path,
                "mode": f.mode,
                "sha256": sha256_hex(f.content.as_bytes()),
            }))
            .collect::<Vec<_>>()
    );
    let record = serde_json::to_vec_pretty(&record).unwrap_or_default();
    let mut entries: Vec<(&str, &[u8])> = output
        .files
        .iter()
        .map(|f| (f.path.as_str(), f.content.as_bytes()))
        .collect();
    entries.push((".architecttree/generated.json", &record));
    crate::pack::zip_files(&entries)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pack::{self, zip_files};

    const MANIFEST: &str = r#"
[generator]
name = "acme-ros2"
version = "1.2.0"
kind = "template"
description = "Nodes"
schema = 1
roots = ["PartDefinition"]

[[options]]
name = "distro"
type = "enum"
values = ["jazzy", "kilted"]
default = "jazzy"

[[files]]
template = "launch.py.tera"
path = "{{ root.name | snake_case }}_bringup/launch/{{ root.name | snake_case }}.launch.py"

[[files]]
for_each = "parts_of_root"
where = "e is specializing(name='ROS2Node')"
template = "node.hpp.tera"
path = "{{ e.name | snake_case }}/include/{{ e.name | snake_case }}_base.hpp"

[[files]]
for_each = "parts_of_root"
where = "e is specializing(name='ROS2Node')"
template = "node.cpp.tera"
path = "{{ e.name | snake_case }}/src/{{ e.name | snake_case }}.cpp"
mode = "once"
"#;

    fn templates() -> Vec<(&'static str, &'static str)> {
        vec![
            (
                "templates/launch.py.tera",
                "# {{ options.distro }} by {{ generator.name }}\n\
                 {% for p in root.parts %}Node(name=\"{{ p.name }}\", type=\"{{ p.type | snake_case }}\")\n{% endfor %}",
            ),
            (
                "templates/node.hpp.tera",
                "{% include \"header.tera\" %}class {{ e.name | pascal_case }}Base {\n\
                 {% for a in e.attributes %}  {{ a.type | ros2_type }} {{ a.name }}_ = {{ a.valueText }};\n{% endfor %}\
                 {% if not e.doc %}{{ diagnostic(severity='warning', element=e, message='no doc') }}{% endif %}};\n",
            ),
            ("templates/node.cpp.tera", "// {{ e.qualifiedName }}\n"),
            ("templates/header.tera", "// generated\n"),
        ]
    }

    fn pack_with(manifest: &str, templates: &[(&str, &str)]) -> Result<Pack, Vec<String>> {
        let mut files: Vec<(&str, &[u8])> = vec![(pack::MANIFEST, manifest.as_bytes())];
        files.extend(templates.iter().map(|(p, c)| (*p, c.as_bytes())));
        pack::read(&zip_files(&files))
    }

    /// The model of nav() in model.rs, reduced: System has a Talker and a
    /// Listener (both ROS2Node) and a Plain part.
    fn model() -> Json {
        let elements = json!([
            {"id": "node", "type": "PartDefinition", "name": "ROS2Node", "qualifiedName": "Nav::ROS2Node",
             "specializes": [], "typeId": null, "doc": null, "attributes": [], "parts": []},
            {"id": "talker", "type": "PartDefinition", "name": "TalkerNode", "qualifiedName": "Nav::TalkerNode",
             "specializes": ["node"], "typeId": null, "doc": "Talks.", "parts": [],
             "attributes": [{"name": "rate", "type": "Real", "valueText": "10.0"}]},
            {"id": "listener", "type": "PartDefinition", "name": "Listener", "qualifiedName": "Nav::Listener",
             "specializes": ["node"], "typeId": null, "doc": null, "attributes": [], "parts": []},
            {"id": "plain", "type": "PartDefinition", "name": "Plain", "qualifiedName": "Nav::Plain",
             "specializes": [], "typeId": null, "doc": null, "attributes": [], "parts": []},
            {"id": "system", "type": "PartDefinition", "name": "RobotSystem", "qualifiedName": "Nav::RobotSystem",
             "specializes": [], "typeId": null, "doc": null, "attributes": [],
             "parts": [
                {"id": "s.t", "name": "talker", "type": "TalkerNode", "typeId": "talker"},
                {"id": "s.l", "name": "listener", "type": "Listener", "typeId": "listener"},
                {"id": "s.l2", "name": "listener2", "type": "Listener", "typeId": "listener"},
                {"id": "s.p", "name": "plain", "type": "Plain", "typeId": "plain"},
             ]},
        ]);
        json!({"schemaVersion": 1, "root": "system", "elements": elements, "connections": [], "relationships": []})
    }

    fn defaults(pack: &Pack) -> Map<String, Json> {
        options(&pack.manifest.options, &Map::new()).unwrap()
    }

    fn about() -> Json {
        json!({"name": "acme/acme-ros2", "version": "1.2.0"})
    }

    #[test]
    fn names_convert_between_cases() {
        for (name, snake, pascal, camel) in [
            ("PathPlanner", "path_planner", "PathPlanner", "pathPlanner"),
            ("pathPlanner", "path_planner", "PathPlanner", "pathPlanner"),
            ("HTTPServer", "http_server", "HttpServer", "httpServer"),
            (
                "path-planner 2",
                "path_planner_2",
                "PathPlanner2",
                "pathPlanner2",
            ),
            ("Lidar3D", "lidar3_d", "Lidar3D", "lidar3D"),
        ] {
            assert_eq!(snake_case(name), snake, "{name}");
            assert_eq!(pascal_case(name), pascal, "{name}");
            assert_eq!(camel_case(name), camel, "{name}");
        }
        assert_eq!(ros2_type("Real"), "float64");
        assert_eq!(ros2_type("ScalarValues::Boolean"), "bool");
        assert_eq!(ros2_type("Pose"), "Pose");
        assert_eq!(idl_type("Integer"), "long long");
    }

    #[test]
    fn generates_files_per_root_and_per_selected_element() {
        let pack = pack_with(MANIFEST, &templates()).unwrap();
        let options = options(&pack.manifest.options, &Map::new()).unwrap();
        let output = generate(&pack, &model(), &options, &about()).unwrap();
        let paths: Vec<&str> = output.files.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(
            paths,
            [
                "robot_system_bringup/launch/robot_system.launch.py",
                "talker_node/include/talker_node_base.hpp",
                "listener/include/listener_base.hpp",
                "talker_node/src/talker_node.cpp",
                "listener/src/listener.cpp",
            ]
        );
        assert_eq!(
            output.files[0].content,
            "# jazzy by acme/acme-ros2\nNode(name=\"talker\", type=\"talker_node\")\n\
             Node(name=\"listener\", type=\"listener\")\nNode(name=\"listener2\", type=\"listener\")\n\
             Node(name=\"plain\", type=\"plain\")\n"
        );
        assert_eq!(
            output.files[1].content,
            "// generated\nclass TalkerNodeBase {\n  float64 rate_ = 10.0;\n};\n"
        );
        assert_eq!(output.files[0].mode, "always");
        assert_eq!(output.files[3].mode, "once");
        assert_eq!(output.files[3].content, "// Nav::TalkerNode\n");
        // The diagnostic function: Listener has no doc.
        assert_eq!(
            output.diagnostics,
            [Diagnostic {
                severity: "warning".into(),
                element: Some("listener".into()),
                message: "no doc".into(),
            }]
        );
        assert!(output.ok());
    }

    #[test]
    fn options_are_checked_and_defaulted() {
        let pack = pack_with(MANIFEST, &templates()).unwrap();
        let given = json!({"distro": "kilted"}).as_object().unwrap().clone();
        let values = options(&pack.manifest.options, &given).unwrap();
        assert_eq!(values["distro"], "kilted");
        for bad in [
            json!({"distro": "humble"}),
            json!({"nope": 1}),
            json!({"distro": 3}),
        ] {
            assert!(
                options(&pack.manifest.options, bad.as_object().unwrap()).is_err(),
                "{bad}"
            );
        }
    }

    #[test]
    fn an_error_diagnostic_makes_the_output_not_ok() {
        let mut t = templates();
        t[2] = (
            "templates/node.cpp.tera",
            "{{ diagnostic(element=e.id, message='executable is not set') }}",
        );
        let pack = pack_with(MANIFEST, &t).unwrap();
        let options = options(&pack.manifest.options, &Map::new()).unwrap();
        let output = generate(&pack, &model(), &options, &about()).unwrap();
        assert!(!output.ok());
        assert_eq!(output.diagnostics[1].severity, "error");
        assert_eq!(output.diagnostics[1].element.as_deref(), Some("talker"));
    }

    #[test]
    fn the_root_must_be_of_a_type_the_generator_starts_from() {
        let pack = pack_with(MANIFEST, &templates()).unwrap();
        let mut model = model();
        model["root"] = Json::Null;
        let error = generate(&pack, &model, &defaults(&pack), &about()).unwrap_err();
        assert!(error.contains("PartDefinition"), "{error}");
    }

    #[test]
    fn bad_paths_and_twice_made_files_fail() {
        for path in [
            "../x",
            "/abs",
            "a//b",
            "a\\b",
            "C:/x",
            ".architecttree/x",
            "a/./b",
            "",
        ] {
            assert!(check_path(path).is_err(), "{path}");
        }
        assert!(check_path("pkg/src/a.cpp").is_ok());
        let manifest = MANIFEST.replace(
            "{{ e.name | snake_case }}/src/{{ e.name | snake_case }}.cpp",
            "same.cpp",
        );
        let pack = pack_with(&manifest, &templates()).unwrap();
        let error = generate(&pack, &model(), &defaults(&pack), &about()).unwrap_err();
        assert!(error.contains("same.cpp is made twice"), "{error}");
        let manifest = MANIFEST.replace("{{ e.name | snake_case }}/src/", "../");
        let pack = pack_with(&manifest, &templates()).unwrap();
        assert!(generate(&pack, &model(), &defaults(&pack), &about()).is_err());
    }

    /// A path that renders empty leaves the file out: a file made only when
    /// something is in the model (counted in the path's own template).
    #[test]
    fn a_path_that_renders_empty_leaves_the_file_out() {
        let manifest = MANIFEST.replace(
            "path = \"{{ e.name | snake_case }}/src/{{ e.name | snake_case }}.cpp\"",
            "path = \"{% if e.doc %}{{ e.name | snake_case }}.cpp{% endif %}\"",
        );
        assert_ne!(manifest, MANIFEST);
        let pack = pack_with(&manifest, &templates()).unwrap();
        let output = generate(&pack, &model(), &defaults(&pack), &about()).unwrap();
        let cpp: Vec<&str> = output
            .files
            .iter()
            .map(|f| f.path.as_str())
            .filter(|p| p.ends_with(".cpp"))
            .collect();
        assert_eq!(cpp, ["talker_node.cpp"]);
    }

    #[test]
    fn template_errors_name_the_file() {
        let mut t = templates();
        t[2] = ("templates/node.cpp.tera", "{{ e.missing.deeper }}");
        let pack = pack_with(MANIFEST, &t).unwrap();
        let error = generate(&pack, &model(), &defaults(&pack), &about()).unwrap_err();
        assert!(error.contains("node.cpp.tera"), "{error}");
    }

    #[test]
    fn range_is_capped_and_the_output_has_a_budget() {
        let mut t = templates();
        t[2] = (
            "templates/node.cpp.tera",
            "{% for i in range(end=100000000) %}x{% endfor %}",
        );
        let pack = pack_with(MANIFEST, &t).unwrap();
        let error = generate(&pack, &model(), &defaults(&pack), &about()).unwrap_err();
        assert!(error.contains("range"), "{error}");

        // Doubling a string past the budget stops at the budget.
        t[2] = (
            "templates/node.cpp.tera",
            "{% set s = 'xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx' %}\
             {% for i in range(end=10000) %}{% for j in range(end=10000) %}{{ s }}{% endfor %}{% endfor %}",
        );
        let pack = pack_with(MANIFEST, &t).unwrap();
        let error = generate(&pack, &model(), &defaults(&pack), &about()).unwrap_err();
        assert!(error.contains("larger than 20 MB"), "{error}");
    }

    /// `find` takes the first item whose attribute (a path) has a value,
    /// `filter` all of them: a node's `package` attribute, its out ports.
    /// `attribute_value` is an element's attribute's value, or none.
    #[test]
    fn find_and_filter_pick_items_by_an_attribute() {
        let templates = std::collections::BTreeMap::from([(
            "t".to_string(),
            "{% set a = attributes | find(attribute='name', value='package') %}{{ a.value }}|\
             {{ attributes | find(attribute='name', value='nope') is none }}|\
             {% for p in ports | filter(attribute='features.0.direction', value='out') %}{{ p.name }},{% endfor %}|\
             {{ ports | filter(attribute='side', value='right') | length }}|\
             {{ e | attribute_value(name='package') }}|{{ e | attribute_value(name='nope') is none }}"
                .to_string(),
        )]);
        let tera = engine_with(&templates, None, Arc::default()).unwrap();
        let mut context = Context::new();
        let data = json!({
            "attributes": [{"name": "rate", "value": 1}, {"name": "package", "value": "demo"}],
            "ports": [
                {"name": "a", "side": "right", "features": [{"direction": "out"}]},
                {"name": "b", "side": "left", "features": [{"direction": "in"}]},
                {"name": "c", "side": "right", "features": [{"direction": "out"}]},
                {"name": "d", "side": "right", "features": []},
            ],
        });
        for key in ["attributes", "ports"] {
            context.insert(key, &data[key]);
        }
        context.insert("e", &json!({"attributes": data["attributes"]}));
        assert_eq!(
            tera.render("t", &context).unwrap(),
            "demo|true|a,c,|3|demo|true"
        );
    }

    #[test]
    fn the_zip_records_the_files_modes() {
        let pack = pack_with(MANIFEST, &templates()).unwrap();
        let output = generate(&pack, &model(), &defaults(&pack), &about()).unwrap();
        let bytes = zip_output(&output, &json!({"generator": "acme/acme-ros2"}));
        let entries = pack::unzip(&bytes, 1 << 24).unwrap();
        assert_eq!(entries.len(), 6);
        let record: Json =
            serde_json::from_slice(&entries[".architecttree/generated.json"]).unwrap();
        assert_eq!(record["generator"], "acme/acme-ros2");
        assert_eq!(record["files"][3]["mode"], "once");
        assert_eq!(record["files"][3]["sha256"].as_str().unwrap().len(), 64);
    }

    #[test]
    fn uml_selectors_make_files_only_for_what_is_under_the_root() {
        let manifest = r#"
[generator]
name = "uml-list"
version = "0.1.0"
kind = "template"
schema = 1
language = "uml"
roots = ["Package"]

[[files]]
for_each = "classifiers"
template = "c.tera"
path = "{{ e.module }}/{{ e.name }}.txt"

[[files]]
for_each = "interfaces"
template = "c.tera"
path = "traits/{{ e.name }}.txt"
"#;
        let pack = pack_with(manifest, &[("templates/c.tera", "{{ e.type }}")]).unwrap();
        let element = |id: &str, ty: &str, module: &str, in_root: bool| json!({"id": id, "type": ty, "name": id, "module": module, "inRoot": in_root});
        let model = json!({
            "schemaVersion": 1, "language": "uml", "root": "p",
            "elements": [
                element("p", "Package", "", true),
                element("Shape", "Interface", "a", true),
                element("Circle", "Class", "a", true),
                element("Outside", "Interface", "other", false),
            ],
        });
        let output = generate(&pack, &model, &Map::new(), &about()).unwrap();
        let paths: Vec<&str> = output.files.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(paths, ["a/Shape.txt", "a/Circle.txt", "traits/Shape.txt"]);
    }

    fn one_file(path: &str, condition: Option<&str>, template: &str) -> Pack {
        let condition = condition
            .map(|c| format!("where = \"{c}\"\n"))
            .unwrap_or_default();
        let manifest = format!(
            "[generator]\nname = \"x\"\nversion = \"1.0.0\"\nkind = \"template\"\n\
             description = \"x\"\nschema = 1\n\n[[files]]\nfor_each = \"elements\"\n\
             {condition}template = \"t.tera\"\npath = \"{path}\"\n"
        );
        pack_with(&manifest, &[("templates/t.tera", template)]).unwrap()
    }

    #[test]
    fn a_long_path_template_is_cut_off() {
        let pack = one_file(
            "{% for i in range(end=10000) %}{% for j in range(end=10000) %}aaaaaaaaaa{% endfor %}{% endfor %}",
            None,
            "x",
        );
        let error = generate(&pack, &model(), &Map::new(), &about()).unwrap_err();
        assert!(error.contains("files[0].path"), "{error}");
        assert!(error.contains("longer than"), "{error}");
    }

    #[test]
    fn diagnostics_are_limited_in_number_and_length() {
        let long = "a".repeat(5000);
        let pack = one_file(
            "{{ e.id }}.txt",
            None,
            &format!("{{{{ diagnostic(severity='info', message='{long}') }}}}"),
        );
        let output = generate(&pack, &model(), &Map::new(), &about()).unwrap();
        assert_eq!(output.diagnostics.len(), 5);
        assert!(output.diagnostics[0].message.len() <= MAX_DIAGNOSTIC_BYTES);
        let pack = one_file(
            "{{ e.id }}.txt",
            None,
            "{% for i in range(end=10000) %}{{ diagnostic(severity='info', message='m') }}{% endfor %}",
        );
        let error = generate(&pack, &model(), &Map::new(), &about()).unwrap_err();
        assert!(
            error.contains(&format!("more than {MAX_DIAGNOSTICS} diagnostics")),
            "{error}"
        );
    }
}
