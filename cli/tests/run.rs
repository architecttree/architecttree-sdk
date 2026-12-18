//! Running a WASM generator with wasmtime (docs/design/code-generators.md
//! 「CLI と CI」, #412): the example sdk/rust/examples/parts-readme, as
//! built into tests/fixtures/ (the server's tests use the same file).

use architecttree_gen::{Mode, run_component, write_into};
use serde_json::json;

const COMPONENT: &[u8] = include_bytes!("fixtures/parts-readme.wasm");

fn model() -> String {
    let element = |id: &str, ty: &str, name: &str, extra: serde_json::Value| {
        let mut e = json!({
            "id": id, "type": ty, "name": name, "qualifiedName": format!("Drone::{name}"),
            "owner": "pkg", "doc": null, "typeId": null, "typeName": null, "specializes": [],
            "properties": {}, "attributes": [], "ports": [], "parts": [], "metadata": {},
            "resolvedSource": null, "library": null,
        });
        for (k, v) in extra.as_object().unwrap() {
            e[k] = v.clone();
        }
        e
    };
    json!({
        "schemaVersion": 1,
        "project": {"owner": "alice", "slug": "drone", "version": 3, "branch": null},
        "root": "sys",
        "elements": [
            element("sys", "PartDefinition", "DroneSystem", json!({
                "doc": "A small drone.",
                "parts": [
                    {"id": "sys.motor", "name": "motor", "type": "Motor", "typeId": "motor",
                     "multiplicity": "4", "inherited": false},
                    {"id": "sys.cam", "name": "camera", "type": null, "typeId": null,
                     "multiplicity": "1", "inherited": false},
                ],
            })),
            element("motor", "PartDefinition", "Motor", json!({
                "ports": [{"id": "motor.power", "name": "power", "type": null, "typeId": null,
                           "multiplicity": "1", "inherited": false, "conjugated": false,
                           "direction": null, "side": "bottom", "features": []}],
            })),
        ],
        "connections": [],
        "relationships": [],
    })
    .to_string()
}

#[test]
fn a_component_generates_files_and_diagnostics() {
    let output = run_component(COMPONENT, &model(), &json!({"title": ""}).to_string()).unwrap();
    let readme = output.files.iter().find(|f| f.path == "README.md").unwrap();
    let text = String::from_utf8(readme.content.clone()).unwrap();
    assert!(
        text.starts_with("# DroneSystem\n\nA small drone.\n"),
        "{text}"
    );
    assert!(text.contains("| motor | Motor | power |"), "{text}");
    assert!(text.contains("| camera | - |  |"), "{text}");
    assert_eq!(readme.mode, Mode::Always);
    let notes = output
        .files
        .iter()
        .find(|f| f.path == "docs/drone-system-notes.md")
        .unwrap();
    assert_eq!(notes.mode, Mode::Once);
    assert_eq!(output.diagnostics.len(), 1);
    assert_eq!(output.diagnostics[0].severity, "warning");
    assert_eq!(output.diagnostics[0].element.as_deref(), Some("sys.cam"));

    let output = run_component(COMPONENT, &model(), &json!({"title": "Hi"}).to_string()).unwrap();
    let readme = output.files.iter().find(|f| f.path == "README.md").unwrap();
    assert!(readme.content.starts_with(b"# Hi\n"));
}

#[test]
fn a_generator_error_and_a_broken_component_are_errors() {
    let mut model: serde_json::Value = serde_json::from_str(&model()).unwrap();
    model["root"] = json!(null);
    let error = run_component(COMPONENT, &model.to_string(), "{}").unwrap_err();
    assert!(error.contains("Choose a system"), "{error}");
    let error = run_component(b"\0asm\x01\0\0\0", &model.to_string(), "{}").unwrap_err();
    assert!(!error.is_empty());
}

#[test]
fn writing_keeps_once_files_and_refuses_paths_outside() {
    let dir = std::env::temp_dir().join(format!("architecttree-gen-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let output = run_component(COMPONENT, &model(), "{}").unwrap();
    let written = write_into(&output, &dir).unwrap();
    assert_eq!(written.len(), 2);
    std::fs::write(dir.join("docs/drone-system-notes.md"), "mine").unwrap();
    std::fs::write(dir.join("README.md"), "old").unwrap();
    let written = write_into(&output, &dir).unwrap();
    assert_eq!(written, ["README.md"]);
    assert_eq!(
        std::fs::read_to_string(dir.join("docs/drone-system-notes.md")).unwrap(),
        "mine"
    );
    assert!(
        std::fs::read_to_string(dir.join("README.md"))
            .unwrap()
            .starts_with("# DroneSystem")
    );

    // .architecttree/ is where the zip's record goes, as on the server.
    for bad in [
        "../x.txt",
        "/etc/x",
        "a/../../x",
        "",
        "a\\b",
        ".architecttree/generated.json",
    ] {
        let mut output = output.clone();
        output.files[0].path = bad.to_string();
        let error = write_into(&output, &dir).unwrap_err();
        assert!(error.contains("path"), "{bad}: {error}");
    }
    std::fs::remove_dir_all(&dir).unwrap();
}
