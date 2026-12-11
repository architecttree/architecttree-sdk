//! The ROS 2 graph of rustorb-dds-ros2 as the protocol gives it.

use std::collections::{BTreeMap, BTreeSet};

use rustorb_dds_ros2::Graph;
use rustorb_dds_ros2::names::DdsTopic;

use crate::protocol::{Ros2Graph, Ros2Node, Ros2Topic, ServiceRef, TopicRef};

/// `graph` without the agent's own nodes and endpoints.
pub fn to_protocol(graph: &Graph) -> Ros2Graph {
    let mut nodes: BTreeMap<(String, String), Ros2Node> = BTreeMap::new();
    for n in graph.nodes.iter().filter(|n| !n.local) {
        nodes
            .entry((n.namespace.clone(), n.name.clone()))
            .or_insert_with(|| Ros2Node {
                name: n.name.clone(),
                namespace: n.namespace.clone(),
                ..Ros2Node::default()
            });
    }
    #[derive(Default)]
    struct Counts {
        types: BTreeSet<String>,
        publishers: usize,
        subscribers: usize,
    }
    let mut topics: BTreeMap<String, Counts> = BTreeMap::new();
    for e in graph.endpoints.iter().filter(|e| !e.local) {
        let Some(ros) = e.ros_topic() else { continue };
        let ty = e.ros_type();
        let node = e.node.as_ref().and_then(|k| nodes.get_mut(k));
        match ros {
            DdsTopic::Topic(name) => {
                let c = topics.entry(name.clone()).or_default();
                c.types.insert(ty.clone());
                if e.writer {
                    c.publishers += 1;
                } else {
                    c.subscribers += 1;
                }
                if let Some(n) = node {
                    let list = if e.writer {
                        &mut n.publishers
                    } else {
                        &mut n.subscribers
                    };
                    list.push(TopicRef { topic: name, ty });
                }
            }
            // A server reads the requests, a client writes them; the
            // replies say nothing more.
            DdsTopic::Request(name) => {
                if let Some(n) = node {
                    let list = if e.writer {
                        &mut n.clients
                    } else {
                        &mut n.services
                    };
                    list.push(ServiceRef { service: name, ty });
                }
            }
            DdsTopic::Reply(_) => {}
        }
    }
    let nodes = nodes
        .into_values()
        .map(|mut n| {
            for l in [&mut n.publishers, &mut n.subscribers] {
                l.sort();
                l.dedup();
            }
            for l in [&mut n.services, &mut n.clients] {
                l.sort();
                l.dedup();
            }
            n
        })
        .collect();
    let topics = topics
        .into_iter()
        .map(|(name, c)| Ros2Topic {
            name,
            types: c.types.into_iter().collect(),
            publishers: c.publishers,
            subscribers: c.subscribers,
        })
        .collect();
    Ros2Graph { nodes, topics }
}

#[cfg(test)]
mod tests {
    use rustorb_dds_ros2::QosProfile;
    use rustorb_dds_ros2::graph::{EndpointQos, GraphEndpoint, GraphNode};

    use super::*;
    use crate::protocol::{ServiceRef, TopicRef};

    fn node(ns: &str, name: &str, local: bool) -> GraphNode {
        GraphNode {
            namespace: ns.into(),
            name: name.into(),
            participant_gid: [0; 16],
            enclave: "/".into(),
            local,
        }
    }

    fn endpoint(
        writer: bool,
        topic: &str,
        ty: &str,
        node: Option<(&str, &str)>,
        local: bool,
    ) -> GraphEndpoint {
        GraphEndpoint {
            gid: [1; 16],
            participant_gid: [0; 16],
            writer,
            dds_topic: topic.into(),
            dds_type: ty.into(),
            qos: EndpointQos::from(&QosProfile::DEFAULT),
            user_data: Vec::new(),
            node: node.map(|(a, b)| (a.into(), b.into())),
            local,
        }
    }

    #[test]
    fn nodes_with_their_topics_and_services() {
        let g = Graph {
            nodes: vec![
                node("/", "architecttree_link", true),
                node("/robot", "planner", false),
            ],
            endpoints: vec![
                endpoint(
                    false,
                    "rt/scan",
                    "sensor_msgs::msg::dds_::LaserScan_",
                    Some(("/", "architecttree_link")),
                    true,
                ),
                endpoint(
                    true,
                    "rt/robot/path",
                    "nav_msgs::msg::dds_::Path_",
                    Some(("/robot", "planner")),
                    false,
                ),
                endpoint(
                    false,
                    "rt/scan",
                    "sensor_msgs::msg::dds_::LaserScan_",
                    Some(("/robot", "planner")),
                    false,
                ),
                endpoint(
                    false,
                    "rq/robot/planRequest",
                    "nav_msgs::srv::dds_::GetPlan_Request_",
                    Some(("/robot", "planner")),
                    false,
                ),
                endpoint(
                    true,
                    "rr/robot/planReply",
                    "nav_msgs::srv::dds_::GetPlan_Response_",
                    Some(("/robot", "planner")),
                    false,
                ),
                endpoint(
                    true,
                    "rq/mapRequest",
                    "nav_msgs::srv::dds_::GetMap_Request_",
                    Some(("/robot", "planner")),
                    false,
                ),
                endpoint(
                    true,
                    "rt/scan",
                    "sensor_msgs::msg::dds_::LaserScan_",
                    None,
                    false,
                ),
            ],
        };
        let p = to_protocol(&g);
        assert_eq!(p.nodes.len(), 1, "the agent's own node is left out");
        let n = &p.nodes[0];
        assert_eq!(
            (n.namespace.as_str(), n.name.as_str()),
            ("/robot", "planner")
        );
        assert_eq!(
            n.publishers,
            [TopicRef {
                topic: "/robot/path".into(),
                ty: "nav_msgs/msg/Path".into()
            }]
        );
        assert_eq!(
            n.subscribers,
            [TopicRef {
                topic: "/scan".into(),
                ty: "sensor_msgs/msg/LaserScan".into()
            }]
        );
        assert_eq!(
            n.services,
            [ServiceRef {
                service: "/robot/plan".into(),
                ty: "nav_msgs/srv/GetPlan".into()
            }]
        );
        assert_eq!(
            n.clients,
            [ServiceRef {
                service: "/map".into(),
                ty: "nav_msgs/srv/GetMap".into()
            }]
        );
        let scan = p.topics.iter().find(|t| t.name == "/scan").unwrap();
        assert_eq!(scan.types, ["sensor_msgs/msg/LaserScan"]);
        assert_eq!(
            (scan.publishers, scan.subscribers),
            (1, 1),
            "without the agent's reader"
        );
        assert_eq!(
            p.topics.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(),
            ["/robot/path", "/scan"]
        );
    }
}
