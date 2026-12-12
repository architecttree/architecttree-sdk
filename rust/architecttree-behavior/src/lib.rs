//! Write ArchitectTree behaviors in Rust, as WebAssembly components
//! (docs/design/live-simulation.md 20i): the code of a part def that the
//! model names with `@Implementation`, run by the browser in a simulation.
//!
//! ```ignore
//! use architecttree_behavior::{Behavior, Inputs, Outputs};
//!
//! struct Echo;
//! impl Behavior for Echo {
//!     fn init(_params: serde_json::Value) -> Result<Self, String> { Ok(Echo) }
//!     fn step(&mut self, _t: f64, inputs: &Inputs, out: &mut Outputs) -> Result<(), String> {
//!         for r in &inputs.received { out.send("out", r.value.clone()); }
//!         Ok(())
//!     }
//! }
//! architecttree_behavior::behavior!(Echo);
//! ```
//!
//! Build with `cargo build --release --target wasm32-wasip2`: the `.wasm`
//! is a component exporting the world `architecttree:behavior/behavior`
//! (sdk/wit/behavior.wit). One instance runs one part: keep its state in
//! your type.

use serde::{Deserialize, Serialize};
use serde_json::Value;

#[doc(hidden)]
pub mod bindings {
    wit_bindgen::generate!({
        path: "../../wit/behavior.wit",
        world: "behavior",
        pub_export_macro: true,
        export_macro_name: "export",
        default_bindings_module: "architecttree_behavior::bindings",
    });
}

/// A signal the part received through one of its ports.
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct Received {
    pub port: String,
    /// The item def's name, if the signal has one.
    #[serde(default)]
    pub signal: Option<String>,
    #[serde(default)]
    pub value: Value,
}

/// What a step is given.
#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub struct Inputs {
    /// The signals since the last step; empty on a periodic step.
    #[serde(default)]
    pub received: Vec<Received>,
}

impl Inputs {
    pub fn parse(text: &str) -> Result<Self, String> {
        serde_json::from_str(text).map_err(|e| format!("inputs: {e}"))
    }

    /// The last signal received through `port`, if any.
    pub fn last(&self, port: &str) -> Option<&Received> {
        self.received.iter().rev().find(|r| r.port == port)
    }
}

/// A signal to send through one of the part's ports.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Send {
    pub port: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub signal: Option<String>,
    pub value: Value,
}

/// What a step sends.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Outputs {
    pub send: Vec<Send>,
}

impl Outputs {
    /// Sends `value` through `port` (the port's item def is the signal).
    pub fn send(&mut self, port: impl Into<String>, value: Value) {
        self.send.push(Send {
            port: port.into(),
            signal: None,
            value,
        });
    }

    /// Sends `value` as the item def `signal` through `port`.
    pub fn send_as(&mut self, port: impl Into<String>, signal: impl Into<String>, value: Value) {
        self.send.push(Send {
            port: port.into(),
            signal: Some(signal.into()),
            value,
        });
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string(self).unwrap_or_else(|_| "{\"send\":[]}".to_string())
    }
}

/// The parameters given to `init`: the option values as a JSON object.
pub fn parse_params(text: &str) -> Result<Value, String> {
    let value: Value = serde_json::from_str(text).map_err(|e| format!("params: {e}"))?;
    if value.is_object() {
        Ok(value)
    } else {
        Err("params must be a JSON object.".to_string())
    }
}

/// What a behavior implements.
pub trait Behavior: Sized {
    /// Makes the part's state from its parameters.
    fn init(params: Value) -> Result<Self, String>;
    /// One step at simulation time `t` (seconds).
    fn step(&mut self, t: f64, inputs: &Inputs, out: &mut Outputs) -> Result<(), String>;
}

/// Exports a type implementing [`Behavior`] as the component's world.
#[macro_export]
macro_rules! behavior {
    ($ty:ty) => {
        struct __ArchitectTreeBehavior;
        ::std::thread_local! {
            static __STATE: ::core::cell::RefCell<::core::option::Option<$ty>> =
                const { ::core::cell::RefCell::new(::core::option::Option::None) };
        }
        impl $crate::bindings::Guest for __ArchitectTreeBehavior {
            fn init(
                params: ::std::string::String,
            ) -> ::core::result::Result<(), ::std::string::String> {
                let params = $crate::parse_params(&params)?;
                let state = <$ty as $crate::Behavior>::init(params)?;
                __STATE.with(|s| *s.borrow_mut() = ::core::option::Option::Some(state));
                ::core::result::Result::Ok(())
            }
            fn step(
                t: f64,
                inputs: ::std::string::String,
            ) -> ::core::result::Result<::std::string::String, ::std::string::String> {
                let inputs = $crate::Inputs::parse(&inputs)?;
                __STATE.with(|s| {
                    let mut s = s.borrow_mut();
                    let state = s.as_mut().ok_or("step was called before init.")?;
                    let mut out = $crate::Outputs::default();
                    <$ty as $crate::Behavior>::step(state, t, &inputs, &mut out)?;
                    ::core::result::Result::Ok(out.to_json())
                })
            }
        }
        $crate::bindings::export!(__ArchitectTreeBehavior);
    };
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn inputs_and_outputs_are_json() {
        let inputs = Inputs::parse(
            r#"{"received": [{"port": "in", "signal": "Speed", "value": {"v": 1.5}},
                             {"port": "in", "value": 2}]}"#,
        )
        .unwrap();
        assert_eq!(inputs.received.len(), 2);
        assert_eq!(inputs.received[0].signal.as_deref(), Some("Speed"));
        assert_eq!(inputs.last("in").unwrap().value, json!(2));
        assert!(inputs.last("out").is_none());
        assert_eq!(Inputs::parse("{}").unwrap(), Inputs::default());

        let mut out = Outputs::default();
        out.send("out", json!(3));
        out.send_as("cmd", "Command", json!({"x": 1}));
        let sent: Value = serde_json::from_str(&out.to_json()).unwrap();
        assert_eq!(
            sent,
            json!({"send": [
                {"port": "out", "value": 3},
                {"port": "cmd", "signal": "Command", "value": {"x": 1}}
            ]})
        );
    }

    #[test]
    fn params_are_an_object() {
        assert_eq!(parse_params(r#"{"gain": 2}"#).unwrap(), json!({"gain": 2}));
        assert!(parse_params("[1]").is_err());
        assert!(parse_params("nope").is_err());
    }
}
