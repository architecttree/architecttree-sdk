//! The messages of `architecttree-link/1`: JSON objects over a WebSocket,
//! one per message, told apart by `op` (`protocol.schema.json`).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value as Json;

/// The version of the protocol this agent speaks.
pub const PROTOCOL: u32 = 1;

/// What a topic or service is called and of which type.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct Endpoint {
    /// `ros2.topic` or `ros2.service` (`rtm.*` come with OpenRTM).
    pub kind: String,
    /// The fully qualified name (`/scan`).
    pub name: String,
    /// `pkg/msg/Name` or `pkg/srv/Name`; when left out, the type the
    /// running system uses.
    #[serde(rename = "type", default, skip_serializing_if = "Option::is_none")]
    pub ty: Option<String>,
}

/// The kinds of endpoints this agent knows.
pub const ROS2_TOPIC: &str = "ros2.topic";
/// A ROS 2 service.
pub const ROS2_SERVICE: &str = "ros2.service";
/// An OpenRTM-aist data port: `component path:port name`.
pub const RTM_PORT: &str = "rtm.port";

/// A message from the browser.
#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum ClientMessage {
    /// The first message: the protocol and the token from pairing.
    Hello {
        /// The protocol version the browser speaks.
        protocol: u32,
        /// The token from an earlier pairing.
        #[serde(default)]
        token: Option<String>,
    },
    /// The code the agent printed in its terminal.
    Pair {
        /// Six digits.
        code: String,
    },
    /// What runs now; afterwards the agent sends the graph again each
    /// time it changes.
    Graph {},
    /// Definitions of message and service types (`.msg` and `.srv`
    /// texts) from the model, for types the machine does not have.
    Types {
        /// By name (`pkg/msg/Name`).
        definitions: BTreeMap<String, String>,
    },
    /// Samples of a topic, thinned to `maxRate` per second.
    Subscribe {
        /// Chosen by the browser; samples carry it as `sub`.
        id: u64,
        /// The topic.
        endpoint: Endpoint,
        /// Samples per second at most (default 10); 0 for all of them.
        #[serde(rename = "maxRate", default)]
        max_rate: Option<f64>,
        /// Send the size and rate only, not the values (default: for
        /// images and point clouds).
        #[serde(default)]
        summary: Option<bool>,
    },
    /// Stops a subscription.
    Unsubscribe {
        /// The subscription's id.
        id: u64,
    },
    /// Publishes one message (needs write access).
    Publish {
        /// When given, the agent answers with `published`.
        #[serde(default)]
        id: Option<u64>,
        /// The topic.
        endpoint: Endpoint,
        /// The message.
        value: Json,
    },
    /// Calls a service (needs write access).
    Call {
        /// The reply carries it.
        id: u64,
        /// The service.
        endpoint: Endpoint,
        /// The request.
        #[serde(default)]
        request: Json,
        /// Seconds to wait for the reply (default 5, at most 60).
        #[serde(default)]
        timeout: Option<f64>,
    },
    /// Reads (`get`) or changes (`set`, needs write access) parameters
    /// of a node.
    Param {
        /// The answer carries it.
        id: u64,
        /// The node's fully qualified name (`/planner`).
        node: String,
        /// The names to read.
        #[serde(default)]
        get: Option<Vec<String>>,
        /// The values to set, by name.
        #[serde(default)]
        set: Option<BTreeMap<String, Json>>,
    },
}

/// A message from the agent.
#[derive(Clone, Debug, Serialize, PartialEq)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum AgentMessage {
    /// The answer to a `hello` with a valid token.
    Hello {
        /// The agent's version.
        agent: String,
        /// The protocol version.
        protocol: u32,
        /// `ros2` (later `openrtm`).
        backends: Vec<String>,
        /// Whether this connection may write to the running system.
        write: bool,
        /// When only some topics and services may be written: those.
        #[serde(rename = "writeTopics", skip_serializing_if = "Vec::is_empty")]
        write_topics: Vec<String>,
    },
    /// The answer to a `hello` without a valid token: the agent printed
    /// a code in its terminal, to be sent with `pair`.
    PairRequired {},
    /// Pairing done: keep the token for the next `hello`.
    Paired {
        /// The token.
        token: String,
    },
    /// What runs now.
    Graph {
        /// The ROS 2 graph.
        ros2: Ros2Graph,
        /// The OpenRTM-aist components, when the agent has a naming
        /// service.
        #[serde(skip_serializing_if = "Option::is_none")]
        openrtm: Option<RtmGraph>,
    },
    /// A subscription is made.
    Subscribed {
        /// The subscription's id.
        id: u64,
        /// The type used.
        #[serde(rename = "type")]
        ty: String,
    },
    /// A sample of a subscription.
    Sample {
        /// The subscription's id.
        sub: u64,
        /// When the agent received it: seconds since 1970.
        t: f64,
        /// The message; absent in a summary.
        #[serde(skip_serializing_if = "Option::is_none")]
        value: Option<Json>,
        /// Samples received per second lately.
        rate: f64,
        /// Instead of the value, for large messages.
        #[serde(skip_serializing_if = "Option::is_none")]
        summary: Option<Summary>,
    },
    /// A `publish` with an id was sent.
    Published {
        /// The publish's id.
        id: u64,
    },
    /// The reply of a service.
    Reply {
        /// The call's id.
        id: u64,
        /// The response.
        response: Json,
    },
    /// Parameters read or set.
    Params {
        /// The request's id.
        id: u64,
        /// For `get`: the values by name (null when not set).
        #[serde(skip_serializing_if = "Option::is_none")]
        values: Option<BTreeMap<String, Json>>,
        /// For `set`: by name, null when set, else the reason.
        #[serde(skip_serializing_if = "Option::is_none")]
        results: Option<BTreeMap<String, Option<String>>>,
    },
    /// Something failed.
    Error {
        /// The id of the message that failed, if it had one.
        #[serde(skip_serializing_if = "Option::is_none")]
        id: Option<u64>,
        /// A code from the list in `protocol.schema.json`.
        code: ErrorCode,
        /// For people.
        message: String,
    },
}

/// What a sample in summary has instead of its value.
#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct Summary {
    /// About how many bytes the message has.
    pub size: usize,
}

/// Why a message failed.
#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    /// The message could not be read.
    BadRequest,
    /// The browser speaks another protocol version.
    ProtocolUnsupported,
    /// Not paired yet.
    Unauthorized,
    /// A wrong or expired pairing code.
    PairingFailed,
    /// The agent was not started with write access for this.
    WriteNotAllowed,
    /// No definition of the type.
    TypeNotFound,
    /// No such topic, service or node runs.
    NotFound,
    /// A kind of endpoint this agent does not know.
    UnsupportedEndpoint,
    /// No reply in time.
    Timeout,
    /// The middleware failed.
    Backend,
}

/// The ROS 2 graph: the nodes with what they publish, subscribe to and
/// serve, and every topic with its types.
#[derive(Clone, Debug, Default, Serialize, PartialEq)]
pub struct Ros2Graph {
    /// The nodes, by namespace and name.
    pub nodes: Vec<Ros2Node>,
    /// The topics, by name.
    pub topics: Vec<Ros2Topic>,
}

/// A ROS 2 node.
#[derive(Clone, Debug, Default, Serialize, PartialEq)]
pub struct Ros2Node {
    /// The name.
    pub name: String,
    /// The namespace (`/` or `/a/b`).
    pub namespace: String,
    /// The topics it publishes.
    pub publishers: Vec<TopicRef>,
    /// The topics it subscribes to.
    pub subscribers: Vec<TopicRef>,
    /// The services it serves.
    pub services: Vec<ServiceRef>,
    /// The services it calls.
    pub clients: Vec<ServiceRef>,
}

/// A topic of a node.
#[derive(Clone, Debug, Serialize, PartialEq, Eq, PartialOrd, Ord)]
pub struct TopicRef {
    /// The topic's name.
    pub topic: String,
    /// Its type.
    #[serde(rename = "type")]
    pub ty: String,
}

/// A service of a node.
#[derive(Clone, Debug, Serialize, PartialEq, Eq, PartialOrd, Ord)]
pub struct ServiceRef {
    /// The service's name.
    pub service: String,
    /// Its type.
    #[serde(rename = "type")]
    pub ty: String,
}

/// A topic of the graph.
#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct Ros2Topic {
    /// The name.
    pub name: String,
    /// The types seen.
    pub types: Vec<String>,
    /// How many writers.
    pub publishers: usize,
    /// How many readers.
    pub subscribers: usize,
}

/// The OpenRTM-aist components in the naming service.
#[derive(Clone, Debug, Default, Serialize, PartialEq)]
pub struct RtmGraph {
    /// By path.
    pub components: Vec<RtmComponent>,
}

/// An RT component.
#[derive(Clone, Debug, Default, Serialize, PartialEq)]
pub struct RtmComponent {
    /// Where it is in the naming service: `host.host_cxt/Name0.rtc`.
    pub path: String,
    /// Its instance name (`Name0`).
    pub name: String,
    /// Its type name (`Name`).
    #[serde(rename = "typeName")]
    pub type_name: String,
    /// `CREATED`, `INACTIVE`, `ACTIVE` or `ERROR`.
    pub state: String,
    /// Its ports.
    pub ports: Vec<RtmPort>,
    /// The active configuration set.
    pub configuration: BTreeMap<String, String>,
}

/// A port of an RT component.
#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct RtmPort {
    /// `Name0.out`.
    pub name: String,
    /// `DataOutPort`, `DataInPort` or `CorbaPort`.
    pub kind: String,
    /// The data type of a data port (`IDL:RTC/TimedLong:1.0`).
    #[serde(rename = "type", skip_serializing_if = "Option::is_none")]
    pub ty: Option<String>,
}

impl AgentMessage {
    /// An error answering the message `id`.
    pub fn error(id: Option<u64>, code: ErrorCode, message: impl Into<String>) -> AgentMessage {
        AgentMessage::Error {
            id,
            code,
            message: message.into(),
        }
    }
}
