//! ROS 2 messages as JSON: a struct is an object, an array or a sequence
//! an array, an integer beyond what JSON numbers hold exactly (2^53) a
//! string, and a float that is not finite `"NaN"`, `"Infinity"` or
//! `"-Infinity"`.

use rustorb_dds_ros2::library::{BaseType, FieldType};
use rustorb_dds_ros2::msg::{ArraySpec, Primitive};
use rustorb_dds_ros2::{MessageType, Value};
use serde_json::{Map, Value as Json};

use crate::backend::LinkError;
use crate::protocol::ErrorCode;

/// The largest integer a JSON number (a double) holds exactly.
pub const MAX_SAFE_INTEGER: u64 = (1 << 53) - 1;

/// `value` as JSON.
pub fn to_json(value: &Value) -> Json {
    match value {
        Value::Bool(b) => Json::Bool(*b),
        Value::Int(i) if i.unsigned_abs() <= MAX_SAFE_INTEGER => Json::from(*i),
        Value::Int(i) => Json::String(i.to_string()),
        Value::UInt(u) if *u <= MAX_SAFE_INTEGER => Json::from(*u),
        Value::UInt(u) => Json::String(u.to_string()),
        Value::Float(f) if f.is_nan() => Json::String("NaN".into()),
        Value::Float(f) if f.is_infinite() => {
            Json::String(if *f > 0.0 { "Infinity" } else { "-Infinity" }.into())
        }
        Value::Float(f) => Json::from(*f),
        Value::String(s) => Json::String(s.clone()),
        Value::Bytes(b) => Json::Array(b.iter().map(|b| Json::from(*b)).collect()),
        Value::List(l) => Json::Array(l.iter().map(to_json).collect()),
        Value::Struct(fields) => Json::Object(
            fields
                .iter()
                .map(|(n, v)| (n.clone(), to_json(v)))
                .collect::<Map<String, Json>>(),
        ),
    }
}

/// The message of type `ty` that `json` gives: fields left out take their
/// defaults; integers may be strings.
pub fn from_json(json: &Json, ty: &MessageType) -> Result<Value, LinkError> {
    message(json, ty, "")
}

fn bad(path: &str, what: impl std::fmt::Display) -> LinkError {
    LinkError::new(
        ErrorCode::BadRequest,
        format!("{}: {what}", if path.is_empty() { "." } else { path }),
    )
}

fn message(json: &Json, ty: &MessageType, path: &str) -> Result<Value, LinkError> {
    let Json::Object(object) = json else {
        return Err(bad(path, format!("an object for {}", ty.name())));
    };
    let mut fields = Vec::new();
    for (name, v) in object {
        let place = if path.is_empty() {
            name.clone()
        } else {
            format!("{path}.{name}")
        };
        let Some(field) = ty.fields().iter().find(|f| &f.name == name) else {
            return Err(bad(&place, format!("{} has no such field", ty.name())));
        };
        if v.is_null() {
            continue;
        }
        fields.push((name.clone(), field_value(v, &field.ty, &place)?));
    }
    Ok(Value::Struct(fields))
}

fn field_value(json: &Json, ty: &FieldType, path: &str) -> Result<Value, LinkError> {
    if ty.array == ArraySpec::None {
        return element(json, &ty.base, path);
    }
    let Json::Array(items) = json else {
        return Err(bad(path, "an array"));
    };
    items
        .iter()
        .enumerate()
        .map(|(i, v)| element(v, &ty.base, &format!("{path}[{i}]")))
        .collect::<Result<Vec<_>, _>>()
        .map(Value::List)
}

fn element(json: &Json, ty: &BaseType, path: &str) -> Result<Value, LinkError> {
    match ty {
        BaseType::Message(m) => message(json, m, path),
        BaseType::String { .. } => match json {
            Json::String(s) => Ok(Value::String(s.clone())),
            _ => Err(bad(path, "a string")),
        },
        BaseType::Primitive(Primitive::Bool) => match json {
            Json::Bool(b) => Ok(Value::Bool(*b)),
            _ => Err(bad(path, "true or false")),
        },
        BaseType::Primitive(p @ (Primitive::Float32 | Primitive::Float64)) => {
            let f = match json {
                Json::Number(n) => n.as_f64(),
                Json::String(s) => match s.as_str() {
                    "NaN" => Some(f64::NAN),
                    "Infinity" => Some(f64::INFINITY),
                    "-Infinity" => Some(f64::NEG_INFINITY),
                    s => s.parse().ok(),
                },
                _ => None,
            };
            f.map(Value::Float)
                .ok_or_else(|| bad(path, format!("a number for a {}", p.name())))
        }
        BaseType::Primitive(p) => {
            let i: Option<i128> = match json {
                Json::Number(n) => n
                    .as_i64()
                    .map(i128::from)
                    .or_else(|| n.as_u64().map(i128::from)),
                Json::String(s) => s.parse().ok(),
                _ => None,
            };
            let i = i.ok_or_else(|| bad(path, format!("an integer for a {}", p.name())))?;
            let (lo, hi) = p.integer_range().unwrap_or((i128::MIN, i128::MAX));
            if i < lo || i > hi {
                return Err(bad(
                    path,
                    format!("{i} is out of the range of a {}", p.name()),
                ));
            }
            Ok(if i <= i64::MAX as i128 {
                Value::Int(i as i64)
            } else {
                Value::UInt(i as u64)
            })
        }
    }
}

/// About how many bytes `value` has on the wire.
pub fn size_of(value: &Value) -> usize {
    match value {
        Value::Bool(_) => 1,
        Value::Int(_) | Value::UInt(_) | Value::Float(_) => 8,
        Value::String(s) => 4 + s.len(),
        Value::Bytes(b) => 4 + b.len(),
        Value::List(l) => 4 + l.iter().map(size_of).sum::<usize>(),
        Value::Struct(fields) => fields.iter().map(|(_, v)| size_of(v)).sum(),
    }
}

#[cfg(test)]
mod tests {
    use rustorb_dds_ros2::TypeLibrary;
    use serde_json::json;

    use super::*;

    fn types() -> TypeLibrary {
        let mut t = TypeLibrary::new();
        t.add_text(
            "geometry_msgs/msg/Vector3",
            "float64 x\nfloat64 y\nfloat64 z\n",
        )
        .unwrap();
        t.add_text(
            "test_msgs/msg/All",
            "bool flag\nint64 big\nuint8 small\nfloat32 ratio 0.5\nstring name\n\
             geometry_msgs/Vector3 v\nuint8[] data\nint32[3] triple\nfloat64[] samples\n",
        )
        .unwrap();
        t
    }

    #[test]
    fn values_become_json() {
        let v = Value::Struct(vec![
            ("flag".into(), Value::Bool(true)),
            ("big".into(), Value::Int(1 << 60)),
            ("neg".into(), Value::Int(-3)),
            ("huge".into(), Value::UInt(u64::MAX)),
            ("f".into(), Value::Float(1.5)),
            ("nan".into(), Value::Float(f64::NAN)),
            ("inf".into(), Value::Float(f64::NEG_INFINITY)),
            ("s".into(), Value::String("hi".into())),
            ("b".into(), Value::Bytes(vec![1, 2])),
            ("l".into(), Value::List(vec![Value::Int(1)])),
        ]);
        assert_eq!(
            to_json(&v),
            json!({"flag": true, "big": "1152921504606846976", "neg": -3,
                   "huge": "18446744073709551615", "f": 1.5, "nan": "NaN",
                   "inf": "-Infinity", "s": "hi", "b": [1, 2], "l": [1]})
        );
    }

    #[test]
    fn json_becomes_a_message_of_its_type() {
        let ty = types().message("test_msgs/msg/All").unwrap();
        let v = from_json(
            &json!({"flag": true, "big": "1152921504606846976", "small": 7, "ratio": 2,
                    "name": "a", "v": {"x": 1.0}, "data": [1, 2], "triple": [1, 2, 3],
                    "samples": ["NaN", 1]}),
            &ty,
        )
        .unwrap();
        // The message is checked by its type: it converts to DynamicData.
        ty.to_data(&v).unwrap();
        assert_eq!(v.get("big"), Some(&Value::Int(1 << 60)));
        assert_eq!(v.get("ratio"), Some(&Value::Float(2.0)));
        let Some(Value::List(samples)) = v.get("samples") else {
            panic!("{v:?}")
        };
        assert!(matches!(samples[0], Value::Float(f) if f.is_nan()));
        // Left out: the default.
        assert_eq!(v.get("v").and_then(|v| v.get("y")), None);
    }

    #[test]
    fn wrong_json_is_refused_with_its_place() {
        let ty = types().message("test_msgs/msg/All").unwrap();
        for (bad, place) in [
            (json!({"nope": 1}), "nope"),
            (json!({"flag": 1}), "flag"),
            (json!({"small": 300}), "small"),
            (json!({"v": {"x": "a"}}), "v.x"),
            (json!({"data": 3}), "data"),
            (json!([1]), "."),
        ] {
            let e = from_json(&bad, &ty).unwrap_err();
            assert_eq!(e.code, crate::protocol::ErrorCode::BadRequest);
            assert!(e.message.contains(place), "{bad}: {}", e.message);
        }
    }

    #[test]
    fn sizes_are_about_the_wire_size() {
        let v = Value::Struct(vec![
            ("data".into(), Value::Bytes(vec![0; 1000])),
            ("x".into(), Value::Float(1.0)),
        ]);
        let n = size_of(&v);
        assert!((1000..1100).contains(&n), "{n}");
    }
}
