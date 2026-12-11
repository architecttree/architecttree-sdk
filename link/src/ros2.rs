//! The real ROS 2 side: one DDS participant with rustorb-dds, one node
//! `/architecttree_link`, types from `.msg` files found on the machine and
//! from the model.

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant, SystemTime};

use rustorb_cdr::{ByteOrder, Encoding};
use rustorb_dds::DynamicData;
use rustorb_dds::rpc::{Requester, RpcConfig};
use rustorb_dds_ros2::library::{BaseType, EMPTY_MESSAGE_MEMBER};
use rustorb_dds_ros2::msg::ArraySpec;
use rustorb_dds_ros2::{
    Error as RosError, MessageType, Node, QosProfile, RosParticipant, RosPublisher, ServiceType,
    TypeLibrary, UserData,
};
use serde_json::Value as Json;
use tokio::sync::{mpsc, watch};

use crate::backend::{LARGE_TYPES, LinkError, Received, Ros2, Subscription, decode_json};
use crate::graph::to_protocol;
use crate::json::{from_json, size_of, to_json};
use crate::protocol::{ErrorCode, Ros2Graph};
use crate::record::{Format, Schema, split_definitions};

/// The name of the agent's node.
pub const NODE_NAME: &str = "architecttree_link";
/// How often the graph is looked at for changes.
const GRAPH_POLL: Duration = Duration::from_millis(200);
/// Samples a subscription holds while the browser is slow; more are
/// dropped.
const BACKLOG: usize = 1024;

/// A reader takes what any writer sends: best effort, volatile.
const READ_QOS: QosProfile = QosProfile {
    reliable: false,
    transient_local: false,
    depth: Some(10),
};

type DynRequester = Requester<DynamicData, DynamicData>;
/// The requesters made, by service and type.
type Requesters = HashMap<(String, String), (ServiceType, Arc<DynRequester>)>;

/// ROS 2 through rustorb-dds.
pub struct DdsRos2 {
    ros: RosParticipant,
    node: Node,
    types: RwLock<TypeLibrary>,
    publishers: Mutex<HashMap<(String, String), RosPublisher>>,
    requesters: Mutex<Requesters>,
    changes: Arc<watch::Sender<u64>>,
    stop: Arc<AtomicBool>,
}

impl std::fmt::Debug for DdsRos2 {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DdsRos2").finish_non_exhaustive()
    }
}

fn backend(e: impl std::fmt::Display) -> LinkError {
    LinkError::new(ErrorCode::Backend, e.to_string())
}

fn ros_error(e: RosError) -> LinkError {
    match e {
        RosError::NotFound(m) => LinkError::new(
            ErrorCode::TypeNotFound,
            format!(
                "{m}. Source a ROS 2 installation (AMENT_PREFIX_PATH), give --msg-dir, \
                 or import the .msg files into the model"
            ),
        ),
        RosError::Name(m) | RosError::Value(m) | RosError::Parse(m) => {
            LinkError::new(ErrorCode::BadRequest, m)
        }
        e => backend(e),
    }
}

impl DdsRos2 {
    /// Joins DDS domain `domain`; types are looked for in `msg_dirs`, then
    /// `AMENT_PREFIX_PATH`.
    pub fn new(domain: u32, msg_dirs: &[PathBuf]) -> anyhow::Result<DdsRos2> {
        let ros = RosParticipant::new(domain)?;
        let node = ros.create_node("/", NODE_NAME)?;
        let (changes, _) = watch::channel(0);
        let changes = Arc::new(changes);
        let stop = Arc::new(AtomicBool::new(false));
        {
            let condition = ros.graph_condition();
            let changes = changes.clone();
            let stop = stop.clone();
            std::thread::Builder::new()
                .name("graph".into())
                .spawn(move || {
                    while !stop.load(Ordering::Relaxed) {
                        if condition.trigger_value() {
                            condition.set_trigger_value(false);
                            changes.send_modify(|n| *n += 1);
                        }
                        std::thread::sleep(GRAPH_POLL);
                    }
                })?;
        }
        Ok(DdsRos2 {
            ros,
            node,
            types: RwLock::new(TypeLibrary::with_dirs(msg_dirs)),
            publishers: Mutex::new(HashMap::new()),
            requesters: Mutex::new(HashMap::new()),
            changes,
            stop,
        })
    }

    fn message(&self, ty: &str) -> Result<MessageType, LinkError> {
        self.types
            .read()
            .expect("not poisoned")
            .message(ty)
            .map_err(ros_error)
    }

    /// The type of `topic` in the running system: its publishers' first,
    /// else its subscriptions'.
    fn topic_type(&self, topic: &str, ty: Option<&str>) -> Result<String, LinkError> {
        if let Some(t) = ty {
            return Ok(t.to_string());
        }
        let g = self.ros.graph().map_err(ros_error)?;
        g.publishers(topic)
            .into_iter()
            .chain(g.subscriptions(topic))
            .find(|e| !e.local)
            .map(|e| e.ros_type())
            .ok_or_else(|| {
                LinkError::new(
                    ErrorCode::NotFound,
                    format!("nothing runs on {topic}: give its type"),
                )
            })
    }

    fn requester(
        &self,
        service: &str,
        ty: Option<&str>,
        until: Instant,
    ) -> Result<(ServiceType, Arc<DynRequester>), LinkError> {
        let ty = match ty {
            Some(t) => t.to_string(),
            // Discovery may not have told of the server yet.
            None => loop {
                let g = self.ros.graph().map_err(ros_error)?;
                if let Some(e) = g
                    .services(service)
                    .into_iter()
                    .chain(g.clients(service))
                    .find(|e| !e.local)
                {
                    break e.ros_type();
                }
                if Instant::now() >= until {
                    return Err(LinkError::new(
                        ErrorCode::NotFound,
                        format!("no server of {service}: give its type"),
                    ));
                }
                std::thread::sleep(GRAPH_POLL);
            },
        };
        let key = (service.to_string(), ty.clone());
        let mut requesters = self.requesters.lock().expect("not poisoned");
        if let Some((st, r)) = requesters.get(&key) {
            return Ok((st.clone(), r.clone()));
        }
        let st = self
            .types
            .read()
            .expect("not poisoned")
            .service(&ty)
            .map_err(ros_error)?;
        let (rq, rr) = self.node.service_topics(service).map_err(ros_error)?;
        let p = self.ros.participant();
        let request = p
            .create_dynamic_topic(&rq, st.request().dynamic_type())
            .map_err(backend)?;
        let reply = p
            .create_dynamic_topic(&rr, st.response().dynamic_type())
            .map_err(backend)?;
        let mut config = RpcConfig::with_topics(&rq, &rr);
        let hash = |m: &MessageType| {
            let mut u = UserData::new();
            u.set_type_hash(&m.type_hash());
            u.to_bytes()
        };
        config.writer_qos = QosProfile::SERVICES_DEFAULT.writer_qos(hash(st.request()));
        config.reader_qos = QosProfile::SERVICES_DEFAULT.reader_qos(hash(st.response()));
        let r = Arc::new(Requester::with_topics(p, &request, &reply, &config).map_err(backend)?);
        requesters.insert(key, (st.clone(), r.clone()));
        Ok((st, r))
    }
}

impl Drop for DdsRos2 {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

impl Ros2 for DdsRos2 {
    fn graph(&self) -> Result<Ros2Graph, LinkError> {
        Ok(to_protocol(&self.ros.graph().map_err(ros_error)?))
    }

    fn graph_changes(&self) -> watch::Receiver<u64> {
        self.changes.subscribe()
    }

    fn add_types(&self, definitions: &BTreeMap<String, String>) -> Result<(), LinkError> {
        let mut types = self.types.write().expect("not poisoned");
        for (name, text) in definitions {
            types.add_text(name, text).map_err(ros_error)?;
        }
        Ok(())
    }

    fn format(&self, ty: &str) -> Result<Format, LinkError> {
        let mt = self.message(ty)?;
        Ok(Format {
            message_encoding: "cdr".into(),
            schema: Some(Schema {
                name: ty.to_string(),
                encoding: "ros2msg".into(),
                data: definition(&mt).into_bytes(),
            }),
        })
    }

    fn encode(&self, ty: &str, value: &Json) -> Result<Vec<u8>, LinkError> {
        let mt = self.message(ty)?;
        let v = from_json(value, &mt)?;
        let d = mt.to_data(&v).map_err(ros_error)?;
        // ROS 2 writes plain CDR (XCDR1), little endian.
        d.to_payload(Encoding::Xcdr1, ByteOrder::Little)
            .map_err(backend)
    }

    fn decode(
        &self,
        ty: &str,
        encoding: &str,
        schema: Option<&Schema>,
        data: &[u8],
    ) -> Result<Json, LinkError> {
        if encoding != "cdr" {
            return decode_json(encoding, data);
        }
        let mt = match (self.message(ty), schema) {
            (Ok(mt), _) => mt,
            (Err(e), Some(s)) if e.code == ErrorCode::TypeNotFound && s.encoding == "ros2msg" => {
                let text = String::from_utf8_lossy(&s.data);
                self.add_types(&split_definitions(ty, &text))?;
                self.message(ty)?
            }
            (Err(e), _) => return Err(e),
        };
        let d = DynamicData::from_payload(mt.dynamic_type(), data).map_err(|e| {
            LinkError::new(ErrorCode::BadRequest, format!("a bad {ty} message: {e}"))
        })?;
        let v = mt.from_data(&d).map_err(ros_error)?;
        Ok(to_json(&v))
    }

    fn subscribe(
        &self,
        topic: &str,
        ty: Option<&str>,
        summary: Option<bool>,
    ) -> Result<Subscription, LinkError> {
        let ty = self.topic_type(topic, ty)?;
        let mt = self.message(&ty)?;
        let summary = summary.unwrap_or(LARGE_TYPES.contains(&ty.as_str()));
        let sub = self
            .node
            .create_subscription(topic, &mt, &READ_QOS, &UserData::new())
            .map_err(ros_error)?;
        let (tx, rx) = mpsc::channel(BACKLOG);
        sub.reader().on_data_available(move |r| {
            for s in r.take() {
                let Some(d) = s.data else { continue };
                let Ok(v) = mt.from_data(&d) else { continue };
                let _ = tx.try_send(Received {
                    at: SystemTime::now(),
                    size: size_of(&v),
                    value: (!summary).then(|| to_json(&v)),
                });
            }
        });
        Ok(Subscription {
            ty,
            samples: rx,
            guard: Box::new(sub),
        })
    }

    fn publish(&self, topic: &str, ty: Option<&str>, value: &Json) -> Result<(), LinkError> {
        let ty = self.topic_type(topic, ty)?;
        let key = (topic.to_string(), ty.clone());
        let mut publishers = self.publishers.lock().expect("not poisoned");
        if !publishers.contains_key(&key) {
            let mt = self.message(&ty)?;
            let p = self
                .node
                .create_publisher(topic, &mt, &QosProfile::DEFAULT, &UserData::new())
                .map_err(ros_error)?;
            publishers.insert(key.clone(), p);
        }
        let p = &publishers[&key];
        let v = from_json(value, p.message_type())?;
        p.publish(&v).map_err(ros_error)
    }

    fn call(
        &self,
        service: &str,
        ty: Option<&str>,
        request: &Json,
        timeout: Duration,
    ) -> Result<Json, LinkError> {
        let until = Instant::now() + timeout;
        let (st, requester) = self.requester(service, ty, until)?;
        let v = from_json(request, st.request())?;
        let data = st.request().to_data(&v).map_err(ros_error)?;
        if !requester.wait_for_service(until.saturating_duration_since(Instant::now())) {
            return Err(LinkError::new(
                ErrorCode::NotFound,
                format!("no server of {service} answered"),
            ));
        }
        let left = until.saturating_duration_since(Instant::now());
        let reply = requester.request(&data, left).map_err(|e| match e {
            rustorb_dds::Error::Timeout => LinkError::new(
                ErrorCode::Timeout,
                format!("{service} did not reply in {timeout:?}"),
            ),
            e => backend(e),
        })?;
        let v = st.response().from_data(&reply).map_err(ros_error)?;
        Ok(to_json(&v))
    }
}

/// The `ros2msg` definition of a message type, as rosbag2 records it: its
/// fields, then each message type it uses after a line of `=` and
/// `MSG: pkg/Name`. Constants are left out: reading needs only fields.
pub fn definition(mt: &MessageType) -> String {
    fn fields(mt: &MessageType, used: &mut Vec<MessageType>) -> String {
        let mut out = String::new();
        for f in mt.fields() {
            if f.name == EMPTY_MESSAGE_MEMBER {
                continue;
            }
            let base = match &f.ty.base {
                BaseType::Primitive(p) => p.name().to_string(),
                BaseType::String { wide, bound } => format!(
                    "{}{}",
                    if *wide { "wstring" } else { "string" },
                    bound.map(|b| format!("<={b}")).unwrap_or_default()
                ),
                BaseType::Message(m) => {
                    if !used.iter().any(|u| u.name() == m.name()) {
                        used.push(m.clone());
                    }
                    format!("{}/{}", m.name().package, m.name().name)
                }
            };
            let array = match f.ty.array {
                ArraySpec::None => String::new(),
                ArraySpec::Fixed(n) => format!("[{n}]"),
                ArraySpec::Bounded(n) => format!("[<={n}]"),
                ArraySpec::Unbounded => "[]".into(),
            };
            out.push_str(&format!("{base}{array} {}\n", f.name));
        }
        out
    }
    let mut used = Vec::new();
    let mut out = fields(mt, &mut used);
    let mut i = 0;
    while i < used.len() {
        let m = used[i].clone();
        out.push_str(&"=".repeat(80));
        out.push_str(&format!("\nMSG: {}/{}\n", m.name().package, m.name().name));
        out.push_str(&fields(&m, &mut used));
        i += 1;
    }
    out
}
