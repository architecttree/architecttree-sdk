//! The messages of `architecttree-link/1`: JSON objects over a WebSocket,
//! one per message, told apart by `op` (`protocol.schema.json`).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value as Json;

use crate::assist::conversation::Context;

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
    /// Records topics and ports to a new file in the agent's folder of
    /// recordings, until `record_stop` (or the browser goes). Needs no
    /// write access: nothing is sent to the running system.
    Record {
        /// `record_stop` names it.
        id: u64,
        /// The topics and ports.
        endpoints: Vec<Endpoint>,
        /// Begins the file's name.
        #[serde(default)]
        name: Option<String>,
    },
    /// Ends a recording.
    RecordStop {
        /// The recording's id.
        id: u64,
    },
    /// Lists the recordings in the agent's folder.
    Recordings {
        /// The answer carries it.
        id: u64,
    },
    /// Sends the messages of a recording as samples carrying `id` and
    /// their endpoint, at the pace they were recorded; `unsubscribe`
    /// stops it.
    Replay {
        /// Chosen by the browser; samples carry it as `sub`.
        id: u64,
        /// The recording, as `recordings` names it.
        file: String,
        /// The topics and ports to send (by name); all when left out.
        #[serde(default)]
        endpoints: Option<Vec<String>>,
        /// From this time (seconds since 1970).
        #[serde(default)]
        from: Option<f64>,
        /// Up to this time.
        #[serde(default)]
        to: Option<f64>,
        /// How much faster than recorded (default 1); 0 for all at once.
        #[serde(default)]
        speed: Option<f64>,
        /// Sizes, not values (default: for images and point clouds).
        #[serde(default)]
        summary: Option<bool>,
    },
    /// Asks the assistant (an agent started with `--assist`): the
    /// conversation's text and tool calls come as `assist_delta` and
    /// `assist_step`, its end as `assist_done`.
    AssistStart {
        /// The answers carry it.
        id: u64,
        /// The request, as the person wrote it.
        text: String,
        /// What the editor shows.
        context: Context,
        /// Work on a new branch and open a change proposal of what
        /// changed (default false).
        #[serde(default)]
        branch: Option<bool>,
    },
    /// Stops a conversation; it ends with `assist_done`.
    AssistStop {
        /// The conversation's id.
        id: u64,
    },
}

/// What `hello` tells of the assistant.
#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct AssistInfo {
    /// The model, as Ollama names it.
    pub model: String,
    /// The ArchitectTree server the assistant works on: the editor of
    /// another server cannot use it.
    pub server: String,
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
        /// When the agent was started with `--assist`.
        #[serde(skip_serializing_if = "Option::is_none")]
        assist: Option<AssistInfo>,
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
        /// In a replay: the topic or port it was recorded from.
        #[serde(skip_serializing_if = "Option::is_none")]
        endpoint: Option<Box<Endpoint>>,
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
    /// A recording started.
    Recording {
        /// The recording's id.
        id: u64,
        /// Its file in the agent's folder.
        file: String,
    },
    /// A recording ended.
    Recorded {
        /// The recording's id.
        id: u64,
        /// Its file.
        file: String,
        /// How many messages it has.
        messages: u64,
        /// The first message's time (seconds since 1970).
        #[serde(skip_serializing_if = "Option::is_none")]
        start: Option<f64>,
        /// The last message's time.
        #[serde(skip_serializing_if = "Option::is_none")]
        end: Option<f64>,
    },
    /// The recordings in the agent's folder.
    RecordingList {
        /// The request's id.
        id: u64,
        /// By name.
        files: Vec<RecordingFile>,
    },
    /// A replay starts: what the recording holds.
    Replaying {
        /// The replay's id.
        id: u64,
        /// The recording.
        file: String,
        /// The first message's time.
        #[serde(skip_serializing_if = "Option::is_none")]
        start: Option<f64>,
        /// The last message's time.
        #[serde(skip_serializing_if = "Option::is_none")]
        end: Option<f64>,
        /// Its topics and ports.
        channels: Vec<RecordedChannel>,
    },
    /// A replay sent its last message.
    Replayed {
        /// The replay's id.
        id: u64,
        /// How many it sent.
        messages: u64,
    },
    /// A piece of the model's text in a conversation.
    AssistDelta {
        /// The conversation's id.
        id: u64,
        /// The piece.
        text: String,
    },
    /// A tool call of a conversation, made or refused.
    AssistStep {
        /// The conversation's id.
        id: u64,
        /// The tool.
        tool: String,
        /// Its arguments.
        arguments: Json,
        /// What it gave (cut), or why it was not called.
        result: String,
        /// Whether it failed.
        #[serde(rename = "isError")]
        is_error: bool,
    },
    /// A conversation ended.
    AssistDone {
        /// The conversation's id.
        id: u64,
        /// The model's last answer.
        answer: String,
        /// Why it ended before the model finished (`stopped` when asked
        /// to).
        #[serde(skip_serializing_if = "Option::is_none")]
        stopped: Option<String>,
        /// The branch worked on (`owner/slug@name`).
        #[serde(skip_serializing_if = "Option::is_none")]
        branch: Option<String>,
        /// The change proposal opened.
        #[serde(skip_serializing_if = "Option::is_none")]
        proposal: Option<u64>,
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

/// A recording in the agent's folder.
#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct RecordingFile {
    /// Its path in the folder (`run-20261211-101500.mcap`,
    /// `rosbag2_x/rosbag2_x_0.mcap`).
    pub file: String,
    /// Bytes.
    pub size: u64,
    /// When it was last written (seconds since 1970).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub modified: Option<f64>,
}

/// A topic or port in a recording.
#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct RecordedChannel {
    /// `ros2.topic` or `rtm.port`.
    pub kind: String,
    /// Its name.
    pub name: String,
    /// Its type.
    #[serde(rename = "type")]
    pub ty: String,
    /// How many messages.
    pub messages: u64,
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
    /// The agent was not started with `--assist`.
    AssistOff,
    /// The assistant works on another ArchitectTree server than the
    /// page's.
    WrongServer,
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
