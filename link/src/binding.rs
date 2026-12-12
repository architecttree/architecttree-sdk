//! Which running ROS 2 nodes and OpenRTM-aist components a system of an
//! ArchitectTree model stands for, and how the running system differs:
//! the rules of the editor's `frontend/src/link/binding.ts` (and of the
//! official generators), over the generation model
//! (`sdk/generation-model.schema.json`) that the server gives.
//!
//! - each part of the system is a node, named by its `nodeName` attribute
//!   or else the part's name, in the namespace `rosNamespace` (else `/`);
//! - a port with one directed feature is the topic of the port's name,
//!   with more features `port_feature`, under the node's namespace; an
//!   `in` end of a connection takes the topic of the `out` end;
//! - the message type is the `interfaceName` of the feature's type, else
//!   `<system>_interfaces/msg/<Name>` for a type specializing
//!   `ROS2Message`, else `<package>/msg/<Name>` for a type in a package
//!   named like a ROS package;
//! - the same part may be an RT component instead: the instance
//!   `instanceName`, else `<definition name>0`, with the data ports
//!   `<instance>.<port>`.

use std::collections::{HashMap, HashSet, VecDeque};

use serde::Serialize;
use serde_json::Value as Json;

use crate::backend::LinkError;
use crate::protocol::{ErrorCode, Ros2Graph, RtmGraph};

/// A topic a node should publish or subscribe to.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ExpectedTopic {
    /// The fully qualified topic.
    pub topic: String,
    /// `pkg/msg/Name`, or null when the model does not say.
    #[serde(rename = "type")]
    pub ty: Option<String>,
    /// The port's name.
    pub port: String,
    /// The feature's name.
    pub feature: String,
    /// For a subscription a connection gives its topic: the publishing
    /// end, `part.port`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    #[serde(skip)]
    port_id: String,
}

/// A data port the part has as an RT component.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ExpectedPort {
    /// The port in the model.
    pub port: String,
    /// `Planner0.path`.
    pub name: String,
    /// `DataInPort` or `DataOutPort`.
    pub kind: String,
    /// The data type's name (`TimedLong`), when the model says.
    #[serde(rename = "type")]
    pub ty: Option<String>,
}

/// A part as a ROS 2 node (or an RT component).
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ExpectedNode {
    /// The part's name.
    pub part: String,
    /// `/namespace/name`.
    #[serde(rename = "fullName")]
    pub full_name: String,
    /// What it publishes.
    pub publishers: Vec<ExpectedTopic>,
    /// What it subscribes to.
    pub subscribers: Vec<ExpectedTopic>,
    /// The instance name as an RT component (`Planner0`).
    #[serde(rename = "rtcInstance")]
    pub rtc_instance: String,
    /// Its data ports as an RT component.
    #[serde(rename = "rtcPorts")]
    pub rtc_ports: Vec<ExpectedPort>,
    #[serde(skip)]
    part_id: String,
}

/// What the comparison found.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Finding {
    /// The part runs as `node` (a node, or a component's path).
    Running { part: String, node: String },
    /// Neither the node nor the component runs.
    NotRunning { part: String, node: String },
    /// A node or component no part stands for.
    NotInModel { node: String },
    /// The node lacks a publisher or subscriber.
    TopicMissing {
        part: String,
        node: String,
        port: String,
        topic: String,
        direction: String,
    },
    /// A connected subscriber is not on its publisher's topic.
    NotConnected {
        part: String,
        node: String,
        port: String,
        topic: String,
        direction: String,
        from: String,
    },
    /// The component lacks a data port.
    PortMissing {
        part: String,
        node: String,
        port: String,
        name: String,
    },
    /// The running type is another.
    TypeMismatch {
        part: String,
        node: String,
        port: String,
        topic: String,
        expected: String,
        actual: String,
    },
}

/// `PathPlanner`, `path_planner`, `PATH_PLANNER`: path, planner.
fn words(name: &str) -> Vec<String> {
    let chars: Vec<char> = name.chars().collect();
    let mut out = Vec::new();
    let mut current = String::new();
    for (i, &c) in chars.iter().enumerate() {
        if !c.is_alphanumeric() {
            if !current.is_empty() {
                out.push(std::mem::take(&mut current));
            }
            continue;
        }
        let prev = i.checked_sub(1).map(|j| chars[j]);
        let next = chars.get(i + 1).copied();
        let boundary = c.is_uppercase()
            && !current.is_empty()
            && (prev.is_some_and(|p| p.is_lowercase() || p.is_ascii_digit())
                || next.is_some_and(char::is_lowercase));
        if boundary {
            out.push(std::mem::take(&mut current));
        }
        current.extend(c.to_lowercase());
    }
    if !current.is_empty() {
        out.push(current);
    }
    out
}

/// `path_planner`.
pub fn snake_case(name: &str) -> String {
    words(name).join("_")
}

/// `PathPlanner`.
pub fn pascal_case(name: &str) -> String {
    words(name)
        .iter()
        .map(|w| {
            let mut c = w.chars();
            match c.next() {
                Some(f) => f.to_uppercase().chain(c).collect::<String>(),
                None => String::new(),
            }
        })
        .collect()
}

fn is_ros_package(name: &str) -> bool {
    let mut c = name.chars();
    c.next().is_some_and(|f| f.is_ascii_lowercase())
        && c.all(|x| x.is_ascii_lowercase() || x.is_ascii_digit() || x == '_')
}

/// `/` or `/a/b`.
fn namespace_of(value: Option<&str>) -> String {
    let parts: Vec<&str> = value
        .unwrap_or("")
        .split('/')
        .filter(|s| !s.is_empty())
        .collect();
    format!("/{}", parts.join("/"))
}

fn join(ns: &str, name: &str) -> String {
    if ns == "/" {
        format!("/{name}")
    } else {
        format!("{ns}/{name}")
    }
}

/// `TimedLong` of `IDL:RTC/TimedLong:1.0`, `RTC::TimedLong` or
/// `TimedLong`.
pub fn rtc_type_name(ty: &str) -> String {
    let id = ty.strip_prefix("IDL:").unwrap_or(ty);
    let id = match id.rfind(':') {
        Some(i)
            if !id[i + 1..].is_empty()
                && id[i + 1..].chars().all(|c| c.is_ascii_digit() || c == '.')
                && !id[..i].ends_with(':') =>
        {
            &id[..i]
        }
        _ => id,
    };
    id.rsplit(['/', ':'])
        .find(|s| !s.is_empty())
        .unwrap_or(id)
        .to_string()
}

fn s<'a>(v: &'a Json, key: &str) -> Option<&'a str> {
    v.get(key).and_then(Json::as_str)
}

fn arr<'a>(v: &'a Json, key: &str) -> &'a [Json] {
    v.get(key)
        .and_then(Json::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[])
}

/// A generation model, by element id.
struct Index<'a> {
    elements: &'a [Json],
    by_id: HashMap<&'a str, &'a Json>,
}

impl<'a> Index<'a> {
    fn new(model: &'a Json) -> Index<'a> {
        let elements = arr(model, "elements");
        let by_id = elements
            .iter()
            .filter_map(|e| Some((s(e, "id")?, e)))
            .collect();
        Index { elements, by_id }
    }

    fn get(&self, id: &str) -> Option<&'a Json> {
        self.by_id.get(id).copied()
    }

    /// `id` and what it specializes, nearest first.
    fn generals(&self, id: &'a str) -> Vec<&'a Json> {
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        let mut queue = VecDeque::from([id]);
        while let Some(at) = queue.pop_front() {
            let Some(e) = self.get(at) else { continue };
            if !seen.insert(at) {
                continue;
            }
            out.push(e);
            queue.extend(arr(e, "specializes").iter().filter_map(Json::as_str));
        }
        out
    }

    /// The text of the attribute `name` of the first of `chain` that
    /// sets it, quotes taken off.
    fn attribute(&self, chain: &[&Json], name: &str) -> Option<String> {
        chain.iter().find_map(|e| {
            let a = arr(e, "attributes")
                .iter()
                .find(|a| s(a, "name") == Some(name) && !a["value"].is_null())?;
            match &a["value"] {
                Json::String(v) => Some(v.clone()),
                _ => s(a, "valueText").map(|t| t.trim().to_string()),
            }
        })
    }

    /// The element of a port feature's type: its typing, else the item
    /// or attribute def of that name.
    fn feature_type(&self, feature: &Json) -> Option<&'a Json> {
        if let Some(e) = s(feature, "typeId").and_then(|id| self.get(id)) {
            return Some(e);
        }
        let short = s(feature, "type")?.rsplit("::").next()?;
        self.elements.iter().find(|e| {
            s(e, "name") == Some(short)
                && matches!(s(e, "type"), Some("ItemDefinition" | "AttributeDefinition"))
        })
    }

    /// The ROS 2 message type of `ty`, or none when the model does not
    /// say.
    fn ros_type(&self, ty: &'a Json, system: &str) -> Option<String> {
        let id = s(ty, "id")?;
        let generals = self.generals(id);
        if let Some(iface) = self.attribute(&generals, "interfaceName") {
            return Some(iface);
        }
        let name = s(ty, "name").unwrap_or("");
        if generals
            .iter()
            .skip(1)
            .any(|g| s(g, "name") == Some("ROS2Message"))
        {
            return Some(format!(
                "{}_interfaces/msg/{}",
                snake_case(system),
                pascal_case(name)
            ));
        }
        let mut owner = s(ty, "owner").and_then(|o| self.get(o));
        if let Some(o) = owner
            && s(o, "type") == Some("Package")
            && s(o, "name") == Some("msg")
            && let Some(up) = s(o, "owner")
        {
            owner = self.get(up);
        }
        let owner = owner.filter(|o| s(o, "type") == Some("Package"))?;
        let package = s(owner, "name")?;
        is_ros_package(package).then(|| format!("{package}/msg/{name}"))
    }
}

/// The part defs with parts that a comparison can start from (not of
/// libraries), by name.
pub fn systems(model: &Json) -> Vec<String> {
    let index = Index::new(model);
    let owners: HashSet<&str> = index
        .elements
        .iter()
        .filter(|e| s(e, "type") == Some("PartUsage"))
        .filter_map(|e| s(e, "owner"))
        .collect();
    let mut names: Vec<String> = index
        .elements
        .iter()
        .filter(|e| {
            s(e, "type") == Some("PartDefinition")
                && e.get("library").is_none_or(Json::is_null)
                && s(e, "id").is_some_and(|id| owners.contains(id))
        })
        .filter_map(|e| s(e, "name").map(str::to_string))
        .collect();
    names.sort();
    names
}

/// The nodes the parts of the system `system` (a part def's name or
/// qualified name; none: the only system) stand for, with the system's
/// name.
pub fn expected_nodes(
    model: &Json,
    system: Option<&str>,
) -> Result<(String, Vec<ExpectedNode>), LinkError> {
    let index = Index::new(model);
    let candidates = systems(model);
    let def = match system {
        Some(name) => index.elements.iter().find(|e| {
            s(e, "type") == Some("PartDefinition")
                && (s(e, "name") == Some(name) || s(e, "qualifiedName") == Some(name))
        }),
        None if candidates.len() == 1 => index.elements.iter().find(|e| {
            s(e, "type") == Some("PartDefinition") && s(e, "name") == Some(candidates[0].as_str())
        }),
        None => None,
    };
    let Some(def) = def else {
        return Err(LinkError::new(
            ErrorCode::NotFound,
            match system {
                Some(n) => format!(
                    "no part def {n}; the systems are: {}",
                    candidates.join(", ")
                ),
                None => format!(
                    "name the system: one of {}",
                    if candidates.is_empty() {
                        "(none: no part def has parts)".to_string()
                    } else {
                        candidates.join(", ")
                    }
                ),
            },
        ));
    };
    let system_id = s(def, "id").unwrap_or("");
    let system_name = s(def, "name").unwrap_or("").to_string();
    let mut parts: Vec<&Json> = index
        .elements
        .iter()
        .filter(|e| s(e, "type") == Some("PartUsage") && s(e, "owner") == Some(system_id))
        .collect();
    parts.sort_by_key(|p| s(p, "name").unwrap_or(""));

    let mut nodes = Vec::new();
    for p in parts {
        let part_name = s(p, "name").unwrap_or("").to_string();
        let mut chain = vec![p];
        let def = s(p, "typeId").and_then(|t| index.get(t));
        if let Some(d) = def.and_then(|d| s(d, "id")) {
            chain.extend(index.generals(d));
        }
        let namespace = namespace_of(index.attribute(&chain, "rosNamespace").as_deref());
        let name = index
            .attribute(&chain, "nodeName")
            .unwrap_or_else(|| part_name.clone());
        let instance = index.attribute(&chain, "instanceName").unwrap_or_else(|| {
            format!(
                "{}0",
                def.and_then(|d| s(d, "name")).unwrap_or(part_name.as_str())
            )
        });
        let mut node = ExpectedNode {
            part: part_name.clone(),
            full_name: join(&namespace, &name),
            publishers: Vec::new(),
            subscribers: Vec::new(),
            rtc_instance: instance.clone(),
            rtc_ports: Vec::new(),
            part_id: s(p, "id").unwrap_or("").to_string(),
        };
        let mut ports: Vec<&Json> = arr(p, "ports").iter().collect();
        ports.sort_by_key(|q| s(q, "name").unwrap_or(""));
        for port in ports {
            let port_name = s(port, "name").unwrap_or("");
            let mut features: Vec<&Json> = arr(port, "features")
                .iter()
                .filter(|f| matches!(s(f, "direction"), Some("in" | "out")))
                .collect();
            features.sort_by_key(|f| s(f, "name").unwrap_or(""));
            let one = features.len() == 1;
            for f in features {
                let feature = s(f, "name").unwrap_or("");
                let local = if one {
                    port_name.to_string()
                } else {
                    format!("{port_name}_{feature}")
                };
                let ty = index.feature_type(f);
                let out = s(f, "direction") == Some("out");
                let topic = ExpectedTopic {
                    topic: join(&namespace, &local),
                    ty: ty.and_then(|t| index.ros_type(t, &system_name)),
                    port: port_name.to_string(),
                    feature: feature.to_string(),
                    from: None,
                    port_id: s(port, "id").unwrap_or("").to_string(),
                };
                if out {
                    node.publishers.push(topic);
                } else {
                    node.subscribers.push(topic);
                }
                node.rtc_ports.push(ExpectedPort {
                    port: port_name.to_string(),
                    name: format!("{instance}.{port_name}"),
                    kind: if out { "DataOutPort" } else { "DataInPort" }.to_string(),
                    ty: ty.and_then(|t| s(t, "name")).map(str::to_string),
                });
            }
        }
        nodes.push(node);
    }

    // A subscription connected to a publisher takes its topic.
    for c in arr(model, "connections") {
        let ends = [&c["from"], &c["to"]];
        for (a, b) in [(ends[0], ends[1]), (ends[1], ends[0])] {
            let (Some(ap), Some(aport), Some(bp), Some(bport)) = (
                s(a, "partId"),
                s(a, "portId"),
                s(b, "partId"),
                s(b, "portId"),
            ) else {
                continue;
            };
            let Some(publisher) = nodes
                .iter()
                .find(|n| n.part_id == ap)
                .and_then(|n| n.publishers.iter().find(|t| t.port_id == aport))
                .map(|t| t.topic.clone())
            else {
                continue;
            };
            let from = format!(
                "{}.{}",
                s(a, "part").unwrap_or(""),
                s(a, "port").unwrap_or("")
            );
            if let Some(sub) = nodes
                .iter_mut()
                .find(|n| n.part_id == bp)
                .and_then(|n| n.subscribers.iter_mut().find(|t| t.port_id == bport))
            {
                sub.topic = publisher;
                sub.from = Some(from);
            }
        }
    }
    Ok((system_name, nodes))
}

/// Nodes ROS 2 tools start that no model has.
fn is_tool(name: &str) -> bool {
    name.starts_with('_') || name.starts_with("ros2cli")
}

/// The model's nodes against the running graph and components: a part is
/// the ROS 2 node, else the RT component, of its name.
pub fn compare(
    expected: &[ExpectedNode],
    graph: &Ros2Graph,
    rtm: Option<&RtmGraph>,
) -> Vec<Finding> {
    let mut findings = Vec::new();
    let components = rtm.map(|r| r.components.as_slice()).unwrap_or(&[]);
    let mut used = HashSet::new();
    let running: Vec<(String, &crate::protocol::Ros2Node)> = graph
        .nodes
        .iter()
        .map(|n| (join(&namespace_of(Some(&n.namespace)), &n.name), n))
        .collect();
    let mut matched = HashSet::new();
    for e in expected {
        let Some((_, n)) = running.iter().find(|(name, _)| *name == e.full_name) else {
            if let Some(c) = components.iter().find(|c| c.name == e.rtc_instance) {
                used.insert(c.path.clone());
                findings.push(Finding::Running {
                    part: e.part.clone(),
                    node: c.path.clone(),
                });
                for p in &e.rtc_ports {
                    match c
                        .ports
                        .iter()
                        .find(|q| q.name == p.name && q.kind == p.kind)
                    {
                        None => findings.push(Finding::PortMissing {
                            part: e.part.clone(),
                            node: c.path.clone(),
                            port: p.port.clone(),
                            name: p.name.clone(),
                        }),
                        Some(q) => {
                            if let (Some(want), Some(have)) = (&p.ty, &q.ty) {
                                let have = rtc_type_name(have);
                                if *want != have {
                                    findings.push(Finding::TypeMismatch {
                                        part: e.part.clone(),
                                        node: c.path.clone(),
                                        port: p.port.clone(),
                                        topic: p.name.clone(),
                                        expected: want.clone(),
                                        actual: have,
                                    });
                                }
                            }
                        }
                    }
                }
            } else {
                findings.push(Finding::NotRunning {
                    part: e.part.clone(),
                    node: e.full_name.clone(),
                });
            }
            continue;
        };
        matched.insert(e.full_name.clone());
        findings.push(Finding::Running {
            part: e.part.clone(),
            node: e.full_name.clone(),
        });
        for (direction, list, actual) in [
            ("publish", &e.publishers, &n.publishers),
            ("subscribe", &e.subscribers, &n.subscribers),
        ] {
            for t in list {
                let there: Vec<_> = actual.iter().filter(|a| a.topic == t.topic).collect();
                if there.is_empty() {
                    findings.push(match &t.from {
                        Some(from) => Finding::NotConnected {
                            part: e.part.clone(),
                            node: e.full_name.clone(),
                            port: t.port.clone(),
                            topic: t.topic.clone(),
                            direction: direction.into(),
                            from: from.clone(),
                        },
                        None => Finding::TopicMissing {
                            part: e.part.clone(),
                            node: e.full_name.clone(),
                            port: t.port.clone(),
                            topic: t.topic.clone(),
                            direction: direction.into(),
                        },
                    });
                } else if let Some(want) = &t.ty
                    && !there.iter().any(|a| a.ty == *want)
                {
                    findings.push(Finding::TypeMismatch {
                        part: e.part.clone(),
                        node: e.full_name.clone(),
                        port: t.port.clone(),
                        topic: t.topic.clone(),
                        expected: want.clone(),
                        actual: there[0].ty.clone(),
                    });
                }
            }
        }
    }
    for (name, n) in &running {
        if !matched.contains(name) && !is_tool(&n.name) {
            findings.push(Finding::NotInModel { node: name.clone() });
        }
    }
    for c in components {
        if !used.contains(&c.path) {
            findings.push(Finding::NotInModel {
                node: c.path.clone(),
            });
        }
    }
    findings
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_as_the_generators_write_them() {
        assert_eq!(snake_case("PathPlanner"), "path_planner");
        assert_eq!(snake_case("HTTPServer2D"), "http_server2_d");
        assert_eq!(pascal_case("path_planner"), "PathPlanner");
        assert_eq!(rtc_type_name("IDL:RTC/TimedLong:1.0"), "TimedLong");
        assert_eq!(rtc_type_name("RTC::TimedLong"), "TimedLong");
        assert_eq!(rtc_type_name("TimedLong"), "TimedLong");
        assert_eq!(namespace_of(Some("robot1/")), "/robot1");
        assert_eq!(join("/", "a"), "/a");
    }
}
