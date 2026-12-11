//! What the agent needs of a middleware, so that the WebSocket side can be
//! tested without one ([`crate::ros2`] is the real ROS 2).

use std::any::Any;
use std::collections::BTreeMap;
use std::time::{Duration, SystemTime};

use serde_json::Value as Json;
use tokio::sync::{mpsc, watch};

use crate::protocol::{ErrorCode, Ros2Graph, RtmGraph};
use crate::record::{Format, Schema};

/// Types whose samples are summaries unless the browser asks otherwise.
pub const LARGE_TYPES: &[&str] = &[
    "sensor_msgs/msg/Image",
    "sensor_msgs/msg/CompressedImage",
    "sensor_msgs/msg/PointCloud2",
    "sensor_msgs/msg/PointCloud",
    "nav_msgs/msg/OccupancyGrid",
];

/// Service types that only read: called without write access. The caller
/// must name the type, so that a server of another type is not reached.
pub const READ_ONLY_SERVICES: &[&str] = &[
    "lifecycle_msgs/srv/GetState",
    "lifecycle_msgs/srv/GetAvailableStates",
    "lifecycle_msgs/srv/GetAvailableTransitions",
    "rcl_interfaces/srv/GetParameters",
    "rcl_interfaces/srv/ListParameters",
    "rcl_interfaces/srv/DescribeParameters",
    "rcl_interfaces/srv/GetParameterTypes",
];

/// A failure, with the code the browser gets.
#[derive(Clone, Debug, PartialEq)]
pub struct LinkError {
    /// The code.
    pub code: ErrorCode,
    /// For people.
    pub message: String,
}

impl LinkError {
    /// A failure of `code`.
    pub fn new(code: ErrorCode, message: impl Into<String>) -> LinkError {
        LinkError {
            code,
            message: message.into(),
        }
    }
}

impl std::fmt::Display for LinkError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for LinkError {}

/// A message received on a subscription.
#[derive(Clone, Debug, PartialEq)]
pub struct Received {
    /// When it was received.
    pub at: SystemTime,
    /// The message as JSON; `None` when only its size was asked for.
    pub value: Option<Json>,
    /// About how many bytes it has.
    pub size: usize,
}

/// A subscription: its messages come on `samples` until it is dropped.
#[derive(Debug)]
pub struct Subscription {
    /// The type used (`pkg/msg/Name`).
    pub ty: String,
    /// The messages, as they come.
    pub samples: mpsc::Receiver<Received>,
    /// Keeps the reader alive.
    pub guard: Box<dyn Any + Send>,
}

/// The ROS 2 side of the agent.
pub trait Ros2: Send + Sync + 'static {
    /// The graph as it is now, without the agent's own node.
    fn graph(&self) -> Result<Ros2Graph, LinkError>;

    /// A counter bumped each time the graph may have changed.
    fn graph_changes(&self) -> watch::Receiver<u64>;

    /// Adds definitions of types (`pkg/msg/Name` → `.msg` text); files on
    /// the machine come first.
    fn add_types(&self, definitions: &BTreeMap<String, String>) -> Result<(), LinkError>;

    /// Subscribes to `topic`, of type `ty` or else the type its
    /// publishers have. With `summary`, the values are left out; when
    /// not said, for images and point clouds ([`LARGE_TYPES`]).
    fn subscribe(
        &self,
        topic: &str,
        ty: Option<&str>,
        summary: Option<bool>,
    ) -> Result<Subscription, LinkError>;

    /// Publishes `value` on `topic`.
    fn publish(&self, topic: &str, ty: Option<&str>, value: &Json) -> Result<(), LinkError>;

    /// Calls `service` and waits for its reply (blocks).
    fn call(
        &self,
        service: &str,
        ty: Option<&str>,
        request: &Json,
        timeout: Duration,
    ) -> Result<Json, LinkError>;

    /// How messages of `ty` are recorded; JSON unless the middleware
    /// knows better (ROS 2: CDR with the `.msg` definitions).
    fn format(&self, _ty: &str) -> Result<Format, LinkError> {
        Ok(Format::json())
    }

    /// A message of `ty` as [`format`](Ros2::format) records it.
    fn encode(&self, _ty: &str, value: &Json) -> Result<Vec<u8>, LinkError> {
        Ok(serde_json::to_vec(value).expect("serializable"))
    }

    /// A recorded message of `ty` in `encoding` as JSON; `schema` is the
    /// recording's definition of the type, for types the machine lacks.
    fn decode(
        &self,
        _ty: &str,
        encoding: &str,
        _schema: Option<&Schema>,
        data: &[u8],
    ) -> Result<Json, LinkError> {
        decode_json(encoding, data)
    }
}

/// The OpenRTM-aist side of the agent. Ports are named
/// `component path:port name`; components by their path in the naming
/// service.
pub trait Rtm: Send + Sync + 'static {
    /// The components as they are now.
    fn graph(&self) -> Result<RtmGraph, LinkError>;

    /// The data an out port writes, through a connector of the agent's.
    fn subscribe(&self, port: &str, summary: Option<bool>) -> Result<Subscription, LinkError>;

    /// Writes `value` to an in port.
    fn publish(&self, port: &str, value: &Json) -> Result<(), LinkError>;

    /// Parameters of the active configuration set.
    fn get_config(
        &self,
        component: &str,
        names: &[String],
    ) -> Result<BTreeMap<String, Json>, LinkError>;

    /// Sets parameters of the active configuration set: by name, `None`
    /// when set, else why not.
    fn set_config(
        &self,
        component: &str,
        values: &BTreeMap<String, Json>,
    ) -> Result<BTreeMap<String, Option<String>>, LinkError>;
}

/// A message recorded as JSON.
pub fn decode_json(encoding: &str, data: &[u8]) -> Result<Json, LinkError> {
    if encoding != "json" {
        return Err(LinkError::new(
            ErrorCode::BadRequest,
            format!("messages in {encoding} cannot be read here"),
        ));
    }
    serde_json::from_slice(data)
        .map_err(|e| LinkError::new(ErrorCode::BadRequest, format!("a bad JSON message: {e}")))
}
