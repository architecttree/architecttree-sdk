//! Trying a behavior with wasmtime (docs/design/live-simulation.md 20i):
//! the example sdk/rust/examples/gain, as built into tests/fixtures/ (the
//! server's tests and the browser's use the same file).

use architecttree_gen::{BehaviorRun, STEP_TIMEOUT};

const COMPONENT: &[u8] = include_bytes!("fixtures/gain.wasm");

#[test]
fn a_behavior_starts_and_steps() {
    let mut run = BehaviorRun::start(COMPONENT, r#"{"gain": "3", "output": "cmd"}"#).unwrap();
    let sent = run
        .step(
            0.5,
            r#"{"received": [{"port": "in", "signal": "Speed", "value": {"v": 2}}]}"#,
        )
        .unwrap();
    let sent: serde_json::Value = serde_json::from_str(&sent).unwrap();
    assert_eq!(
        sent,
        serde_json::json!({"send": [{"port": "cmd", "signal": "Speed", "value": {"v": 6.0}}]})
    );
    // A periodic step with nothing received sends nothing.
    assert_eq!(run.step(1.0, "{}").unwrap(), r#"{"send":[]}"#);
    assert_eq!(STEP_TIMEOUT.as_millis(), 100);
}

#[test]
fn bad_params_and_components_are_errors() {
    let error = BehaviorRun::start(COMPONENT, r#"{"gain": "lots"}"#)
        .err()
        .unwrap();
    assert!(error.contains("gain must be a number"), "{error}");
    let generator = include_bytes!("fixtures/parts-readme.wasm");
    assert!(BehaviorRun::start(generator, "{}").is_err());
}
