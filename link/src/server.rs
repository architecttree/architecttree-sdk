//! The WebSocket on 127.0.0.1: checks who connects, then answers the
//! browser's messages one connection at a time.

use std::collections::HashMap;
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime};

use axum::Router;
use axum::extract::State;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use futures_util::{SinkExt as _, StreamExt as _};
use serde_json::Value as Json;
use tokio::net::TcpListener;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

use crate::assist::conversation::{Context, Events, Step};
use crate::assist::panel::{Assistant, Request, same_site};
use crate::auth::{Pairing, TokenStore, host_allowed, origin_allowed};
use crate::backend::{
    LARGE_TYPES, LinkError, READ_ONLY_SERVICES, Received, Ros2, Rtm, Subscription, decode_json,
};
use crate::params;
use crate::protocol::{
    AgentMessage, AssistInfo, ClientMessage, Endpoint, ErrorCode, PROTOCOL, ROS2_SERVICE,
    ROS2_TOPIC, RTM_PORT, RecordedChannel, RtmGraph, Summary,
};
use crate::record::{self, Channel, Format, Recorder, Stats};

/// Samples per second when the browser does not say.
pub const DEFAULT_MAX_RATE: f64 = 10.0;
/// Seconds to wait for a service when the browser does not say.
pub const DEFAULT_TIMEOUT: f64 = 5.0;
/// The longest wait for a service.
pub const MAX_TIMEOUT: f64 = 60.0;
/// How long the graph is let settle before it is sent again.
const GRAPH_SETTLE: Duration = Duration::from_millis(300);
/// How often the OpenRTM-aist components are looked at again (CORBA does
/// not tell when they change).
const RTM_POLL: Duration = Duration::from_secs(2);

/// Shows a new pairing code (origin, code).
pub type ShowCode = Box<dyn Fn(&str, &str) + Send + Sync>;

/// How the agent was started.
#[derive(Clone, Debug)]
pub struct Settings {
    /// The port it listens on (127.0.0.1).
    pub port: u16,
    /// The origins that may connect.
    pub origins: Vec<String>,
    /// Whether everything may be written.
    pub allow_write: bool,
    /// Topics and services that may be written anyway.
    pub write_topics: Vec<String>,
    /// The folder of recordings.
    pub record_dir: PathBuf,
}

/// The agent: its settings, its middleware and who is paired.
pub struct Agent {
    /// The settings.
    pub settings: Settings,
    /// ROS 2.
    pub ros2: Arc<dyn Ros2>,
    /// OpenRTM-aist, when the agent was given a naming service.
    pub rtm: Option<Arc<dyn Rtm>>,
    /// The pairing code in force.
    pub pairing: Pairing,
    /// The tokens given.
    pub tokens: TokenStore,
    /// Shows a new pairing code (origin, code) in the terminal.
    pub show_code: ShowCode,
    /// The assistant of the editor's AI panel, when started with
    /// `--assist`.
    pub assist: Option<Arc<Assistant>>,
}

impl std::fmt::Debug for Agent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Agent")
            .field("settings", &self.settings)
            .finish_non_exhaustive()
    }
}

impl Settings {
    /// Whether the browser may publish to or call `name` (a topic, a
    /// service or, for parameters, a node).
    pub fn may_write(&self, name: &str) -> bool {
        self.allow_write || self.write_topics.iter().any(|t| t == name)
    }
}

/// The agent's HTTP routes: the WebSocket at `/`.
pub fn router(agent: Arc<Agent>) -> Router {
    Router::new().route("/", get(connect)).with_state(agent)
}

async fn connect(
    State(agent): State<Arc<Agent>>,
    headers: HeaderMap,
    upgrade: WebSocketUpgrade,
) -> Response {
    let text = |h| {
        headers
            .get(h)
            .and_then(|v: &header::HeaderValue| v.to_str().ok())
            .unwrap_or("")
    };
    let origin = text(header::ORIGIN).to_string();
    if !host_allowed(text(header::HOST), agent.settings.port) {
        return (StatusCode::FORBIDDEN, "architecttree-link: not this host\n").into_response();
    }
    if !origin_allowed(&agent.settings.origins, &origin) {
        return (
            StatusCode::FORBIDDEN,
            "architecttree-link: this origin may not connect (add it with --origin)\n",
        )
            .into_response();
    }
    let origin = origin.strip_suffix('/').unwrap_or(&origin).to_string();
    upgrade.on_upgrade(move |socket| run(agent, origin, socket))
}

/// One connection.
struct Session {
    agent: Arc<Agent>,
    origin: String,
    out: mpsc::Sender<AgentMessage>,
    authorized: bool,
    subscriptions: HashMap<u64, JoinHandle<()>>,
    recordings: HashMap<u64, Recording>,
    graph_watch: Option<JoinHandle<()>>,
    /// The conversations going on, by id: set to stop them.
    assists: HashMap<u64, Arc<AtomicBool>>,
}

/// The longest tool result shown in the AI panel, in characters.
const STEP_RESULT_CHARS: usize = 4000;

/// Sends what a conversation tells to the browser.
struct Forward {
    id: u64,
    out: mpsc::Sender<AgentMessage>,
    stop: Arc<AtomicBool>,
}

impl Events for Forward {
    fn delta(&mut self, text: &str) {
        let _ = self.out.blocking_send(AgentMessage::AssistDelta {
            id: self.id,
            text: text.to_string(),
        });
    }

    fn step(&mut self, step: &Step) {
        let mut result: String = step.result.chars().take(STEP_RESULT_CHARS).collect();
        if result.len() < step.result.len() {
            result.push('…');
        }
        let _ = self.out.blocking_send(AgentMessage::AssistStep {
            id: self.id,
            tool: step.tool.clone(),
            arguments: step.arguments.clone(),
            result,
            is_error: step.is_error,
        });
    }

    fn cancelled(&self) -> bool {
        // The browser went: nobody reads the answer.
        self.stop.load(Ordering::Relaxed) || self.out.is_closed()
    }
}

/// A recording going on: a task per endpoint hands the messages to a
/// thread writing the file.
struct Recording {
    file: String,
    feeders: Vec<JoinHandle<()>>,
    writer: std::thread::JoinHandle<Result<Stats, LinkError>>,
}

impl Recording {
    /// Stops taking messages and ends the file.
    async fn finish(self) -> Result<Stats, LinkError> {
        for f in &self.feeders {
            f.abort();
        }
        for f in self.feeders {
            let _ = f.await;
        }
        let writer = self.writer;
        tokio::task::spawn_blocking(move || writer.join())
            .await
            .map_err(|e| LinkError::new(ErrorCode::Backend, e.to_string()))?
            .map_err(|_| LinkError::new(ErrorCode::Backend, "the recording's writer failed"))?
    }
}

async fn run(agent: Arc<Agent>, origin: String, socket: WebSocket) {
    let (mut sink, mut stream) = socket.split();
    let (out, mut queue) = mpsc::channel::<AgentMessage>(256);
    let writer = tokio::spawn(async move {
        while let Some(m) = queue.recv().await {
            let text = serde_json::to_string(&m).expect("serializable");
            if sink.send(Message::Text(text.into())).await.is_err() {
                break;
            }
        }
    });
    let mut s = Session {
        agent,
        origin,
        out,
        authorized: false,
        subscriptions: HashMap::new(),
        recordings: HashMap::new(),
        graph_watch: None,
        assists: HashMap::new(),
    };
    while let Some(Ok(m)) = stream.next().await {
        match m {
            Message::Text(t) => s.handle(t.as_str()).await,
            Message::Close(_) => break,
            _ => {}
        }
    }
    for (_, task) in s.subscriptions.drain() {
        task.abort();
    }
    for (_, r) in s.recordings.drain() {
        if let Err(e) = r.finish().await {
            eprintln!("architecttree-link: {e}");
        }
    }
    if let Some(t) = s.graph_watch.take() {
        t.abort();
    }
    for (_, stop) in s.assists.drain() {
        stop.store(true, Ordering::Relaxed);
    }
    drop(s);
    let _ = writer.await;
}

/// Runs `f` on the blocking pool: the middleware's calls may wait.
async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> Result<T, LinkError> + Send + 'static,
) -> Result<T, LinkError> {
    tokio::task::spawn_blocking(f)
        .await
        .unwrap_or_else(|e| Err(LinkError::new(ErrorCode::Backend, e.to_string())))
}

impl Session {
    async fn send(&self, m: AgentMessage) {
        let _ = self.out.send(m).await;
    }

    async fn fail(&self, id: Option<u64>, e: LinkError) {
        self.send(AgentMessage::error(id, e.code, e.message)).await;
    }

    async fn handle(&mut self, text: &str) {
        let raw: Json = match serde_json::from_str(text) {
            Ok(v) => v,
            Err(e) => {
                return self
                    .send(AgentMessage::error(
                        None,
                        ErrorCode::BadRequest,
                        format!("not JSON: {e}"),
                    ))
                    .await;
            }
        };
        let id = raw.get("id").and_then(Json::as_u64);
        let m: ClientMessage = match serde_json::from_value(raw) {
            Ok(m) => m,
            Err(e) => {
                return self
                    .send(AgentMessage::error(
                        id,
                        ErrorCode::BadRequest,
                        e.to_string(),
                    ))
                    .await;
            }
        };
        match m {
            ClientMessage::Hello { protocol, token } => self.hello(protocol, token).await,
            ClientMessage::Pair { code } => self.pair(&code).await,
            _ if !self.authorized => {
                self.send(AgentMessage::error(
                    id,
                    ErrorCode::Unauthorized,
                    "send hello with a token first (pair to get one)",
                ))
                .await
            }
            ClientMessage::Graph {} => self.graph().await,
            ClientMessage::Types { definitions } => {
                if let Err(e) = self.agent.ros2.add_types(&definitions) {
                    self.fail(None, e).await;
                }
            }
            ClientMessage::Subscribe {
                id,
                endpoint,
                max_rate,
                summary,
            } => self.subscribe(id, endpoint, max_rate, summary).await,
            ClientMessage::Unsubscribe { id } => {
                if let Some(t) = self.subscriptions.remove(&id) {
                    t.abort();
                }
            }
            ClientMessage::Publish {
                id,
                endpoint,
                value,
            } => self.publish(id, endpoint, value).await,
            ClientMessage::Call {
                id,
                endpoint,
                request,
                timeout,
            } => self.call(id, endpoint, request, timeout).await,
            ClientMessage::Param { id, node, get, set } => self.param(id, node, get, set).await,
            ClientMessage::Record {
                id,
                endpoints,
                name,
            } => self.record(id, endpoints, name).await,
            ClientMessage::RecordStop { id } => self.record_stop(id).await,
            ClientMessage::Recordings { id } => {
                let dir = self.agent.settings.record_dir.clone();
                let files = tokio::task::spawn_blocking(move || record::list(&dir))
                    .await
                    .unwrap_or_default();
                self.send(AgentMessage::RecordingList { id, files }).await
            }
            ClientMessage::Replay {
                id,
                file,
                endpoints,
                from,
                to,
                speed,
                summary,
            } => {
                self.replay(id, file, endpoints, from, to, speed, summary)
                    .await
            }
            ClientMessage::AssistStart {
                id,
                text,
                context,
                branch,
            } => {
                self.assist(id, text, context, branch.unwrap_or(false))
                    .await
            }
            ClientMessage::AssistStop { id } => {
                if let Some(stop) = self.assists.remove(&id) {
                    stop.store(true, Ordering::Relaxed);
                }
            }
        }
    }

    /// Starts a conversation of the AI panel on a thread of its own.
    async fn assist(&mut self, id: u64, text: String, context: Context, branch: bool) {
        let Some(assistant) = self.agent.assist.clone() else {
            return self
                .send(AgentMessage::error(
                    Some(id),
                    ErrorCode::AssistOff,
                    "the agent was not started with --assist",
                ))
                .await;
        };
        if !same_site(&self.origin, &assistant.server) {
            return self
                .send(AgentMessage::error(
                    Some(id),
                    ErrorCode::WrongServer,
                    format!(
                        "the assistant works on {}; start the agent with --server {} to use it from this page",
                        assistant.server, self.origin
                    ),
                ))
                .await;
        }
        let stop = Arc::new(AtomicBool::new(false));
        self.assists.retain(|_, s| !s.load(Ordering::Relaxed));
        self.assists.insert(id, stop.clone());
        let out = self.out.clone();
        std::thread::spawn(move || {
            let mut events = Forward {
                id,
                out: out.clone(),
                stop,
            };
            let request = Request {
                text,
                context,
                branch,
            };
            let m = match assistant.answer(&request, &mut events) {
                Ok(o) => AgentMessage::AssistDone {
                    id,
                    answer: o.transcript.answer,
                    stopped: o.transcript.stopped,
                    branch: o.branch,
                    proposal: o.proposal,
                },
                Err(e) => AgentMessage::error(Some(id), ErrorCode::Backend, format!("{e:#}")),
            };
            let _ = out.blocking_send(m);
        });
    }

    async fn hello(&mut self, protocol: u32, token: Option<String>) {
        if self.authorized {
            return self
                .send(AgentMessage::error(
                    None,
                    ErrorCode::BadRequest,
                    "hello was sent already",
                ))
                .await;
        }
        if protocol != PROTOCOL {
            return self
                .send(AgentMessage::error(
                    None,
                    ErrorCode::ProtocolUnsupported,
                    format!("this agent speaks architecttree-link/{PROTOCOL}; update the agent or the page"),
                ))
                .await;
        }
        if token.is_some_and(|t| self.agent.tokens.verify(&t, &self.origin)) {
            self.authorized = true;
            let s = &self.agent.settings;
            return self
                .send(AgentMessage::Hello {
                    agent: env!("CARGO_PKG_VERSION").to_string(),
                    protocol: PROTOCOL,
                    backends: if self.agent.rtm.is_some() {
                        vec!["ros2".to_string(), "openrtm".to_string()]
                    } else {
                        vec!["ros2".to_string()]
                    },
                    write: s.allow_write || !s.write_topics.is_empty(),
                    write_topics: if s.allow_write {
                        Vec::new()
                    } else {
                        s.write_topics.clone()
                    },
                    assist: self.agent.assist.as_ref().map(|a| {
                        let (model, server) = a.describe();
                        AssistInfo { model, server }
                    }),
                })
                .await;
        }
        let (code, new) = self.agent.pairing.code(&self.origin, Instant::now());
        if new {
            (self.agent.show_code)(&self.origin, &code);
        }
        self.send(AgentMessage::PairRequired {}).await;
    }

    async fn pair(&mut self, code: &str) {
        if self.authorized {
            return self
                .send(AgentMessage::error(
                    None,
                    ErrorCode::BadRequest,
                    "paired already",
                ))
                .await;
        }
        if !self.agent.pairing.check(&self.origin, code, Instant::now()) {
            return self
                .send(AgentMessage::error(
                    None,
                    ErrorCode::PairingFailed,
                    "wrong or expired code: send hello again for a new one",
                ))
                .await;
        }
        match self.agent.tokens.issue(&self.origin, SystemTime::now()) {
            Ok(token) => self.send(AgentMessage::Paired { token }).await,
            Err(e) => {
                self.send(AgentMessage::error(None, ErrorCode::Backend, e.to_string()))
                    .await
            }
        }
    }

    async fn graph(&mut self) {
        let ros2 = self.agent.ros2.clone();
        let ros2 = match blocking(move || ros2.graph()).await {
            Ok(g) => g,
            Err(e) => return self.fail(None, e).await,
        };
        let (openrtm, failed) = rtm_graph(&self.agent.rtm).await;
        if let Some(e) = failed {
            self.fail(None, e).await;
        }
        let mut last_rtm = openrtm.clone();
        self.send(AgentMessage::Graph { ros2, openrtm }).await;
        if self.graph_watch.is_none() {
            let ros2 = self.agent.ros2.clone();
            let rtm = self.agent.rtm.clone();
            let out = self.out.clone();
            let mut changes = ros2.graph_changes();
            changes.borrow_and_update();
            self.graph_watch = Some(tokio::spawn(async move {
                let mut poll = tokio::time::interval(RTM_POLL);
                poll.tick().await;
                loop {
                    let ros2_changed = tokio::select! {
                        r = changes.changed() => {
                            if r.is_err() {
                                break;
                            }
                            tokio::time::sleep(GRAPH_SETTLE).await;
                            changes.borrow_and_update();
                            true
                        }
                        _ = poll.tick(), if rtm.is_some() => false,
                    };
                    let (openrtm, _) = rtm_graph(&rtm).await;
                    if !ros2_changed && openrtm == last_rtm {
                        continue;
                    }
                    last_rtm = openrtm.clone();
                    let r = ros2.clone();
                    let m = match blocking(move || r.graph()).await {
                        Ok(ros2) => AgentMessage::Graph { ros2, openrtm },
                        Err(e) => AgentMessage::error(None, e.code, e.message),
                    };
                    if out.send(m).await.is_err() {
                        break;
                    }
                }
            }));
        }
    }

    fn rtm(&self, id: Option<u64>) -> Result<Arc<dyn Rtm>, AgentMessage> {
        self.agent.rtm.clone().ok_or_else(|| {
            AgentMessage::error(
                id,
                ErrorCode::UnsupportedEndpoint,
                "OpenRTM-aist is off: start the agent with --naming host:port",
            )
        })
    }

    fn check_kind(id: Option<u64>, endpoint: &Endpoint, kind: &str) -> Result<(), AgentMessage> {
        if endpoint.kind == kind {
            Ok(())
        } else {
            Err(AgentMessage::error(
                id,
                ErrorCode::UnsupportedEndpoint,
                format!("{} here: this needs a {kind}", endpoint.kind),
            ))
        }
    }

    fn check_write(&self, id: Option<u64>, name: &str) -> Result<(), AgentMessage> {
        if self.agent.settings.may_write(name) {
            Ok(())
        } else {
            Err(AgentMessage::error(
                id,
                ErrorCode::WriteNotAllowed,
                format!(
                    "the agent is read-only for {name}: start it with --allow-write or --write-topic {name}"
                ),
            ))
        }
    }

    async fn subscribe(
        &mut self,
        id: u64,
        endpoint: Endpoint,
        max_rate: Option<f64>,
        summary: Option<bool>,
    ) {
        let rtm = if endpoint.kind == RTM_PORT {
            match self.rtm(Some(id)) {
                Ok(r) => Some(r),
                Err(m) => return self.send(m).await,
            }
        } else {
            if let Err(m) = Self::check_kind(Some(id), &endpoint, ROS2_TOPIC) {
                return self.send(m).await;
            }
            None
        };
        if self
            .subscriptions
            .get(&id)
            .is_some_and(|t| !t.is_finished())
        {
            return self
                .send(AgentMessage::error(
                    Some(id),
                    ErrorCode::BadRequest,
                    format!("subscription {id} exists"),
                ))
                .await;
        }
        let max_rate = max_rate.unwrap_or(DEFAULT_MAX_RATE);
        if !max_rate.is_finite() || max_rate < 0.0 {
            return self
                .send(AgentMessage::error(
                    Some(id),
                    ErrorCode::BadRequest,
                    "maxRate is 0 or more",
                ))
                .await;
        }
        let ros2 = self.agent.ros2.clone();
        let sub = match blocking(move || match rtm {
            Some(rtm) => rtm.subscribe(&endpoint.name, summary),
            None => ros2.subscribe(&endpoint.name, endpoint.ty.as_deref(), summary),
        })
        .await
        {
            Ok(s) => s,
            Err(e) => return self.fail(Some(id), e).await,
        };
        self.send(AgentMessage::Subscribed {
            id,
            ty: sub.ty.clone(),
        })
        .await;
        self.subscriptions.insert(
            id,
            tokio::spawn(forward(id, sub, max_rate, self.out.clone())),
        );
    }

    async fn publish(&mut self, id: Option<u64>, endpoint: Endpoint, value: Json) {
        let rtm = if endpoint.kind == RTM_PORT {
            match self.rtm(id) {
                Ok(r) => Some(r),
                Err(m) => return self.send(m).await,
            }
        } else {
            None
        };
        let kind = if rtm.is_some() { RTM_PORT } else { ROS2_TOPIC };
        if let Err(m) =
            Self::check_kind(id, &endpoint, kind).and_then(|_| self.check_write(id, &endpoint.name))
        {
            return self.send(m).await;
        }
        let ros2 = self.agent.ros2.clone();
        match blocking(move || match rtm {
            Some(rtm) => rtm.publish(&endpoint.name, &value),
            None => ros2.publish(&endpoint.name, endpoint.ty.as_deref(), &value),
        })
        .await
        {
            Ok(()) => {
                if let Some(id) = id {
                    self.send(AgentMessage::Published { id }).await;
                }
            }
            Err(e) => self.fail(id, e).await,
        }
    }

    async fn call(&mut self, id: u64, endpoint: Endpoint, request: Json, timeout: Option<f64>) {
        let reads = endpoint
            .ty
            .as_deref()
            .is_some_and(|t| READ_ONLY_SERVICES.contains(&t));
        if let Err(m) = Self::check_kind(Some(id), &endpoint, ROS2_SERVICE).and_then(|_| {
            if reads {
                Ok(())
            } else {
                self.check_write(Some(id), &endpoint.name)
            }
        }) {
            return self.send(m).await;
        }
        let timeout = timeout.unwrap_or(DEFAULT_TIMEOUT);
        if timeout.is_nan() || timeout <= 0.0 {
            return self
                .send(AgentMessage::error(
                    Some(id),
                    ErrorCode::BadRequest,
                    "timeout is more than 0",
                ))
                .await;
        }
        let timeout = Duration::from_secs_f64(timeout.min(MAX_TIMEOUT));
        let request = if request.is_null() {
            Json::Object(Default::default())
        } else {
            request
        };
        let ros2 = self.agent.ros2.clone();
        let out = self.out.clone();
        // Replies may take long: the connection goes on meanwhile.
        tokio::spawn(async move {
            let m = match blocking(move || {
                ros2.call(&endpoint.name, endpoint.ty.as_deref(), &request, timeout)
            })
            .await
            {
                Ok(response) => AgentMessage::Reply { id, response },
                Err(e) => AgentMessage::error(Some(id), e.code, e.message),
            };
            let _ = out.send(m).await;
        });
    }

    async fn param(
        &mut self,
        id: u64,
        node: String,
        get: Option<Vec<String>>,
        set: Option<std::collections::BTreeMap<String, Json>>,
    ) {
        if node.ends_with(".rtc") {
            return self.configuration(id, node, get, set).await;
        }
        let (service, ty, request, names) = match (get, set) {
            (Some(names), None) => (
                format!("{node}/get_parameters"),
                params::GET_TYPE,
                params::get_request(&names),
                names,
            ),
            (None, Some(values)) => {
                if let Err(m) = self.check_write(Some(id), &node) {
                    return self.send(m).await;
                }
                let request = match params::set_request(&values) {
                    Ok(r) => r,
                    Err(e) => return self.fail(Some(id), e).await,
                };
                (
                    format!("{node}/set_parameters"),
                    params::SET_TYPE,
                    request,
                    values.into_keys().collect(),
                )
            }
            _ => {
                return self
                    .send(AgentMessage::error(
                        Some(id),
                        ErrorCode::BadRequest,
                        "give either get or set",
                    ))
                    .await;
            }
        };
        let getting = ty == params::GET_TYPE;
        let ros2 = self.agent.ros2.clone();
        let out = self.out.clone();
        tokio::spawn(async move {
            let timeout = Duration::from_secs_f64(DEFAULT_TIMEOUT);
            let r = blocking(move || ros2.call(&service, Some(ty), &request, timeout)).await;
            let m = match r {
                Ok(response) if getting => match params::get_response(&names, &response) {
                    Ok(values) => AgentMessage::Params {
                        id,
                        values: Some(values),
                        results: None,
                    },
                    Err(e) => AgentMessage::error(Some(id), e.code, e.message),
                },
                Ok(response) => match params::set_response(&names, &response) {
                    Ok(results) => AgentMessage::Params {
                        id,
                        values: None,
                        results: Some(results),
                    },
                    Err(e) => AgentMessage::error(Some(id), e.code, e.message),
                },
                Err(e) => AgentMessage::error(Some(id), e.code, e.message),
            };
            let _ = out.send(m).await;
        });
    }
}

impl Session {
    fn in_use(&self, id: u64) -> bool {
        self.subscriptions
            .get(&id)
            .is_some_and(|t| !t.is_finished())
            || self.recordings.contains_key(&id)
    }

    async fn record(&mut self, id: u64, endpoints: Vec<Endpoint>, name: Option<String>) {
        if endpoints.is_empty() {
            return self
                .send(AgentMessage::error(
                    Some(id),
                    ErrorCode::BadRequest,
                    "name the topics and ports to record",
                ))
                .await;
        }
        if self.in_use(id) {
            return self
                .send(AgentMessage::error(
                    Some(id),
                    ErrorCode::BadRequest,
                    format!("{id} is in use"),
                ))
                .await;
        }
        // Subscribe to everything first: nothing is written when one fails.
        let mut subs = Vec::new();
        for e in &endpoints {
            let rtm = if e.kind == RTM_PORT {
                match self.rtm(Some(id)) {
                    Ok(r) => Some(r),
                    Err(m) => return self.send(m).await,
                }
            } else {
                if let Err(m) = Self::check_kind(Some(id), e, ROS2_TOPIC) {
                    return self.send(m).await;
                }
                None
            };
            let ros2 = self.agent.ros2.clone();
            let e = e.clone();
            let made = blocking(move || {
                let sub = match &rtm {
                    Some(rtm) => rtm.subscribe(&e.name, Some(false))?,
                    None => ros2.subscribe(&e.name, e.ty.as_deref(), Some(false))?,
                };
                let format = match rtm {
                    Some(_) => Format::json(),
                    None => ros2.format(&sub.ty)?,
                };
                Ok((e, sub, format))
            })
            .await;
            match made {
                Ok(s) => subs.push(s),
                Err(e) => return self.fail(Some(id), e).await,
            }
        }
        let dir = self.agent.settings.record_dir.clone();
        let file = record::file_name(name.as_deref(), SystemTime::now());
        let channels: Vec<Channel> = subs
            .iter()
            .map(|(e, sub, format)| Channel {
                kind: e.kind.clone(),
                name: e.name.clone(),
                ty: sub.ty.clone(),
                format: format.clone(),
            })
            .collect();
        let path = dir.join(&file);
        let recorder = match blocking(move || {
            std::fs::create_dir_all(&dir).map_err(|e| {
                LinkError::new(ErrorCode::Backend, format!("making {}: {e}", dir.display()))
            })?;
            Recorder::create(&path, channels)
        })
        .await
        {
            Ok(r) => r,
            Err(e) => return self.fail(Some(id), e).await,
        };
        let (tx, rx) = std::sync::mpsc::channel::<(usize, SystemTime, Vec<u8>)>();
        let writer = std::thread::spawn(move || {
            let mut recorder = recorder;
            let mut failed = None;
            while let Ok((channel, at, data)) = rx.recv() {
                if failed.is_none()
                    && let Err(e) = recorder.write(channel, at, &data)
                {
                    failed = Some(e);
                }
            }
            let stats = recorder.finish();
            match failed {
                Some(e) => Err(e),
                None => stats,
            }
        });
        let mut feeders = Vec::new();
        for (i, (e, mut sub, format)) in subs.into_iter().enumerate() {
            let tx = tx.clone();
            let ros2 = self.agent.ros2.clone();
            let ty = sub.ty.clone();
            let json = format.message_encoding == "json" || e.kind == RTM_PORT;
            feeders.push(tokio::spawn(async move {
                while let Some(r) = sub.samples.recv().await {
                    let Some(value) = r.value else { continue };
                    let data = if json {
                        serde_json::to_vec(&value).expect("serializable")
                    } else {
                        match ros2.encode(&ty, &value) {
                            Ok(d) => d,
                            Err(_) => continue,
                        }
                    };
                    if tx.send((i, r.at, data)).is_err() {
                        break;
                    }
                }
            }));
        }
        drop(tx);
        self.recordings.insert(
            id,
            Recording {
                file: file.clone(),
                feeders,
                writer,
            },
        );
        self.send(AgentMessage::Recording { id, file }).await;
    }

    async fn record_stop(&mut self, id: u64) {
        let Some(r) = self.recordings.remove(&id) else {
            return self
                .send(AgentMessage::error(
                    Some(id),
                    ErrorCode::NotFound,
                    format!("no recording {id}"),
                ))
                .await;
        };
        let file = r.file.clone();
        match r.finish().await {
            Ok(s) => {
                self.send(AgentMessage::Recorded {
                    id,
                    file,
                    messages: s.messages,
                    start: s.start,
                    end: s.end,
                })
                .await
            }
            Err(e) => self.fail(Some(id), e).await,
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn replay(
        &mut self,
        id: u64,
        file: String,
        endpoints: Option<Vec<String>>,
        from: Option<f64>,
        to: Option<f64>,
        speed: Option<f64>,
        summary: Option<bool>,
    ) {
        let speed = speed.unwrap_or(1.0);
        if !speed.is_finite() || speed < 0.0 {
            return self
                .send(AgentMessage::error(
                    Some(id),
                    ErrorCode::BadRequest,
                    "speed is 0 or more",
                ))
                .await;
        }
        if self.in_use(id) {
            return self
                .send(AgentMessage::error(
                    Some(id),
                    ErrorCode::BadRequest,
                    format!("{id} is in use"),
                ))
                .await;
        }
        let dir = self.agent.settings.record_dir.clone();
        let ros2 = self.agent.ros2.clone();
        let name = file.clone();
        let read = blocking(move || {
            let path = record::resolve(&dir, &name)?;
            let info = record::info(&path)?;
            let messages = record::messages(&path, endpoints.as_deref(), from, to)?;
            let mut out = Vec::with_capacity(messages.len());
            for m in messages {
                let large = summary.unwrap_or(LARGE_TYPES.contains(&m.ty.as_str()));
                let value = if large {
                    None
                } else if m.kind == ROS2_TOPIC {
                    Some(ros2.decode(&m.ty, &m.message_encoding, m.schema.as_ref(), &m.data)?)
                } else {
                    Some(decode_json(&m.message_encoding, &m.data)?)
                };
                out.push((
                    Endpoint {
                        kind: m.kind,
                        name: m.name,
                        ty: None,
                    },
                    Received {
                        at: SystemTime::UNIX_EPOCH + Duration::from_secs_f64(m.at.max(0.0)),
                        value,
                        size: m.data.len(),
                    },
                ));
            }
            Ok((info, out))
        })
        .await;
        let (info, messages) = match read {
            Ok(r) => r,
            Err(e) => return self.fail(Some(id), e).await,
        };
        self.send(AgentMessage::Replaying {
            id,
            file,
            start: info.start,
            end: info.end,
            channels: info
                .channels
                .into_iter()
                .map(|c| RecordedChannel {
                    kind: c.kind,
                    name: c.name,
                    ty: c.ty,
                    messages: c.messages,
                })
                .collect(),
        })
        .await;
        let out = self.out.clone();
        self.subscriptions.insert(
            id,
            tokio::spawn(async move {
                let first = messages.first().map(|(_, r)| r.at);
                let started = tokio::time::Instant::now();
                let mut meter = RateMeter::default();
                let mut sent = 0;
                for (endpoint, r) in messages {
                    if speed > 0.0
                        && let Some(first) = first
                    {
                        let after = r.at.duration_since(first).unwrap_or_default();
                        tokio::time::sleep_until(started + after.div_f64(speed)).await;
                    }
                    meter.record(Instant::now());
                    let mut m = sample(id, r, meter.rate(Instant::now()));
                    if let AgentMessage::Sample { endpoint: e, .. } = &mut m {
                        *e = Some(Box::new(endpoint));
                    }
                    if out.send(m).await.is_err() {
                        return;
                    }
                    sent += 1;
                }
                let _ = out
                    .send(AgentMessage::Replayed { id, messages: sent })
                    .await;
            }),
        );
    }

    /// `param` for an RT component: its active configuration set.
    async fn configuration(
        &mut self,
        id: u64,
        component: String,
        get: Option<Vec<String>>,
        set: Option<std::collections::BTreeMap<String, Json>>,
    ) {
        let rtm = match self.rtm(Some(id)) {
            Ok(r) => r,
            Err(m) => return self.send(m).await,
        };
        let m = match (get, set) {
            (Some(names), None) => match blocking(move || rtm.get_config(&component, &names)).await
            {
                Ok(values) => AgentMessage::Params {
                    id,
                    values: Some(values),
                    results: None,
                },
                Err(e) => AgentMessage::error(Some(id), e.code, e.message),
            },
            (None, Some(values)) => {
                if let Err(m) = self.check_write(Some(id), &component) {
                    return self.send(m).await;
                }
                match blocking(move || rtm.set_config(&component, &values)).await {
                    Ok(results) => AgentMessage::Params {
                        id,
                        values: None,
                        results: Some(results),
                    },
                    Err(e) => AgentMessage::error(Some(id), e.code, e.message),
                }
            }
            _ => AgentMessage::error(Some(id), ErrorCode::BadRequest, "give either get or set"),
        };
        self.send(m).await;
    }
}

/// The OpenRTM-aist side's graph, if the agent has one; an empty one
/// and the reason when the naming service cannot be read.
async fn rtm_graph(rtm: &Option<Arc<dyn Rtm>>) -> (Option<RtmGraph>, Option<LinkError>) {
    let Some(rtm) = rtm.clone() else {
        return (None, None);
    };
    match blocking(move || rtm.graph()).await {
        Ok(g) => (Some(g), None),
        Err(e) => (Some(RtmGraph::default()), Some(e)),
    }
}

/// Counts samples over the last second.
#[derive(Debug, Default)]
struct RateMeter {
    times: VecDeque<Instant>,
}

impl RateMeter {
    const WINDOW: Duration = Duration::from_secs(1);

    fn record(&mut self, now: Instant) {
        self.times.push_back(now);
        self.forget(now);
    }

    fn forget(&mut self, now: Instant) {
        while self
            .times
            .front()
            .is_some_and(|t| now.duration_since(*t) > Self::WINDOW)
        {
            self.times.pop_front();
        }
    }

    fn rate(&mut self, now: Instant) -> f64 {
        self.forget(now);
        self.times.len() as f64 / Self::WINDOW.as_secs_f64()
    }
}

fn sample(sub: u64, r: Received, rate: f64) -> AgentMessage {
    let t =
        r.at.duration_since(SystemTime::UNIX_EPOCH)
            .map(|d| d.as_secs_f64())
            .unwrap_or(0.0);
    let summary = r.value.is_none().then_some(Summary { size: r.size });
    AgentMessage::Sample {
        sub,
        t,
        value: r.value,
        rate,
        summary,
        endpoint: None,
    }
}

/// Sends the samples of `sub`, at most `max_rate` a second (0: all),
/// always the latest: one that comes while waiting replaces the one
/// waiting.
async fn forward(id: u64, mut sub: Subscription, max_rate: f64, out: mpsc::Sender<AgentMessage>) {
    let interval = (max_rate > 0.0).then(|| Duration::from_secs_f64(1.0 / max_rate));
    let mut meter = RateMeter::default();
    let mut waiting: Option<Received> = None;
    let mut next = tokio::time::Instant::now();
    loop {
        tokio::select! {
            r = sub.samples.recv() => {
                let Some(r) = r else { break };
                meter.record(Instant::now());
                if interval.is_some() {
                    waiting = Some(r);
                } else if out.send(sample(id, r, meter.rate(Instant::now()))).await.is_err() {
                    break;
                }
            }
            _ = tokio::time::sleep_until(next), if waiting.is_some() => {
                let r = waiting.take().expect("waiting");
                if out.send(sample(id, r, meter.rate(Instant::now()))).await.is_err() {
                    break;
                }
                next = tokio::time::Instant::now() + interval.expect("thinned");
            }
        }
    }
}

/// Serves `agent` on `listener` until the process ends.
pub async fn serve(listener: TcpListener, agent: Arc<Agent>) -> std::io::Result<()> {
    axum::serve(listener, router(agent)).await
}
