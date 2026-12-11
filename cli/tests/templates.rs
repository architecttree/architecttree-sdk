//! Template generators on the command line (docs/design/code-generators.md
//! 「SDK」, #413): rendered with the server's own code
//! (backend/generator-core), tested against snapshots in the pack's tests/,
//! and published from CI.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};

use architecttree_gen::packs::{self, Local};
use architecttree_gen::remote::Server;
use architecttree_gen::{Mode, check_describe, run_template, testing};
use serde_json::json;

fn fixture() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/parts-list")
}

fn model() -> String {
    std::fs::read_to_string(fixture().join("tests/basic/model.json")).unwrap()
}

/// A copy of the fixture to change.
fn copy(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("architecttree-gen-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    copy_dir(&fixture(), &dir);
    dir
}

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_dir(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), target).unwrap();
        }
    }
}

#[test]
fn a_template_pack_runs_here_as_on_the_server() {
    let Local::Template { zip, options } = packs::load_local(&fixture()).unwrap() else {
        panic!("not a template pack");
    };
    assert_eq!(options[0]["name"], "comment");
    let output = run_template(
        &zip,
        &model(),
        &json!({"comment": "//"}),
        "alice/parts-list",
        "0.1.0",
    )
    .unwrap();
    let list = output
        .files
        .iter()
        .find(|f| f.path == "drone_system/parts.txt")
        .unwrap();
    assert_eq!(list.content, b"// Drone::DroneSystem\nmotor : Motor\n");
    assert_eq!(list.mode, Mode::Always);
    let part = output.files.iter().find(|f| f.path == "motor.txt").unwrap();
    assert_eq!(part.content, b"MotorBase\n");
    assert_eq!(part.mode, Mode::Once);

    // Options are checked as on the server.
    let error = run_template(&zip, &model(), &json!({"comment": ";"}), "g", "1").unwrap_err();
    assert!(error.contains("comment"), "{error}");
}

#[test]
fn a_pack_is_zipped_without_its_tests() {
    let zip = packs::zip_dir(&fixture()).unwrap();
    let entries = architecttree_generator_core::pack::unzip(&zip, 1 << 20).unwrap();
    assert!(entries.contains_key("architecttree-generator.toml"));
    assert!(entries.contains_key("templates/list.tera"));
    assert!(
        entries.keys().all(|k| !k.starts_with("tests/")),
        "{:?}",
        entries.keys()
    );
    architecttree_generator_core::pack::read(&zip).unwrap();
}

#[test]
fn the_pack_tests_compare_with_the_snapshots() {
    let results = testing::test_pack(&fixture(), false).unwrap();
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].name, "basic");
    assert!(results[0].problems.is_empty(), "{:?}", results[0].problems);

    let dir = copy("snapshots");
    std::fs::write(dir.join("tests/basic/expected/motor.txt"), "Old\n").unwrap();
    std::fs::remove_file(dir.join("tests/basic/expected/drone_system/parts.txt")).unwrap();
    std::fs::write(dir.join("tests/basic/expected/stale.txt"), "x").unwrap();
    let results = testing::test_pack(&dir, false).unwrap();
    let problems = results[0].problems.join("\n");
    assert!(problems.contains("motor.txt"), "{problems}");
    assert!(problems.contains("drone_system/parts.txt"), "{problems}");
    assert!(problems.contains("stale.txt"), "{problems}");

    // --update writes what the generator makes now.
    testing::test_pack(&dir, true).unwrap();
    assert_eq!(
        std::fs::read_to_string(dir.join("tests/basic/expected/motor.txt")).unwrap(),
        "MotorBase\n"
    );
    assert!(!dir.join("tests/basic/expected/stale.txt").exists());
    let results = testing::test_pack(&dir, false).unwrap();
    assert!(results[0].problems.is_empty(), "{:?}", results[0].problems);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_wasm_component_must_describe_itself_as_its_manifest_does() {
    let fixtures =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
    let component = std::fs::read(fixtures.join("parts-readme.wasm")).unwrap();
    let manifest = std::fs::read_to_string(fixtures.join("parts-readme.toml")).unwrap();
    check_describe(&component, &manifest).unwrap();
    let error = check_describe(
        &component,
        &manifest.replace("version = \"0.1.0\"", "version = \"0.2.0\""),
    )
    .unwrap_err();
    assert!(error.contains("version"), "{error}");
}

#[test]
fn publishing_posts_the_zipped_pack_with_the_token() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let server = std::thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        let mut head = Vec::new();
        let mut length = 0;
        loop {
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            if line == "\r\n" {
                break;
            }
            if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                length = v.trim().parse().unwrap();
            }
            head.push(line);
        }
        let mut body = vec![0; length];
        reader.read_exact(&mut body).unwrap();
        let answer = r#"{"full_name":"acme/parts-list","latest":"0.1.0"}"#;
        write!(
            &stream,
            "HTTP/1.1 201 Created\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{answer}",
            answer.len()
        )
        .unwrap();
        (head, body)
    });
    let remote = Server::new(&format!("http://{address}"), Some("atp_secret".to_string()));
    let zip = packs::zip_dir(&fixture()).unwrap();
    let answer = remote.publish("acme", &zip, "private").unwrap();
    assert_eq!(answer["full_name"], "acme/parts-list");
    let (head, body) = server.join().unwrap();
    assert!(
        head[0].starts_with("POST /api/v1/generators/acme/?visibility=private "),
        "{}",
        head[0]
    );
    assert!(
        head.iter()
            .any(|h| h.eq_ignore_ascii_case("authorization: Bearer atp_secret\r\n"))
    );
    assert!(head.iter().any(|h| {
        h.to_ascii_lowercase()
            .starts_with("content-type: application/zip")
    }));
    assert_eq!(body, zip);
}
