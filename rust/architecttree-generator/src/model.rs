//! The generation model (sdk/generation-model.schema.json, schemaVersion 1)
//! as Rust types. Fields the schema allows to be null are `Option`.

use serde::Deserialize;
use serde_json::{Map, Value};

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Model {
    pub schema_version: i64,
    pub project: Project,
    pub root: Option<String>,
    pub elements: Vec<Element>,
    #[serde(default)]
    pub connections: Vec<Connection>,
    #[serde(default)]
    pub relationships: Vec<Relationship>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Project {
    pub owner: String,
    pub slug: String,
    pub version: i64,
    pub branch: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Element {
    pub id: String,
    /// A SysML v2 metaclass name: PartDefinition, PartUsage, ...
    #[serde(rename = "type")]
    pub kind: String,
    pub name: String,
    pub qualified_name: String,
    pub owner: Option<String>,
    pub doc: Option<String>,
    pub type_id: Option<String>,
    pub type_name: Option<String>,
    #[serde(default)]
    pub specializes: Vec<String>,
    #[serde(default)]
    pub properties: Map<String, Value>,
    #[serde(default)]
    pub attributes: Vec<Attribute>,
    #[serde(default)]
    pub ports: Vec<Port>,
    #[serde(default)]
    pub parts: Vec<Part>,
    /// A port def's service operations; empty for other elements.
    #[serde(default)]
    pub operations: Vec<Operation>,
    #[serde(default)]
    pub metadata: Map<String, Value>,
    pub resolved_source: Option<Value>,
    pub library: Option<Value>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Attribute {
    pub id: String,
    pub name: String,
    #[serde(rename = "type")]
    pub type_name: Option<String>,
    pub type_id: Option<String>,
    pub multiplicity: String,
    pub inherited: bool,
    /// A literal as JSON (number, boolean, string), else the expression's text.
    pub value: Option<Value>,
    pub value_text: Option<String>,
    pub direction: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Port {
    pub id: String,
    pub name: String,
    #[serde(rename = "type")]
    pub type_name: Option<String>,
    pub type_id: Option<String>,
    pub multiplicity: String,
    pub inherited: bool,
    pub conjugated: bool,
    pub direction: Option<String>,
    pub side: String,
    #[serde(default)]
    pub features: Vec<PortFeature>,
    /// Its definition's service operations.
    #[serde(default)]
    pub operations: Vec<Operation>,
}

/// A service operation: an action a port def owns.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Operation {
    pub id: String,
    pub name: String,
    pub doc: Option<String>,
    /// The directed attributes and items but `out result`, by name.
    #[serde(default)]
    pub params: Vec<Param>,
    /// What it returns (its `out result`), if anything.
    pub result: Option<OperationResult>,
    /// Its undirected attributes (`httpMethod`, ...).
    #[serde(default)]
    pub attributes: Vec<Attribute>,
}

/// An operation's parameter.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Param {
    pub id: String,
    pub name: String,
    /// `in`, `out` or `inout`.
    pub direction: String,
    /// `attribute` or `item`.
    pub kind: String,
    #[serde(rename = "type")]
    pub type_name: Option<String>,
    pub type_id: Option<String>,
    pub multiplicity: String,
}

/// What an operation returns.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OperationResult {
    pub id: String,
    pub kind: String,
    #[serde(rename = "type")]
    pub type_name: Option<String>,
    pub type_id: Option<String>,
    pub multiplicity: String,
}

/// A directed attribute or item of a port's definition, as seen from the
/// port (turned around when it is conjugated).
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PortFeature {
    pub direction: Option<String>,
    /// `attribute` or `item`.
    pub kind: String,
    pub name: String,
    #[serde(rename = "type")]
    pub type_name: Option<String>,
    #[serde(default)]
    pub type_id: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Part {
    pub id: String,
    pub name: String,
    #[serde(rename = "type")]
    pub type_name: Option<String>,
    pub type_id: Option<String>,
    pub multiplicity: String,
    pub inherited: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Connection {
    pub id: String,
    pub owner: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub definition: Option<String>,
    pub from: End,
    pub to: End,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct End {
    pub part: Option<String>,
    pub part_id: Option<String>,
    pub port: Option<String>,
    pub port_id: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Relationship {
    pub id: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub source: String,
    pub target: String,
    #[serde(default)]
    pub properties: Map<String, Value>,
}

impl Model {
    /// Reads the JSON a generator's `generate` receives.
    pub fn parse(json: &str) -> Result<Model, String> {
        serde_json::from_str(json).map_err(|e| format!("The generation model does not read: {e}"))
    }

    pub fn element(&self, id: &str) -> Option<&Element> {
        self.elements.iter().find(|e| e.id == id)
    }

    /// The element generation starts from, if one was chosen.
    pub fn root_element(&self) -> Option<&Element> {
        self.root.as_deref().and_then(|id| self.element(id))
    }

    /// The elements of a metaclass, in the model's order.
    pub fn of_type<'a>(&'a self, kind: &'a str) -> impl Iterator<Item = &'a Element> + 'a {
        self.elements.iter().filter(move |e| e.kind == kind)
    }

    /// The elements an element owns.
    pub fn owned<'a>(&'a self, owner: &'a str) -> impl Iterator<Item = &'a Element> + 'a {
        self.elements
            .iter()
            .filter(move |e| e.owner.as_deref() == Some(owner))
    }

    /// Whether `id` is, or (directly or not) specializes, an element named
    /// or qualified-named `name`; for a usage, its definition.
    pub fn specializes(&self, id: &str, name: &str) -> bool {
        let mut seen = Vec::new();
        let mut queue = vec![id.to_string()];
        while let Some(current) = queue.pop() {
            if seen.contains(&current) {
                continue;
            }
            let Some(element) = self.element(&current) else {
                continue;
            };
            if element.name == name || element.qualified_name == name {
                return true;
            }
            queue.extend(element.specializes.iter().cloned());
            queue.extend(element.type_id.iter().cloned());
            seen.push(current);
        }
        false
    }
}

impl Element {
    /// An attribute's value by name (own or inherited).
    pub fn attribute_value(&self, name: &str) -> Option<&Value> {
        self.attributes
            .iter()
            .find(|a| a.name == name)
            .and_then(|a| a.value.as_ref())
            .filter(|v| !v.is_null())
    }
}
