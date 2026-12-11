//! Parameters of ROS 2 nodes, through the services every node serves
//! (`<node>/get_parameters`, `<node>/set_parameters`, of
//! `rcl_interfaces`): plain JSON values to and from `ParameterValue`.

use std::collections::BTreeMap;

use serde_json::{Value as Json, json};

use crate::backend::LinkError;
use crate::protocol::ErrorCode;

/// The type of the get service.
pub const GET_TYPE: &str = "rcl_interfaces/srv/GetParameters";
/// The type of the set service.
pub const SET_TYPE: &str = "rcl_interfaces/srv/SetParameters";

/// The request that reads `names`.
pub fn get_request(names: &[String]) -> Json {
    json!({ "names": names })
}

fn bad(what: impl Into<String>) -> LinkError {
    LinkError::new(ErrorCode::Backend, what)
}

/// The value of a `rcl_interfaces/msg/ParameterValue`.
fn plain(v: &Json) -> Json {
    let field = match v["type"].as_u64().unwrap_or(0) {
        1 => "bool_value",
        2 => "integer_value",
        3 => "double_value",
        4 => "string_value",
        5 => "byte_array_value",
        6 => "bool_array_value",
        7 => "integer_array_value",
        8 => "double_array_value",
        9 => "string_array_value",
        _ => return Json::Null,
    };
    v.get(field).cloned().unwrap_or(Json::Null)
}

/// The values of `names` in a response to [`get_request`] (null for one
/// not set).
pub fn get_response(
    names: &[String],
    response: &Json,
) -> Result<BTreeMap<String, Json>, LinkError> {
    let values = response["values"]
        .as_array()
        .ok_or_else(|| bad("a GetParameters response without values"))?;
    if values.len() != names.len() {
        return Err(bad(format!(
            "{} values for {} names",
            values.len(),
            names.len()
        )));
    }
    Ok(names
        .iter()
        .cloned()
        .zip(values.iter().map(plain))
        .collect())
}

/// A `rcl_interfaces/msg/ParameterValue` of a plain value.
fn parameter_value(name: &str, v: &Json) -> Result<Json, LinkError> {
    let refuse = || {
        LinkError::new(
            ErrorCode::BadRequest,
            format!("{name}: a parameter is a bool, a number, a string or an array of one of them"),
        )
    };
    let all = |items: &[Json], f: fn(&Json) -> bool| !items.is_empty() && items.iter().all(f);
    Ok(match v {
        Json::Bool(b) => json!({"type": 1, "bool_value": b}),
        Json::Number(n) if n.is_i64() => json!({"type": 2, "integer_value": n}),
        Json::Number(n) => json!({"type": 3, "double_value": n.as_f64()}),
        Json::String(s) => json!({"type": 4, "string_value": s}),
        Json::Array(items) if all(items, Json::is_boolean) => {
            json!({"type": 6, "bool_array_value": items})
        }
        Json::Array(items) if all(items, Json::is_i64) => {
            json!({"type": 7, "integer_array_value": items})
        }
        Json::Array(items) if all(items, Json::is_number) => {
            let f: Vec<f64> = items.iter().filter_map(Json::as_f64).collect();
            json!({"type": 8, "double_array_value": f})
        }
        Json::Array(items) if all(items, Json::is_string) => {
            json!({"type": 9, "string_array_value": items})
        }
        _ => return Err(refuse()),
    })
}

/// The request that sets `values`.
pub fn set_request(values: &BTreeMap<String, Json>) -> Result<Json, LinkError> {
    let parameters = values
        .iter()
        .map(|(name, v)| Ok(json!({"name": name, "value": parameter_value(name, v)?})))
        .collect::<Result<Vec<_>, LinkError>>()?;
    Ok(json!({ "parameters": parameters }))
}

/// By name, null when set, else the reason, from a response to
/// [`set_request`] for `names` (in that order).
pub fn set_response(
    names: &[String],
    response: &Json,
) -> Result<BTreeMap<String, Option<String>>, LinkError> {
    let results = response["results"]
        .as_array()
        .ok_or_else(|| bad("a SetParameters response without results"))?;
    if results.len() != names.len() {
        return Err(bad(format!(
            "{} results for {} names",
            results.len(),
            names.len()
        )));
    }
    Ok(names
        .iter()
        .cloned()
        .zip(results.iter().map(|r| {
            if r["successful"].as_bool() == Some(true) {
                None
            } else {
                Some(r["reason"].as_str().unwrap_or("refused").to_string())
            }
        }))
        .collect())
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn reads_parameters() {
        let names = vec!["rate".to_string(), "frame".to_string(), "gone".to_string()];
        assert_eq!(
            get_request(&names),
            json!({"names": ["rate", "frame", "gone"]})
        );
        let response = json!({"values": [
            {"type": 3, "double_value": 5.0, "integer_value": 0, "string_value": ""},
            {"type": 4, "string_value": "map"},
            {"type": 0}
        ]});
        let values = get_response(&names, &response).unwrap();
        assert_eq!(values["rate"], json!(5.0));
        assert_eq!(values["frame"], json!("map"));
        assert_eq!(values["gone"], Json::Null);
    }

    #[test]
    fn sets_parameters_of_each_type() {
        let mut values = BTreeMap::new();
        values.insert("on".to_string(), json!(true));
        values.insert("n".to_string(), json!(3));
        values.insert("rate".to_string(), json!(5.5));
        values.insert("frame".to_string(), json!("map"));
        values.insert("ids".to_string(), json!([1, 2]));
        values.insert("gains".to_string(), json!([0.5, 1]));
        values.insert("names".to_string(), json!(["a"]));
        values.insert("flags".to_string(), json!([true]));
        let request = set_request(&values).unwrap();
        let p: BTreeMap<String, Json> = request["parameters"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| (p["name"].as_str().unwrap().to_string(), p["value"].clone()))
            .collect();
        assert_eq!(p["on"], json!({"type": 1, "bool_value": true}));
        assert_eq!(p["n"], json!({"type": 2, "integer_value": 3}));
        assert_eq!(p["rate"], json!({"type": 3, "double_value": 5.5}));
        assert_eq!(p["frame"], json!({"type": 4, "string_value": "map"}));
        assert_eq!(p["flags"], json!({"type": 6, "bool_array_value": [true]}));
        assert_eq!(p["ids"], json!({"type": 7, "integer_array_value": [1, 2]}));
        assert_eq!(
            p["gains"],
            json!({"type": 8, "double_array_value": [0.5, 1.0]})
        );
        assert_eq!(p["names"], json!({"type": 9, "string_array_value": ["a"]}));

        let mut bad = BTreeMap::new();
        bad.insert("x".to_string(), json!({"a": 1}));
        assert!(set_request(&bad).is_err());
    }

    #[test]
    fn reads_set_results() {
        let names = vec!["a".to_string(), "b".to_string()];
        let response = json!({"results": [
            {"successful": true, "reason": ""},
            {"successful": false, "reason": "read only"}
        ]});
        let r = set_response(&names, &response).unwrap();
        assert_eq!(r["a"], None);
        assert_eq!(r["b"], Some("read only".to_string()));
    }
}
