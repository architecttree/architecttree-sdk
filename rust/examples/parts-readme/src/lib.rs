//! An example WASM generator: a README.md listing the parts of a system
//! (the root part def) and their ports, and a NOTES.md of yours, made once.

use architecttree_generator::model::Model;
use architecttree_generator::{Generator, Output, names};

struct PartsReadme;

impl Generator for PartsReadme {
    fn describe() -> String {
        // The definition is the TOML next to Cargo.toml, as JSON.
        serde_json::json!({
            "name": "parts-readme",
            "version": "0.1.0",
            "kind": "wasm",
            "schema": 1,
            "roots": ["PartDefinition"],
            "options": [{"name": "title", "type": "string", "default": ""}],
        })
        .to_string()
    }

    fn generate(model: String, options: String) -> Result<Output, String> {
        let model = Model::parse(&model)?;
        let options: serde_json::Value =
            serde_json::from_str(&options).map_err(|e| e.to_string())?;
        let root = model
            .root_element()
            .ok_or("Choose a system (part def) to start from.")?;
        let title = options["title"]
            .as_str()
            .filter(|t| !t.is_empty())
            .unwrap_or(&root.name);
        let mut out = Output::default();
        let mut text = format!("# {title}\n");
        if let Some(doc) = &root.doc {
            text.push_str(&format!("\n{doc}\n"));
        }
        text.push_str("\n| Part | Type | Ports |\n| --- | --- | --- |\n");
        for part in &root.parts {
            let definition = part.type_id.as_deref().and_then(|id| model.element(id));
            let ports: Vec<String> = definition
                .map(|d| d.ports.iter().map(|p| p.name.clone()).collect())
                .unwrap_or_default();
            if definition.is_none() {
                out.warning(Some(&part.id), format!("{} has no type.", part.name));
            }
            text.push_str(&format!(
                "| {} | {} | {} |\n",
                part.name,
                part.type_name.as_deref().unwrap_or("-"),
                ports.join(", ")
            ));
        }
        out.add("README.md", text);
        out.add_once(
            format!("docs/{}-notes.md", names::kebab_case(&root.name)),
            "Your notes: generating again does not change this file.\n",
        );
        Ok(out)
    }
}

architecttree_generator::export!(PartsReadme);
