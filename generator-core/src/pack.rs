//! Generator packs (docs/design/code-generators.md, "1. テンプレートの生成器"):
//! a zip with `architecttree-generator.toml` and, for a template generator,
//! its Tera templates under `templates/`. Reading a pack checks everything
//! that can be checked without a model: the manifest's shape and that every
//! template compiles.

use std::collections::{BTreeMap, HashSet};
use std::io::{Cursor, Read};

use serde::{Deserialize, Serialize};

pub const MANIFEST: &str = "architecttree-generator.toml";
/// A template pack's size, zipped and unzipped.
pub const MAX_PACK_BYTES: usize = 5 * 1024 * 1024;
pub const MAX_TEMPLATES: usize = 200;
/// The most entries a pack's zip may hold, and file rules and options its
/// manifest may hold.
pub const MAX_ZIP_ENTRIES: usize = 500;
pub const MAX_FILE_RULES: usize = 100;
pub const MAX_OPTIONS: usize = 50;
/// The generation model schema versions this server can give.
pub const SCHEMA_VERSIONS: [i64; 1] = [crate::SCHEMA_VERSION];

/// What `for_each` may name: the elements a file is made for. The first
/// ones mean the same in both languages; the rest are SysML's or UML's.
pub const SELECTORS: [&str; 9] = [
    "elements",
    "packages",
    "part_definitions",
    "port_definitions",
    "attribute_definitions",
    "item_definitions",
    "interface_definitions",
    "parts_of_root",
    "part_usages_of_root",
];

/// What `for_each` may name in a generator of UML models
/// (contracts/uml-generation-model.schema.json): only the elements under
/// the root.
pub const UML_SELECTORS: [&str; 7] = [
    "elements",
    "packages",
    "classifiers",
    "classes",
    "interfaces",
    "enumerations",
    "data_types",
];

/// The modeling languages a generator may read: SysML v2 (the default)
/// or UML.
pub const LANGUAGES: [&str; 2] = ["sysml", "uml"];

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub generator: Header,
    #[serde(default)]
    pub options: Vec<OptionDef>,
    #[serde(default)]
    pub files: Vec<FileRule>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Header {
    pub name: String,
    pub version: String,
    pub kind: String,
    #[serde(default)]
    pub description: String,
    pub schema: i64,
    #[serde(default)]
    pub roots: Vec<String>,
    /// The language of the models it reads (`sysml` when left out).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
}

impl Header {
    /// The language of the models it reads.
    pub fn language(&self) -> &str {
        self.language.as_deref().unwrap_or("sysml")
    }

    /// What its `for_each` may name.
    pub fn selectors(&self) -> &'static [&'static str] {
        if self.language() == "uml" {
            &UML_SELECTORS
        } else {
            &SELECTORS
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct OptionDef {
    pub name: String,
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub values: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<serde_json::Value>,
    #[serde(default)]
    pub description: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct FileRule {
    pub template: String,
    pub path: String,
    #[serde(default = "always")]
    pub mode: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub for_each: Option<String>,
    #[serde(default, rename = "where", skip_serializing_if = "Option::is_none")]
    pub condition: Option<String>,
}

fn always() -> String {
    "always".to_string()
}

/// A pack read from its zip.
#[derive(Debug)]
pub struct Pack {
    pub manifest: Manifest,
    /// Templates by their path under `templates/`.
    pub templates: BTreeMap<String, String>,
}

/// Lowercase letters, digits and hyphens, 1 to 64, not starting or ending
/// with a hyphen.
pub fn valid_name(name: &str) -> bool {
    (1..=64).contains(&name.len())
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        && !name.starts_with('-')
        && !name.ends_with('-')
}

/// The entries of a zip by path, with a top folder holding the manifest
/// taken off (`my-gen/architecttree-generator.toml`). Directories are left
/// out; a path that leaves the archive is an error.
pub fn unzip(bytes: &[u8], max: usize) -> Result<BTreeMap<String, Vec<u8>>, String> {
    let mut archive = open(bytes)?;
    let mut entries = BTreeMap::new();
    let mut total = 0usize;
    for i in 0..archive.len() {
        let mut file = archive
            .by_index(i)
            .map_err(|e| format!("Cannot read the zip: {e}"))?;
        if file.is_dir() {
            continue;
        }
        let name = file.name().map_err(|e| e.to_string())?.replace('\\', "/");
        if file.enclosed_name().is_none() || name.starts_with('/') || name.contains("/../") {
            return Err(format!("{name}: the path leaves the archive."));
        }
        if file.is_symlink() {
            return Err(format!("{name}: links are not allowed."));
        }
        let mut content = Vec::new();
        let left = max.saturating_sub(total) + 1;
        (&mut file)
            .take(left as u64)
            .read_to_end(&mut content)
            .map_err(|e| format!("{name}: {e}"))?;
        total += content.len();
        if total > max {
            return Err(format!(
                "The pack is larger than {} MB unzipped.",
                max / 1024 / 1024
            ));
        }
        entries.insert(name, content);
    }
    // A single top folder (as GitHub's archives have) is taken off.
    if !entries.contains_key(MANIFEST) {
        let found: Vec<String> = entries
            .keys()
            .filter(|k| k.ends_with(&format!("/{MANIFEST}")) && k.matches('/').count() == 1)
            .cloned()
            .collect();
        if let [path] = found.as_slice() {
            let prefix = path.trim_end_matches(MANIFEST).to_string();
            entries = entries
                .into_iter()
                .filter_map(|(k, v)| Some((k.strip_prefix(&prefix)?.to_string(), v)))
                .collect();
        }
    }
    Ok(entries)
}

/// A zip archive of at most [`MAX_ZIP_ENTRIES`] entries.
fn open(bytes: &[u8]) -> Result<zip::ZipArchive<Cursor<&[u8]>>, String> {
    let archive =
        zip::ZipArchive::new(Cursor::new(bytes)).map_err(|e| format!("Not a zip file: {e}"))?;
    if archive.len() > MAX_ZIP_ENTRIES {
        return Err(format!("The zip has more than {MAX_ZIP_ENTRIES} entries."));
    }
    Ok(archive)
}

/// The first of `names` that the zip holds (at its top, or in a single top
/// folder with the manifest, as [`unzip`] reads it), unzipped alone: at
/// most `max` bytes.
pub fn unzip_one(bytes: &[u8], names: &[&str], max: usize) -> Result<Option<Vec<u8>>, String> {
    let mut archive = open(bytes)?;
    let paths: Vec<String> = archive
        .file_names()
        .map(|n| n.map(|n| n.replace('\\', "/")))
        .collect::<Result<_, _>>()
        .map_err(|e| format!("Cannot read the zip: {e}"))?;
    let prefix = if paths.iter().any(|p| p == MANIFEST) {
        String::new()
    } else {
        let found: Vec<&String> = paths
            .iter()
            .filter(|p| p.ends_with(&format!("/{MANIFEST}")) && p.matches('/').count() == 1)
            .collect();
        match found.as_slice() {
            [path] => path.trim_end_matches(MANIFEST).to_string(),
            _ => String::new(),
        }
    };
    for name in names {
        let path = format!("{prefix}{name}");
        if !paths.contains(&path) {
            continue;
        }
        let file = archive
            .by_name(&path)
            .map_err(|e| format!("Cannot read the zip: {e}"))?;
        let mut content = Vec::new();
        file.take(max as u64 + 1)
            .read_to_end(&mut content)
            .map_err(|e| format!("{path}: {e}"))?;
        if content.len() > max {
            return Err(format!("{path} is larger than {max} bytes."));
        }
        return Ok(Some(content));
    }
    Ok(None)
}

/// The manifest of a pack's entries, checked. Errors are messages naming
/// what is wrong.
pub fn manifest(entries: &BTreeMap<String, Vec<u8>>) -> Result<Manifest, Vec<String>> {
    let Some(bytes) = entries.get(MANIFEST) else {
        return Err(vec![format!("The pack has no {MANIFEST}.")]);
    };
    let text = std::str::from_utf8(bytes).map_err(|_| vec![format!("{MANIFEST} is not UTF-8.")])?;
    let manifest: Manifest =
        toml::from_str(text).map_err(|e| vec![format!("{MANIFEST}: {}", e.message())])?;
    let mut errors = Vec::new();
    let header = &manifest.generator;
    if !valid_name(&header.name) {
        errors.push(format!(
            "generator.name \"{}\" must be lowercase letters, digits and hyphens.",
            header.name
        ));
    }
    if semver::Version::parse(&header.version).is_err() {
        errors.push(format!(
            "generator.version \"{}\" is not a semantic version (1.2.0).",
            header.version
        ));
    }
    if !matches!(header.kind.as_str(), "template" | "wasm" | "behavior") {
        errors.push("generator.kind must be \"template\", \"wasm\" or \"behavior\".".to_string());
    }
    if !SCHEMA_VERSIONS.contains(&header.schema) {
        errors.push(format!(
            "generator.schema {} is not a generation model version this server gives ({:?}).",
            header.schema, SCHEMA_VERSIONS
        ));
    }
    if !LANGUAGES.contains(&header.language()) {
        errors.push(format!(
            "generator.language \"{}\" is not one of {}.",
            header.language(),
            LANGUAGES.join(", ")
        ));
    }
    if header.description.chars().count() > 1000 {
        errors.push("generator.description is longer than 1000 characters.".to_string());
    }
    let mut names = HashSet::new();
    if manifest.files.len() > MAX_FILE_RULES {
        errors.push(format!(
            "The manifest has more than {MAX_FILE_RULES} file rules."
        ));
    }
    if manifest.options.len() > MAX_OPTIONS {
        errors.push(format!("The manifest has more than {MAX_OPTIONS} options."));
    }
    for option in manifest.options.iter().take(MAX_OPTIONS) {
        if !names.insert(option.name.as_str()) {
            errors.push(format!("Option \"{}\" is defined twice.", option.name));
        }
        if option.name.is_empty()
            || !option
                .name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_')
        {
            errors.push(format!(
                "Option name \"{}\" must be letters, digits and _.",
                option.name
            ));
        }
        match option.kind.as_str() {
            "string" | "bool" | "int" => {}
            "enum" if !option.values.is_empty() => {}
            "enum" => errors.push(format!("Option \"{}\" needs values.", option.name)),
            other => errors.push(format!(
                "Option \"{}\" has type \"{other}\" (string, bool, int or enum).",
                option.name
            )),
        }
        if let Some(default) = &option.default
            && let Err(message) = check_option(option, default)
        {
            errors.push(format!(
                "The default of option \"{}\": {message}",
                option.name
            ));
        }
    }
    if header.kind == "behavior" && !manifest.files.is_empty() {
        errors.push("A behavior has no [[files]]: it runs in a simulation.".to_string());
    }
    if header.kind == "template" {
        if manifest.files.is_empty() {
            errors.push("A template generator needs [[files]].".to_string());
        }
        for (i, file) in manifest.files.iter().enumerate() {
            let at = format!("files[{i}]");
            if !entries.contains_key(&format!("templates/{}", file.template)) {
                errors.push(format!(
                    "{at}: templates/{} is not in the pack.",
                    file.template
                ));
            }
            if !matches!(file.mode.as_str(), "always" | "once") {
                errors.push(format!("{at}: mode must be \"always\" or \"once\"."));
            }
            let selectors = header.selectors();
            if let Some(selector) = &file.for_each
                && !selectors.contains(&selector.as_str())
            {
                errors.push(format!(
                    "{at}: for_each \"{selector}\" is not one of {}.",
                    selectors.join(", ")
                ));
            }
            if let Some(condition) = &file.condition {
                if file.for_each.is_none() {
                    errors.push(format!("{at}: where needs for_each."));
                }
                if ["{%", "%}", "{{", "}}", "{#", "#}"]
                    .iter()
                    .any(|t| condition.contains(t))
                {
                    errors.push(format!("{at}: where is an expression, without {{% %}}."));
                }
            }
        }
    }
    if errors.is_empty() {
        Ok(manifest)
    } else {
        Err(errors)
    }
}

/// Whether `value` suits the option.
pub fn check_option(option: &OptionDef, value: &serde_json::Value) -> Result<(), String> {
    let ok = match option.kind.as_str() {
        "string" => value.is_string(),
        "bool" => value.is_boolean(),
        "int" => value.is_i64(),
        "enum" => value
            .as_str()
            .is_some_and(|v| option.values.iter().any(|x| x == v)),
        _ => false,
    };
    if ok {
        Ok(())
    } else if option.kind == "enum" {
        Err(format!("must be one of {}.", option.values.join(", ")))
    } else {
        Err(format!("must be a {}.", option.kind))
    }
}

/// Reads a template pack: its manifest and templates, each template
/// compiled once to find syntax errors.
pub fn read(bytes: &[u8]) -> Result<Pack, Vec<String>> {
    if bytes.len() > MAX_PACK_BYTES {
        return Err(vec![format!(
            "The pack is larger than {} MB.",
            MAX_PACK_BYTES / 1024 / 1024
        )]);
    }
    let entries = unzip(bytes, MAX_PACK_BYTES).map_err(|e| vec![e])?;
    let manifest = manifest(&entries)?;
    if manifest.generator.kind != "template" {
        return Err(vec![
            "Only template generators can be read as a template pack.".to_string(),
        ]);
    }
    let mut templates = BTreeMap::new();
    let mut errors = Vec::new();
    for (path, content) in &entries {
        let Some(name) = path.strip_prefix("templates/") else {
            continue;
        };
        match String::from_utf8(content.clone()) {
            Ok(text) => {
                templates.insert(name.to_string(), text);
            }
            Err(_) => errors.push(format!("{path} is not UTF-8.")),
        }
    }
    if templates.len() > MAX_TEMPLATES {
        errors.push(format!("The pack has more than {MAX_TEMPLATES} templates."));
    }
    if errors.is_empty()
        && let Err(error) = crate::template::engine(&templates, None)
    {
        errors.push(error);
    }
    if errors.is_empty() {
        Ok(Pack {
            manifest,
            templates,
        })
    } else {
        Err(errors)
    }
}

/// A zip of these files (for tests and for packs made on the server).
pub fn zip_files(files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let options = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated)
        .unix_permissions(0o644);
    for (path, content) in files {
        writer.start_file(*path, options).expect("a zip entry");
        std::io::Write::write_all(&mut writer, content).expect("zip content");
    }
    writer.finish().expect("a zip").into_inner()
}

#[cfg(test)]
mod tests {
    use super::*;

    const GOOD: &str = r#"
[generator]
name = "acme-gen"
version = "0.1.0"
kind = "template"
schema = 1

[[files]]
template = "a.tera"
path = "a.txt"
"#;

    fn errors(manifest: &str, templates: &[(&str, &str)]) -> Vec<String> {
        let mut files: Vec<(&str, &[u8])> = vec![(MANIFEST, manifest.as_bytes())];
        files.extend(templates.iter().map(|(p, c)| (*p, c.as_bytes())));
        read(&zip_files(&files)).err().unwrap_or_default()
    }

    #[test]
    fn a_good_pack_reads_also_inside_a_top_folder() {
        assert!(errors(GOOD, &[("templates/a.tera", "hi")]).is_empty());
        let zip = zip_files(&[
            ("acme-gen/architecttree-generator.toml", GOOD.as_bytes()),
            ("acme-gen/templates/a.tera", b"hi"),
        ]);
        let pack = read(&zip).unwrap();
        assert_eq!(pack.manifest.generator.name, "acme-gen");
        assert_eq!(pack.templates.keys().collect::<Vec<_>>(), ["a.tera"]);
    }

    #[test]
    fn a_behavior_needs_no_files_or_roots() {
        let manifest =
            "[generator]\nname = \"gain\"\nversion = \"0.1.0\"\nkind = \"behavior\"\nschema = 1\n";
        let entries = unzip(
            &zip_files(&[(MANIFEST, manifest.as_bytes())]),
            MAX_PACK_BYTES,
        )
        .unwrap();
        let manifest = super::manifest(&entries).unwrap();
        assert_eq!(manifest.generator.kind, "behavior");
        let with_files = format!(
            "{manifest}[[files]]\ntemplate = \"a.tera\"\npath = \"a\"\n",
            manifest = "[generator]\nname = \"gain\"\nversion = \"0.1.0\"\nkind = \"behavior\"\nschema = 1\n"
        );
        let entries = unzip(
            &zip_files(&[(MANIFEST, with_files.as_bytes())]),
            MAX_PACK_BYTES,
        )
        .unwrap();
        let errors = super::manifest(&entries).unwrap_err().join(" ");
        assert!(errors.contains("files"), "{errors}");
    }

    #[test]
    fn bad_manifests_say_what_is_wrong() {
        let cases = [
            (GOOD.replace("acme-gen", "Acme Gen"), "generator.name"),
            (GOOD.replace("0.1.0", "1"), "semantic version"),
            (GOOD.replace("\"template\"", "\"python\""), "generator.kind"),
            (GOOD.replace("schema = 1", "schema = 9"), "generator.schema"),
            (
                GOOD.replace("a.tera", "b.tera"),
                "templates/b.tera is not in the pack",
            ),
            (
                GOOD.replace("path = \"a.txt\"", "path = \"a.txt\"\nmode = \"sometimes\""),
                "mode",
            ),
            (
                GOOD.replace(
                    "path = \"a.txt\"",
                    "path = \"a.txt\"\nfor_each = \"everything\"",
                ),
                "for_each",
            ),
            (
                GOOD.replace("path = \"a.txt\"", "path = \"a.txt\"\nwhere = \"true\""),
                "where needs for_each",
            ),
            (
                GOOD.replace("path = \"a.txt\"", "path = \"a.txt\"\ncolour = 1"),
                "unknown field",
            ),
            (
                format!("{GOOD}\n[[options]]\nname = \"x\"\ntype = \"enum\"\n"),
                "needs values",
            ),
            (
                format!("{GOOD}\n[[options]]\nname = \"x\"\ntype = \"bool\"\ndefault = \"yes\"\n"),
                "must be a bool",
            ),
        ];
        for (manifest, expected) in cases {
            let found = errors(&manifest, &[("templates/a.tera", "hi")]);
            assert!(
                found.iter().any(|e| e.contains(expected)),
                "{expected}: {found:?}"
            );
        }
        assert!(errors("nonsense = [", &[])[0].contains(MANIFEST));
        let zip = zip_files(&[("templates/a.tera", b"hi")]);
        assert!(read(&zip).unwrap_err()[0].contains("has no"));
    }

    #[test]
    fn a_uml_generator_has_its_own_selectors() {
        let uml = GOOD.replace("schema = 1", "schema = 1\nlanguage = \"uml\"");
        let with = |manifest: &str, selector: &str| {
            errors(
                &manifest.replace(
                    "path = \"a.txt\"",
                    &format!("path = \"a.txt\"\nfor_each = \"{selector}\""),
                ),
                &[("templates/a.tera", "hi")],
            )
        };
        assert!(with(&uml, "classes").is_empty());
        assert!(with(&uml, "packages").is_empty());
        assert!(with(&uml, "part_definitions")[0].contains("for_each"));
        assert!(with(GOOD, "classes")[0].contains("for_each"));
        let found = errors(
            &GOOD.replace("schema = 1", "schema = 1\nlanguage = \"cobol\""),
            &[("templates/a.tera", "hi")],
        );
        assert!(found[0].contains("generator.language"), "{found:?}");
        let pack = read(&zip_files(&[
            (MANIFEST, uml.as_bytes()),
            ("templates/a.tera", b"hi"),
        ]))
        .unwrap();
        assert_eq!(pack.manifest.generator.language(), "uml");
    }

    #[test]
    fn templates_must_compile() {
        let found = errors(GOOD, &[("templates/a.tera", "{% for x in %}")]);
        assert!(found[0].contains("a.tera"), "{found:?}");
        let found = errors(GOOD, &[("templates/a.tera", "{{ x | no_such_filter }}")]);
        assert!(found[0].contains("no_such_filter"), "{found:?}");
        // Including a template that is not in the pack.
        let found = errors(
            GOOD,
            &[("templates/a.tera", "{% include \"/etc/passwd\" %}")],
        );
        assert!(!found.is_empty());
    }

    #[test]
    fn zips_that_leave_the_archive_or_are_too_big_are_refused() {
        let zip = zip_files(&[("../evil", b"x")]);
        assert!(unzip(&zip, MAX_PACK_BYTES).unwrap_err().contains("leaves"));
        let big = vec![b'a'; 2000];
        let zip = zip_files(&[("a", &big)]);
        assert!(unzip(&zip, 1000).unwrap_err().contains("larger"));
        assert!(unzip(b"not a zip", 1000).is_err());
    }

    #[test]
    fn zips_with_too_many_entries_are_refused() {
        let names: Vec<String> = (0..=MAX_ZIP_ENTRIES).map(|i| format!("f{i}")).collect();
        let files: Vec<(&str, &[u8])> = names.iter().map(|n| (n.as_str(), &b""[..])).collect();
        let error = unzip(&zip_files(&files), MAX_PACK_BYTES).unwrap_err();
        assert!(error.contains("more than"), "{error}");
        let error = unzip_one(&zip_files(&files), &["f1"], MAX_PACK_BYTES).unwrap_err();
        assert!(error.contains("more than"), "{error}");
    }

    #[test]
    fn one_entry_is_taken_out_also_inside_a_top_folder() {
        let zip = zip_files(&[(MANIFEST, b"m"), ("generator.wasm", b"w"), ("x", b"x")]);
        assert_eq!(
            unzip_one(&zip, &["generator.wasm"], 100).unwrap(),
            Some(b"w".to_vec())
        );
        assert_eq!(unzip_one(&zip, &["nope"], 100).unwrap(), None);
        let zip = zip_files(&[
            ("top/architecttree-generator.toml", b"m"),
            ("top/behavior.wasm", b"b"),
        ]);
        assert_eq!(
            unzip_one(&zip, &["generator.wasm", "behavior.wasm"], 100).unwrap(),
            Some(b"b".to_vec())
        );
        let zip = zip_files(&[(MANIFEST, b"m"), ("generator.wasm", &[0u8; 200])]);
        assert!(unzip_one(&zip, &["generator.wasm"], 100).is_err());
    }

    #[test]
    fn manifests_with_too_many_rules_or_options_are_refused() {
        let rules =
            "[[files]]\ntemplate = \"a.tera\"\npath = \"a.txt\"\n".repeat(MAX_FILE_RULES + 1);
        let manifest = GOOD.replace(
            "[[files]]\ntemplate = \"a.tera\"\npath = \"a.txt\"\n",
            &rules,
        );
        let found = errors(&manifest, &[("templates/a.tera", "hi")]);
        assert!(found.iter().any(|e| e.contains("file rules")), "{found:?}");
        let options: String = (0..=MAX_OPTIONS)
            .map(|i| format!("[[options]]\nname = \"o{i}\"\ntype = \"string\"\n"))
            .collect();
        let found = errors(&format!("{GOOD}\n{options}"), &[("templates/a.tera", "hi")]);
        assert!(found.iter().any(|e| e.contains("options")), "{found:?}");
    }
}
