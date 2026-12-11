//! CORBA values (rustorb) as JSON and back, by their TypeCode: structs
//! are objects by member name, sequences and arrays are arrays, enums
//! are the enumerator's name, `char` and strings are strings.

use rustorb_core::cdr::{ByteOrder, Decoder, Encoder, Encoding};
use rustorb_core::{InStream, OutStream, TCKind, TypeCode, Value};
use serde_json::{Map, Value as Json, json};

use crate::backend::LinkError;
use crate::protocol::ErrorCode;

fn bad(message: impl Into<String>) -> LinkError {
    LinkError::new(ErrorCode::BadRequest, message)
}

/// A value as JSON.
pub fn to_json(tc: &TypeCode, v: &Value) -> Json {
    let tc = tc.unaliased();
    match (tc.kind(), v) {
        (_, Value::Bool(b)) => json!(b),
        (_, Value::Octet(n)) => json!(n),
        (_, Value::Short(n)) => json!(n),
        (_, Value::UShort(n)) => json!(n),
        (_, Value::Long(n)) => json!(n),
        (_, Value::ULong(n)) => json!(n),
        (_, Value::LongLong(n)) => json!(n),
        (_, Value::ULongLong(n)) => json!(n),
        (_, Value::Float(n)) => json!(n),
        (_, Value::Double(n)) => json!(n),
        (_, Value::Char(c)) => json!(c.to_string()),
        (_, Value::WChar(c)) => json!(String::from_utf16_lossy(&[*c])),
        (_, Value::String(s)) | (_, Value::Chars(s)) => json!(s),
        (_, Value::Octets(b)) => json!(b.to_vec()),
        (TCKind::Enum, Value::Enum(i)) => tc
            .member_name(*i)
            .map(|n| json!(n))
            .unwrap_or_else(|_| json!(i)),
        (TCKind::Struct | TCKind::Except, Value::List(members)) => {
            let mut out = Map::new();
            for (i, m) in members.iter().enumerate() {
                let i = i as u32;
                if let (Ok(name), Ok(t)) = (tc.member_name(i), tc.member_type(i)) {
                    out.insert(name.to_string(), to_json(&t, m));
                }
            }
            Json::Object(out)
        }
        (TCKind::Sequence | TCKind::Array, Value::List(items)) => {
            let content = tc.content_type().ok();
            Json::Array(
                items
                    .iter()
                    .map(|v| match &content {
                        Some(c) => to_json(c, v),
                        None => Json::Null,
                    })
                    .collect(),
            )
        }
        (_, Value::Any(a)) => to_json(a.typecode(), a.value()),
        _ => Json::Null,
    }
}

fn number(v: &Json, what: &str) -> Result<f64, LinkError> {
    match v {
        Json::Null => Ok(0.0),
        Json::Bool(b) => Ok(f64::from(u8::from(*b))),
        Json::Number(n) => n
            .as_f64()
            .ok_or_else(|| bad(format!("{what}: not a number"))),
        _ => Err(bad(format!("{what}: not a number"))),
    }
}

/// JSON as a value of `tc`; fields left out are zero.
pub fn from_json(tc: &TypeCode, v: &Json, what: &str) -> Result<Value, LinkError> {
    let t = tc.unaliased();
    let n = || number(v, what);
    Ok(match t.kind() {
        TCKind::Boolean => Value::Bool(match v {
            Json::Bool(b) => *b,
            other => number(other, what)? != 0.0,
        }),
        TCKind::Octet => Value::Octet(n()? as u8),
        TCKind::Short => Value::Short(n()? as i16),
        TCKind::UShort => Value::UShort(n()? as u16),
        TCKind::Long => Value::Long(n()? as i32),
        TCKind::ULong => Value::ULong(n()? as u32),
        TCKind::LongLong => Value::LongLong(n()? as i64),
        TCKind::ULongLong => Value::ULongLong(n()? as u64),
        TCKind::Float => Value::Float(n()? as f32),
        TCKind::Double => Value::Double(n()?),
        TCKind::Char => Value::Char(v.as_str().and_then(|s| s.chars().next()).unwrap_or('\0')),
        TCKind::WChar => Value::WChar(
            v.as_str()
                .and_then(|s| s.encode_utf16().next())
                .unwrap_or(0),
        ),
        TCKind::String | TCKind::WString => Value::String(match v {
            Json::Null => String::new(),
            Json::String(s) => s.clone(),
            other => other.to_string(),
        }),
        TCKind::Enum => match v {
            Json::String(s) => {
                let count = t.member_count().unwrap_or(0);
                let i = (0..count)
                    .find(|i| t.member_name(*i).is_ok_and(|m| m == s))
                    .ok_or_else(|| bad(format!("{what}: no enumerator {s}")))?;
                Value::Enum(i)
            }
            other => Value::Enum(number(other, what)? as u32),
        },
        TCKind::Struct => {
            let count = t.member_count().unwrap_or(0);
            let mut members = Vec::with_capacity(count as usize);
            for i in 0..count {
                let name = t.member_name(i).unwrap_or("");
                let mt = t.member_type(i).map_err(|e| bad(format!("{e:?}")))?;
                let field = v.get(name).unwrap_or(&Json::Null);
                members.push(from_json(&mt, field, &format!("{what}.{name}"))?);
            }
            Value::List(members)
        }
        TCKind::Sequence | TCKind::Array => {
            let content = t.content_type().map_err(|e| bad(format!("{e:?}")))?;
            let mut items: Vec<Json> = match v {
                Json::Null => Vec::new(),
                Json::Array(a) => a.clone(),
                _ => return Err(bad(format!("{what}: not an array"))),
            };
            if t.kind() == TCKind::Array {
                let len = t.length().unwrap_or(0) as usize;
                items.resize(len, Json::Null);
            }
            match content.unaliased().kind() {
                TCKind::Octet => Value::Octets(
                    items
                        .iter()
                        .map(|i| number(i, what).map(|n| n as u8))
                        .collect::<Result<Vec<u8>, _>>()?
                        .into(),
                ),
                TCKind::Char => Value::Chars(
                    items
                        .iter()
                        .map(|i| i.as_str().and_then(|s| s.chars().next()).unwrap_or('\0'))
                        .collect(),
                ),
                _ => Value::List(
                    items
                        .iter()
                        .enumerate()
                        .map(|(i, item)| from_json(&content, item, &format!("{what}[{i}]")))
                        .collect::<Result<_, _>>()?,
                ),
            }
        }
        k => {
            return Err(bad(format!(
                "{what}: values of kind {k:?} are not supported"
            )));
        }
    })
}

/// Reads a data port's data: CDR, little endian unless `big`, from
/// offset 0 (OpenRTM-aist's `CdrData`, no encapsulation).
pub fn decode(tc: &TypeCode, data: &[u8], big: bool) -> Result<Value, LinkError> {
    let order = if big {
        ByteOrder::Big
    } else {
        ByteOrder::Little
    };
    let mut input = InStream::standalone(Decoder::new(data, order, Encoding::Giop1_2), None);
    input
        .read_value(tc)
        .map_err(|e| LinkError::new(ErrorCode::Backend, format!("cannot read the data: {e}")))
}

/// Writes a value as a data port's data (little endian).
pub fn encode(tc: &TypeCode, v: &Value) -> Result<Vec<u8>, LinkError> {
    let mut enc = Encoder::new(ByteOrder::Little, Encoding::Giop1_2);
    {
        let mut out = OutStream::standalone(&mut enc);
        out.write_value(tc, v)
            .map_err(|e| bad(format!("cannot write the data: {e}")))?;
    }
    Ok(enc.into_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rtm::idl::data_type;

    #[test]
    fn round_trips_data_through_cdr_and_json() {
        let tc = data_type("TimedPose2D").unwrap();
        let v = json!({"tm": {"sec": 3, "nsec": 4}, "data": {"position": {"x": 1.5, "y": -2.0}, "heading": 0.25}});
        let value = from_json(&tc, &v, "value").unwrap();
        let bytes = encode(&tc, &value).unwrap();
        // sec, nsec, then the doubles aligned to 8.
        assert_eq!(&bytes[..8], &[3, 0, 0, 0, 4, 0, 0, 0]);
        assert_eq!(bytes.len(), 8 + 24);
        assert_eq!(to_json(&tc, &decode(&tc, &bytes, false).unwrap()), v);

        let tc = data_type("TimedOctetSeq").unwrap();
        let v = json!({"tm": {"sec": 0, "nsec": 0}, "data": [1, 2, 3]});
        let bytes = encode(&tc, &from_json(&tc, &v, "value").unwrap()).unwrap();
        assert_eq!(to_json(&tc, &decode(&tc, &bytes, false).unwrap()), v);

        let tc = data_type("TimedString").unwrap();
        let partial = json!({"data": "hi"});
        let value = from_json(&tc, &partial, "value").unwrap();
        assert_eq!(
            to_json(&tc, &value),
            json!({"tm": {"sec": 0, "nsec": 0}, "data": "hi"})
        );
        let tc = data_type("TimedLong").unwrap();
        assert!(from_json(&tc, &json!({"data": "x"}), "value").is_err());
    }
}
