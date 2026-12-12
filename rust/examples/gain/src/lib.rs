//! An example behavior: every signal the part receives is sent on through
//! the port `output` (default `out`), its numbers times `gain` (default 2).

use architecttree_behavior::{Behavior, Inputs, Outputs};
use serde_json::Value;

pub struct Gain {
    gain: f64,
    output: String,
}

/// A number given as a JSON number or as text.
fn number(value: &Value) -> Option<f64> {
    value
        .as_f64()
        .or_else(|| value.as_str().and_then(|s| s.trim().parse().ok()))
}

/// `value` with every number in it times `gain`.
pub fn scaled(value: &Value, gain: f64) -> Value {
    match value {
        Value::Number(n) => n
            .as_f64()
            .and_then(|n| serde_json::Number::from_f64(n * gain))
            .map_or(Value::Null, Value::Number),
        Value::Array(items) => Value::Array(items.iter().map(|v| scaled(v, gain)).collect()),
        Value::Object(fields) => Value::Object(
            fields
                .iter()
                .map(|(k, v)| (k.clone(), scaled(v, gain)))
                .collect(),
        ),
        other => other.clone(),
    }
}

impl Behavior for Gain {
    fn init(params: Value) -> Result<Self, String> {
        let gain = match params.get("gain") {
            None => 2.0,
            Some(v) => number(v).ok_or("gain must be a number.")?,
        };
        let output = params
            .get("output")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or("out")
            .to_string();
        Ok(Gain { gain, output })
    }

    fn step(&mut self, _t: f64, inputs: &Inputs, out: &mut Outputs) -> Result<(), String> {
        for received in &inputs.received {
            let value = scaled(&received.value, self.gain);
            match &received.signal {
                Some(signal) => out.send_as(&self.output, signal, value),
                None => out.send(&self.output, value),
            }
        }
        Ok(())
    }
}

architecttree_behavior::behavior!(Gain);

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn numbers_are_scaled_and_sent_on() {
        let mut gain = Gain::init(json!({"gain": "3", "output": "cmd"})).unwrap();
        let inputs = Inputs::parse(
            r#"{"received": [{"port": "in", "signal": "S", "value": {"v": 1.5, "n": "x"}}]}"#,
        )
        .unwrap();
        let mut out = Outputs::default();
        gain.step(0.0, &inputs, &mut out).unwrap();
        assert_eq!(out.send.len(), 1);
        assert_eq!(out.send[0].port, "cmd");
        assert_eq!(out.send[0].signal.as_deref(), Some("S"));
        assert_eq!(out.send[0].value, json!({"v": 4.5, "n": "x"}));
        assert!(Gain::init(json!({"gain": "lots"})).is_err());
    }
}
