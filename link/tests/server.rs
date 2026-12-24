//! The WebSocket side of the agent with a fake ROS 2: who may connect,
//! pairing, read-only by default, subscriptions thinned to their rate.
//! Every message the agent sends is checked against protocol.schema.json.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use architecttree_link::assist::conversation::DEFAULT_MAX_TURNS;
use architecttree_link::assist::llm::{Llm, Message as LlmMessage, Reply, ToolCall};
use architecttree_link::assist::panel::Assistant;
use architecttree_link::assist::tools::{Profile, ToolOutput, Tools};
use architecttree_link::auth::{Pairing, TokenStore};
use architecttree_link::backend::{LinkError, Received, Ros2, Rtm, Subscription};
use architecttree_link::protocol::{
    ErrorCode, Ros2Graph, Ros2Node, RtmComponent, RtmGraph, RtmPort, TopicRef,
};
use architecttree_link::server::{Agent, Settings, serve};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value as Json, json};
use tokio::net::TcpStream;
use tokio::sync::{mpsc, watch};
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::{self, Message};
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};

const ORIGIN: &str = "https://architecttree.com";

/// A ROS 2 of one node `/talker` publishing `/chatter`; what is
/// published or called is recorded.
#[derive(Default)]
struct FakeRos2 {
    published: Mutex<Vec<(String, Json)>>,
    called: Mutex<Vec<(String, Option<String>, Json)>>,
    feeds: Mutex<Vec<mpsc::Sender<Received>>>,
    types: Mutex<BTreeMap<String, String>>,
    graph: Mutex<Option<watch::Sender<u64>>>,
}

impl FakeRos2 {
    fn feed(&self) -> mpsc::Sender<Received> {
        for _ in 0..100 {
            if let Some(f) = self.feeds.lock().unwrap().last() {
                return f.clone();
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("no subscription");
    }
}

impl Ros2 for FakeRos2 {
    fn graph(&self) -> Result<Ros2Graph, LinkError> {
        Ok(Ros2Graph {
            nodes: vec![Ros2Node {
                name: "talker".into(),
                namespace: "/".into(),
                publishers: vec![TopicRef {
                    topic: "/chatter".into(),
                    ty: "std_msgs/msg/String".into(),
                }],
                ..Ros2Node::default()
            }],
            topics: Vec::new(),
        })
    }

    fn graph_changes(&self) -> watch::Receiver<u64> {
        let mut g = self.graph.lock().unwrap();
        g.get_or_insert_with(|| watch::channel(0).0).subscribe()
    }

    fn add_types(&self, definitions: &BTreeMap<String, String>) -> Result<(), LinkError> {
        self.types.lock().unwrap().extend(definitions.clone());
        Ok(())
    }

    fn subscribe(
        &self,
        topic: &str,
        ty: Option<&str>,
        _summary: Option<bool>,
    ) -> Result<Subscription, LinkError> {
        if topic != "/chatter" {
            return Err(LinkError::new(
                ErrorCode::NotFound,
                format!("no publisher of {topic}"),
            ));
        }
        let (tx, rx) = mpsc::channel(1000);
        self.feeds.lock().unwrap().push(tx);
        Ok(Subscription {
            ty: ty.unwrap_or("std_msgs/msg/String").into(),
            samples: rx,
            guard: Box::new(()),
        })
    }

    fn publish(&self, topic: &str, _ty: Option<&str>, value: &Json) -> Result<(), LinkError> {
        self.published
            .lock()
            .unwrap()
            .push((topic.into(), value.clone()));
        Ok(())
    }

    fn call(
        &self,
        service: &str,
        ty: Option<&str>,
        request: &Json,
        _timeout: Duration,
    ) -> Result<Json, LinkError> {
        self.called
            .lock()
            .unwrap()
            .push((service.into(), ty.map(str::to_string), request.clone()));
        if service.ends_with("/get_parameters") {
            return Ok(json!({"values": [{"type": 3, "double_value": 5.0}]}));
        }
        if service.ends_with("/get_state") {
            return Ok(json!({"current_state": {"id": 3, "label": "active"}}));
        }
        if service.ends_with("/set_parameters") {
            return Ok(json!({"results": [{"successful": true, "reason": ""}]}));
        }
        Ok(json!({"sum": request["a"].as_i64().unwrap_or(0) + request["b"].as_i64().unwrap_or(0)}))
    }
}

/// An OpenRTM-aist of one component `Talker0` with an out port and an in
/// port and one parameter.
#[derive(Default)]
struct FakeRtm {
    published: Mutex<Vec<(String, Json)>>,
    feeds: Mutex<Vec<mpsc::Sender<Received>>>,
    config: Mutex<BTreeMap<String, Json>>,
}

const TALKER: &str = "localhost.host_cxt/Talker0.rtc";

impl Rtm for FakeRtm {
    fn graph(&self) -> Result<RtmGraph, LinkError> {
        Ok(RtmGraph {
            components: vec![RtmComponent {
                path: TALKER.into(),
                name: "Talker0".into(),
                type_name: "Talker".into(),
                state: "ACTIVE".into(),
                ports: vec![
                    RtmPort {
                        name: "Talker0.out".into(),
                        kind: "DataOutPort".into(),
                        ty: Some("IDL:RTC/TimedLong:1.0".into()),
                    },
                    RtmPort {
                        name: "Talker0.in".into(),
                        kind: "DataInPort".into(),
                        ty: Some("IDL:RTC/TimedLong:1.0".into()),
                    },
                ],
                configuration: [("gain".to_string(), "2".to_string())].into(),
            }],
        })
    }

    fn subscribe(&self, port: &str, _summary: Option<bool>) -> Result<Subscription, LinkError> {
        if port != format!("{TALKER}:Talker0.out") {
            return Err(LinkError::new(
                ErrorCode::NotFound,
                format!("no port {port}"),
            ));
        }
        let (tx, rx) = mpsc::channel(10);
        self.feeds.lock().unwrap().push(tx);
        Ok(Subscription {
            ty: "IDL:RTC/TimedLong:1.0".into(),
            samples: rx,
            guard: Box::new(()),
        })
    }

    fn publish(&self, port: &str, value: &Json) -> Result<(), LinkError> {
        self.published
            .lock()
            .unwrap()
            .push((port.into(), value.clone()));
        Ok(())
    }

    fn get_config(
        &self,
        _component: &str,
        names: &[String],
    ) -> Result<BTreeMap<String, Json>, LinkError> {
        let c = self.config.lock().unwrap();
        Ok(names
            .iter()
            .map(|n| (n.clone(), c.get(n).cloned().unwrap_or(json!("2"))))
            .collect())
    }

    fn set_config(
        &self,
        _component: &str,
        values: &BTreeMap<String, Json>,
    ) -> Result<BTreeMap<String, Option<String>>, LinkError> {
        self.config.lock().unwrap().extend(values.clone());
        Ok(values.keys().map(|k| (k.clone(), None)).collect())
    }
}

struct Running {
    port: u16,
    ros2: Arc<FakeRos2>,
    rtm: Arc<FakeRtm>,
    codes: Arc<Mutex<Vec<(String, String)>>>,
    schema: Arc<jsonschema::Validator>,
    recordings: tempfile::TempDir,
}

fn schema() -> jsonschema::Validator {
    let text =
        std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/protocol.schema.json"))
            .unwrap();
    let mut s: Json = serde_json::from_str(&text).unwrap();
    // Agent messages only.
    s["$ref"] = json!("#/$defs/agentMessage");
    jsonschema::validator_for(&s).unwrap()
}

async fn start(allow_write: bool, write_topics: &[&str]) -> Running {
    start_with(allow_write, write_topics, false).await
}

async fn start_with(allow_write: bool, write_topics: &[&str], openrtm: bool) -> Running {
    start_full(allow_write, write_topics, openrtm, None).await
}

async fn start_full(
    allow_write: bool,
    write_topics: &[&str],
    openrtm: bool,
    assist: Option<Assistant>,
) -> Running {
    let rtm = Arc::new(FakeRtm::default());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let ros2 = Arc::new(FakeRos2::default());
    let codes = Arc::new(Mutex::new(Vec::new()));
    let shown = codes.clone();
    let recordings = tempfile::tempdir().unwrap();
    let agent = Agent {
        settings: Settings {
            port,
            origins: architecttree_link::auth::DEFAULT_ORIGINS
                .iter()
                .map(|s| s.to_string())
                .collect(),
            allow_write,
            write_topics: write_topics.iter().map(|s| s.to_string()).collect(),
            record_dir: recordings.path().to_path_buf(),
        },
        ros2: ros2.clone(),
        rtm: openrtm.then(|| rtm.clone() as Arc<dyn Rtm>),
        pairing: Pairing::default(),
        tokens: TokenStore::in_memory(),
        show_code: Box::new(move |origin, code| {
            shown.lock().unwrap().push((origin.into(), code.into()))
        }),
        assist: assist.map(Arc::new),
    };
    tokio::spawn(serve(listener, Arc::new(agent)));
    Running {
        port,
        ros2,
        rtm,
        codes,
        schema: Arc::new(schema()),
        recordings,
    }
}

struct Client {
    ws: WebSocketStream<MaybeTlsStream<TcpStream>>,
    schema: Arc<jsonschema::Validator>,
}

impl Client {
    async fn send(&mut self, m: Json) {
        self.ws.send(Message::text(m.to_string())).await.unwrap();
    }

    async fn recv(&mut self) -> Json {
        loop {
            let m = tokio::time::timeout(Duration::from_secs(5), self.ws.next())
                .await
                .expect("a message in time")
                .expect("open")
                .unwrap();
            if let Message::Text(t) = m {
                let v: Json = serde_json::from_str(&t).unwrap();
                let errors: Vec<String> =
                    self.schema.iter_errors(&v).map(|e| e.to_string()).collect();
                assert!(errors.is_empty(), "{v} breaks the schema: {errors:?}");
                return v;
            }
        }
    }

    async fn ask(&mut self, m: Json) -> Json {
        self.send(m).await;
        self.recv().await
    }
}

async fn connect_raw(
    port: u16,
    origin: Option<&str>,
    host: Option<&str>,
) -> Result<Client, tungstenite::Error> {
    let mut req = format!("ws://127.0.0.1:{port}/")
        .into_client_request()
        .unwrap();
    if let Some(o) = origin {
        req.headers_mut().insert("Origin", o.parse().unwrap());
    }
    if let Some(h) = host {
        req.headers_mut().insert("Host", h.parse().unwrap());
    }
    let (ws, _) = tokio_tungstenite::connect_async(req).await?;
    Ok(Client {
        ws,
        schema: Arc::new(schema()),
    })
}

/// Connects and pairs; the client is ready for requests.
async fn paired(r: &Running) -> (Client, String) {
    let mut c = connect_raw(r.port, Some(ORIGIN), None).await.unwrap();
    c.schema = r.schema.clone();
    assert_eq!(
        c.ask(json!({"op": "hello", "protocol": 1})).await,
        json!({"op": "pair_required"})
    );
    let code = r.codes.lock().unwrap().last().unwrap().1.clone();
    let m = c.ask(json!({"op": "pair", "code": code})).await;
    assert_eq!(m["op"], "paired", "{m}");
    let token = m["token"].as_str().unwrap().to_string();
    let m = c
        .ask(json!({"op": "hello", "protocol": 1, "token": token}))
        .await;
    assert_eq!(m["op"], "hello", "{m}");
    (c, token)
}

fn status(e: tungstenite::Error) -> u16 {
    match e {
        tungstenite::Error::Http(r) => r.status().as_u16(),
        e => panic!("not refused by HTTP: {e}"),
    }
}

#[tokio::test]
async fn refuses_other_origins_and_hosts() {
    let r = start(false, &[]).await;
    assert_eq!(
        status(
            connect_raw(r.port, Some("https://evil.example"), None)
                .await
                .err()
                .unwrap()
        ),
        403
    );
    assert_eq!(
        status(connect_raw(r.port, None, None).await.err().unwrap()),
        403
    );
    // DNS rebinding: a page of evil.example resolved to 127.0.0.1.
    let host = format!("evil.example:{}", r.port);
    assert_eq!(
        status(
            connect_raw(r.port, Some(ORIGIN), Some(&host))
                .await
                .err()
                .unwrap()
        ),
        403
    );
    assert!(
        connect_raw(r.port, Some("https://staging.architecttree.com"), None)
            .await
            .is_ok()
    );
}

#[tokio::test]
async fn pairs_with_the_code_shown_and_then_knows_the_token() {
    let r = start(false, &[]).await;
    let mut c = connect_raw(r.port, Some(ORIGIN), None).await.unwrap();
    // Nothing before pairing.
    let m = c.ask(json!({"op": "graph"})).await;
    assert_eq!(
        (m["op"].as_str(), m["code"].as_str()),
        (Some("error"), Some("unauthorized"))
    );
    assert_eq!(
        c.ask(json!({"op": "hello", "protocol": 1, "token": "atl_made_up"}))
            .await,
        json!({"op": "pair_required"})
    );
    let (origin, code) = r.codes.lock().unwrap()[0].clone();
    assert_eq!(origin, ORIGIN);
    let wrong = if code == "000000" { "000001" } else { "000000" };
    let m = c.ask(json!({"op": "pair", "code": wrong})).await;
    assert_eq!(m["code"], "pairing_failed");
    let m = c.ask(json!({"op": "pair", "code": code})).await;
    let token = m["token"].as_str().unwrap().to_string();
    let m = c
        .ask(json!({"op": "hello", "protocol": 1, "token": token}))
        .await;
    assert_eq!(m["agent"], env!("CARGO_PKG_VERSION"));
    assert_eq!(m["backends"], json!(["ros2"]));
    assert_eq!(m["write"], false);

    // The next connection needs no code; another origin does.
    let mut again = connect_raw(r.port, Some(ORIGIN), None).await.unwrap();
    assert_eq!(
        again
            .ask(json!({"op": "hello", "protocol": 1, "token": token}))
            .await["op"],
        "hello"
    );
    let mut other = connect_raw(r.port, Some("https://staging.architecttree.com"), None)
        .await
        .unwrap();
    assert_eq!(
        other
            .ask(json!({"op": "hello", "protocol": 1, "token": token}))
            .await["op"],
        "pair_required"
    );
}

#[tokio::test]
async fn refuses_other_protocol_versions_and_bad_messages() {
    let r = start(false, &[]).await;
    let mut c = connect_raw(r.port, Some(ORIGIN), None).await.unwrap();
    let m = c.ask(json!({"op": "hello", "protocol": 2})).await;
    assert_eq!(m["code"], "protocol_unsupported");
    let (mut c, _) = paired(&r).await;
    assert_eq!(c.ask(json!({"op": "fly"})).await["code"], "bad_request");
    c.ws.send(Message::text("not json")).await.unwrap();
    assert_eq!(c.recv().await["code"], "bad_request");
    let m = c
        .ask(json!({"op": "subscribe", "id": 1, "endpoint": {"kind": "rtm.dataport", "name": "x"}}))
        .await;
    assert_eq!(
        (m["code"].as_str(), m["id"].as_u64()),
        (Some("unsupported_endpoint"), Some(1))
    );
}

#[tokio::test]
async fn gives_the_graph_and_takes_types() {
    let r = start(false, &[]).await;
    let (mut c, _) = paired(&r).await;
    let m = c.ask(json!({"op": "graph"})).await;
    assert_eq!(
        m["ros2"]["nodes"][0]["publishers"][0],
        json!({"topic": "/chatter", "type": "std_msgs/msg/String"})
    );
    // A change of the graph sends it again.
    r.ros2
        .graph
        .lock()
        .unwrap()
        .as_ref()
        .unwrap()
        .send_modify(|n| *n += 1);
    assert_eq!(c.recv().await["op"], "graph");

    c.send(json!({"op": "types", "definitions": {"my_msgs/msg/Pose": "float64 x\n"}}))
        .await;
    // Types have no answer; the next answer comes in order.
    assert_eq!(c.ask(json!({"op": "graph"})).await["op"], "graph");
    assert_eq!(
        r.ros2.types.lock().unwrap()["my_msgs/msg/Pose"],
        "float64 x\n"
    );
}

#[tokio::test]
async fn is_read_only_by_default() {
    let r = start(false, &[]).await;
    let (mut c, _) = paired(&r).await;
    let topic =
        json!({"kind": "ros2.topic", "name": "/cmd_vel", "type": "geometry_msgs/msg/Twist"});
    let m = c
        .ask(json!({"op": "publish", "id": 3, "endpoint": topic, "value": {}}))
        .await;
    assert_eq!(
        (m["code"].as_str(), m["id"].as_u64()),
        (Some("write_not_allowed"), Some(3))
    );
    let service = json!({"kind": "ros2.service", "name": "/add", "type": "example_interfaces/srv/AddTwoInts"});
    let m = c
        .ask(json!({"op": "call", "id": 4, "endpoint": service, "request": {"a": 1, "b": 2}}))
        .await;
    assert_eq!(m["code"], "write_not_allowed");
    let m = c
        .ask(json!({"op": "param", "id": 5, "node": "/planner", "set": {"rate": 1.0}}))
        .await;
    assert_eq!(m["code"], "write_not_allowed");
    // Reading parameters is not writing.
    let m = c
        .ask(json!({"op": "param", "id": 6, "node": "/planner", "get": ["rate"]}))
        .await;
    assert_eq!(m, json!({"op": "params", "id": 6, "values": {"rate": 5.0}}));
    assert!(r.ros2.published.lock().unwrap().is_empty());
    let called = r.ros2.called.lock().unwrap();
    assert_eq!(called.len(), 1);
    assert_eq!(called[0].0, "/planner/get_parameters");
    assert_eq!(
        called[0].1.as_deref(),
        Some("rcl_interfaces/srv/GetParameters")
    );
}

#[tokio::test]
async fn calls_services_that_only_read_without_allow_write() {
    let r = start(false, &[]).await;
    let (mut c, _) = paired(&r).await;
    let service = json!({"kind": "ros2.service", "name": "/planner/get_state", "type": "lifecycle_msgs/srv/GetState"});
    let m = c
        .ask(json!({"op": "call", "id": 7, "endpoint": service, "request": {}}))
        .await;
    assert_eq!(
        m,
        json!({"op": "reply", "id": 7, "response": {"current_state": {"id": 3, "label": "active"}}})
    );
    // Without the type the agent cannot tell that it only reads.
    let service = json!({"kind": "ros2.service", "name": "/planner/get_state"});
    let m = c
        .ask(json!({"op": "call", "id": 8, "endpoint": service, "request": {}}))
        .await;
    assert_eq!(m["code"], "write_not_allowed");
}

#[tokio::test]
async fn writes_with_allow_write() {
    let r = start(true, &[]).await;
    let (mut c, _) = paired(&r).await;
    let m = c
        .ask(json!({"op": "hello", "protocol": 1, "token": "ignored after pairing"}))
        .await;
    assert_eq!(m["code"], "bad_request", "hello once only");
    let topic =
        json!({"kind": "ros2.topic", "name": "/cmd_vel", "type": "geometry_msgs/msg/Twist"});
    let m = c
        .ask(json!({"op": "publish", "id": 3, "endpoint": topic, "value": {"linear": {"x": 0.2}}}))
        .await;
    assert_eq!(m, json!({"op": "published", "id": 3}));
    assert_eq!(
        r.ros2.published.lock().unwrap()[0],
        ("/cmd_vel".to_string(), json!({"linear": {"x": 0.2}}))
    );
    let service = json!({"kind": "ros2.service", "name": "/add", "type": "example_interfaces/srv/AddTwoInts"});
    let m = c
        .ask(json!({"op": "call", "id": 4, "endpoint": service, "request": {"a": 1, "b": 2}}))
        .await;
    assert_eq!(m, json!({"op": "reply", "id": 4, "response": {"sum": 3}}));
    let m = c
        .ask(json!({"op": "param", "id": 5, "node": "/planner", "set": {"rate": 1.0}}))
        .await;
    assert_eq!(
        m,
        json!({"op": "params", "id": 5, "results": {"rate": null}})
    );
}

#[tokio::test]
async fn writes_listed_topics_only_without_allow_write() {
    let r = start(false, &["/cmd_vel"]).await;
    let mut c = connect_raw(r.port, Some(ORIGIN), None).await.unwrap();
    c.ask(json!({"op": "hello", "protocol": 1})).await;
    let code = r.codes.lock().unwrap()[0].1.clone();
    let token = c.ask(json!({"op": "pair", "code": code})).await["token"]
        .as_str()
        .unwrap()
        .to_string();
    let m = c
        .ask(json!({"op": "hello", "protocol": 1, "token": token}))
        .await;
    assert_eq!(
        (m["write"].as_bool(), &m["writeTopics"]),
        (Some(true), &json!(["/cmd_vel"]))
    );
    let ok = json!({"kind": "ros2.topic", "name": "/cmd_vel"});
    c.send(json!({"op": "publish", "endpoint": ok, "value": {}}))
        .await;
    let other = json!({"kind": "ros2.topic", "name": "/arm"});
    assert_eq!(
        c.ask(json!({"op": "publish", "id": 9, "endpoint": other, "value": {}}))
            .await["code"],
        "write_not_allowed"
    );
    assert_eq!(r.ros2.published.lock().unwrap().len(), 1);
}

fn received(i: i64) -> Received {
    Received {
        at: SystemTime::now(),
        value: Some(json!({"data": format!("hello {i}")})),
        size: 12,
    }
}

#[tokio::test]
async fn thins_samples_to_the_max_rate_keeping_the_latest() {
    let r = start(false, &[]).await;
    let (mut c, _) = paired(&r).await;
    let m = c
        .ask(json!({"op": "subscribe", "id": 7, "endpoint": {"kind": "ros2.topic", "name": "/chatter"}, "maxRate": 4}))
        .await;
    assert_eq!(
        m,
        json!({"op": "subscribed", "id": 7, "type": "std_msgs/msg/String"})
    );
    let feed = r.ros2.feed();
    // 100 messages in about a second.
    for i in 0..100 {
        feed.send(received(i)).await.unwrap();
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let mut got = Vec::new();
    loop {
        let m = tokio::time::timeout(Duration::from_millis(600), c.recv()).await;
        let Ok(m) = m else { break };
        got.push(m);
    }
    assert!(
        (3..=8).contains(&got.len()),
        "{} samples at 4 Hz over ~1 s",
        got.len()
    );
    let last = got.last().unwrap();
    assert_eq!(last["sub"], 7);
    assert_eq!(last["value"]["data"], "hello 99", "the latest is not lost");
    assert!(last["rate"].as_f64().unwrap() > 20.0, "{last}");
    assert!(last["t"].as_f64().unwrap() > 1.7e9);

    // Unsubscribed: no more samples.
    c.send(json!({"op": "unsubscribe", "id": 7})).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    let _ = feed.send(received(100)).await;
    assert!(
        tokio::time::timeout(Duration::from_millis(400), c.recv())
            .await
            .is_err()
    );
}

#[tokio::test]
async fn sends_every_sample_with_max_rate_zero_and_summaries() {
    let r = start(false, &[]).await;
    let (mut c, _) = paired(&r).await;
    c.ask(json!({"op": "subscribe", "id": 1, "endpoint": {"kind": "ros2.topic", "name": "/chatter"}, "maxRate": 0}))
        .await;
    let feed = r.ros2.feed();
    for i in 0..20 {
        feed.send(received(i)).await.unwrap();
    }
    for i in 0..20 {
        assert_eq!(c.recv().await["value"]["data"], format!("hello {i}"));
    }
    // A summary has the size, not the value.
    feed.send(Received {
        at: SystemTime::now(),
        value: None,
        size: 921_600,
    })
    .await
    .unwrap();
    let m = c.recv().await;
    assert_eq!(m["summary"], json!({"size": 921_600}));
    assert!(m.get("value").is_none());

    let m = c
        .ask(json!({"op": "subscribe", "id": 2, "endpoint": {"kind": "ros2.topic", "name": "/nothing"}}))
        .await;
    assert_eq!(
        (m["code"].as_str(), m["id"].as_u64()),
        (Some("not_found"), Some(2))
    );
    let m = c
        .ask(json!({"op": "subscribe", "id": 1, "endpoint": {"kind": "ros2.topic", "name": "/chatter"}}))
        .await;
    assert_eq!(m["code"], "bad_request", "the id is in use");
}

#[tokio::test]
async fn speaks_openrtm_when_given_a_naming_service() {
    let r = start_with(false, &[], true).await;
    let mut c = connect_raw(r.port, Some(ORIGIN), None).await.unwrap();
    c.schema = r.schema.clone();
    c.ask(json!({"op": "hello", "protocol": 1})).await;
    let code = r.codes.lock().unwrap().last().unwrap().1.clone();
    let token = c.ask(json!({"op": "pair", "code": code})).await["token"].clone();
    let hello = c
        .ask(json!({"op": "hello", "protocol": 1, "token": token}))
        .await;
    assert_eq!(hello["backends"], json!(["ros2", "openrtm"]));

    let g = c.ask(json!({"op": "graph"})).await;
    assert_eq!(g["openrtm"]["components"][0]["path"], TALKER);
    assert_eq!(g["openrtm"]["components"][0]["state"], "ACTIVE");
    assert_eq!(
        g["openrtm"]["components"][0]["ports"][0],
        json!({"name": "Talker0.out", "kind": "DataOutPort", "type": "IDL:RTC/TimedLong:1.0"})
    );

    let out = json!({"kind": "rtm.port", "name": format!("{TALKER}:Talker0.out")});
    let m = c
        .ask(json!({"op": "subscribe", "id": 1, "endpoint": out, "maxRate": 0}))
        .await;
    assert_eq!(
        m,
        json!({"op": "subscribed", "id": 1, "type": "IDL:RTC/TimedLong:1.0"})
    );
    let feed = r.rtm.feeds.lock().unwrap().last().unwrap().clone();
    feed.send(Received {
        at: SystemTime::now(),
        value: Some(json!({"tm": {"sec": 1, "nsec": 0}, "data": 42})),
        size: 12,
    })
    .await
    .unwrap();
    let m = c.recv().await;
    assert_eq!(
        (m["op"].clone(), m["value"]["data"].clone()),
        (json!("sample"), json!(42))
    );

    // Writing needs write access, as for ROS 2.
    let inp = json!({"kind": "rtm.port", "name": format!("{TALKER}:Talker0.in")});
    let m = c
        .ask(json!({"op": "publish", "id": 2, "endpoint": inp, "value": {"data": 1}}))
        .await;
    assert_eq!(m["code"], "write_not_allowed");
    let m = c
        .ask(json!({"op": "param", "id": 3, "node": TALKER, "set": {"gain": "3"}}))
        .await;
    assert_eq!(m["code"], "write_not_allowed");
    // The configuration is read with param.
    let m = c
        .ask(json!({"op": "param", "id": 4, "node": TALKER, "get": ["gain"]}))
        .await;
    assert_eq!(m, json!({"op": "params", "id": 4, "values": {"gain": "2"}}));
    assert!(r.rtm.published.lock().unwrap().is_empty());
}

#[tokio::test]
async fn writes_to_openrtm_with_allow_write() {
    let r = start_with(true, &[], true).await;
    let (mut c, _) = paired(&r).await;
    let inp = json!({"kind": "rtm.port", "name": format!("{TALKER}:Talker0.in")});
    let m = c
        .ask(json!({"op": "publish", "id": 2, "endpoint": inp, "value": {"data": 1}}))
        .await;
    assert_eq!(m, json!({"op": "published", "id": 2}));
    assert_eq!(
        r.rtm.published.lock().unwrap().clone(),
        vec![(format!("{TALKER}:Talker0.in"), json!({"data": 1}))]
    );
    let m = c
        .ask(json!({"op": "param", "id": 3, "node": TALKER, "set": {"gain": "3"}}))
        .await;
    assert_eq!(
        m,
        json!({"op": "params", "id": 3, "results": {"gain": null}})
    );
}

#[tokio::test]
async fn says_openrtm_is_off_without_a_naming_service() {
    let r = start(true, &[]).await;
    let (mut c, _) = paired(&r).await;
    let g = c.ask(json!({"op": "graph"})).await;
    assert!(g.get("openrtm").is_none());
    let out = json!({"kind": "rtm.port", "name": format!("{TALKER}:Talker0.out")});
    let m = c
        .ask(json!({"op": "subscribe", "id": 1, "endpoint": out}))
        .await;
    assert_eq!(m["code"], "unsupported_endpoint");
}

fn received_at(t: f64, i: i64) -> Received {
    Received {
        at: SystemTime::UNIX_EPOCH + Duration::from_secs_f64(t),
        value: Some(json!({"data": format!("hello {i}")})),
        size: 12,
    }
}

/// Receives until a message with `op`, skipping samples of others.
async fn until(c: &mut Client, op: &str) -> Json {
    loop {
        let m = c.recv().await;
        if m["op"] == op || m["op"] == "error" {
            return m;
        }
    }
}

#[tokio::test]
async fn records_topics_and_ports_to_a_file_without_write_access() {
    let r = start_with(false, &[], true).await;
    let (mut c, _) = paired(&r).await;
    let out = format!("{TALKER}:Talker0.out");
    let m = c
        .ask(
            json!({"op": "record", "id": 5, "name": "first run", "endpoints": [
                {"kind": "ros2.topic", "name": "/chatter"},
                {"kind": "rtm.port", "name": out},
            ]}),
        )
        .await;
    assert_eq!(m["op"], "recording", "{m}");
    assert_eq!(m["id"], 5);
    let file = m["file"].as_str().unwrap().to_string();
    assert!(
        file.starts_with("first_run-") && file.ends_with(".mcap"),
        "{file}"
    );

    let feed = r.ros2.feed();
    let port = r.rtm.feeds.lock().unwrap().last().unwrap().clone();
    feed.send(received_at(100.0, 1)).await.unwrap();
    port.send(Received {
        at: SystemTime::UNIX_EPOCH + Duration::from_secs_f64(100.25),
        value: Some(json!({"data": 42})),
        size: 4,
    })
    .await
    .unwrap();
    feed.send(received_at(100.5, 2)).await.unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;

    let m = c.ask(json!({"op": "record_stop", "id": 5})).await;
    assert_eq!(
        m,
        json!({"op": "recorded", "id": 5, "file": file, "messages": 3, "start": 100.0, "end": 100.5})
    );
    assert!(r.recordings.path().join(&file).exists());

    let m = c.ask(json!({"op": "recordings", "id": 6})).await;
    assert_eq!(m["op"], "recording_list");
    assert_eq!(m["id"], 6);
    assert_eq!(m["files"][0]["file"], file.as_str());
    assert!(m["files"][0]["size"].as_u64().unwrap() > 0);

    // Stopping what is not recorded.
    let m = c.ask(json!({"op": "record_stop", "id": 99})).await;
    assert_eq!(m["code"], "not_found");
    // Nothing to record.
    let m = c
        .ask(json!({"op": "record", "id": 7, "endpoints": []}))
        .await;
    assert_eq!(m["code"], "bad_request");
    let m = c
        .ask(json!({"op": "record", "id": 8, "endpoints": [{"kind": "ros2.topic", "name": "/nothing"}]}))
        .await;
    assert_eq!(m["code"], "not_found");
}

#[tokio::test]
async fn replays_a_recording_at_its_pace_or_all_at_once() {
    let r = start_with(false, &[], true).await;
    let (mut c, _) = paired(&r).await;
    c.ask(json!({"op": "record", "id": 1, "name": "r", "endpoints": [
        {"kind": "ros2.topic", "name": "/chatter"},
        {"kind": "rtm.port", "name": format!("{TALKER}:Talker0.out")},
    ]}))
    .await;
    let feed = r.ros2.feed();
    let port = r.rtm.feeds.lock().unwrap().last().unwrap().clone();
    feed.send(received_at(200.0, 1)).await.unwrap();
    port.send(Received {
        at: SystemTime::UNIX_EPOCH + Duration::from_secs_f64(200.2),
        value: Some(json!({"data": 42})),
        size: 4,
    })
    .await
    .unwrap();
    feed.send(received_at(200.4, 2)).await.unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    let file = c.ask(json!({"op": "record_stop", "id": 1})).await["file"].clone();

    // All at once (speed 0): what is in it, then every message, then done.
    let m = c
        .ask(json!({"op": "replay", "id": 2, "file": file, "speed": 0}))
        .await;
    assert_eq!(m["op"], "replaying", "{m}");
    assert_eq!(m["start"], 200.0);
    assert_eq!(m["end"], 200.4);
    assert_eq!(
        m["channels"],
        json!([
            {"kind": "ros2.topic", "name": "/chatter", "type": "std_msgs/msg/String", "messages": 2},
            {"kind": "rtm.port", "name": format!("{TALKER}:Talker0.out"), "type": "IDL:RTC/TimedLong:1.0", "messages": 1},
        ])
    );
    let mut got = Vec::new();
    for _ in 0..3 {
        let m = c.recv().await;
        assert_eq!(m["op"], "sample", "{m}");
        assert_eq!(m["sub"], 2);
        got.push((
            m["t"].as_f64().unwrap(),
            m["endpoint"]["name"].clone(),
            m["value"].clone(),
        ));
    }
    assert_eq!(
        got[0],
        (200.0, json!("/chatter"), json!({"data": "hello 1"}))
    );
    assert_eq!(got[1].1, json!(format!("{TALKER}:Talker0.out")));
    assert_eq!(got[1].2, json!({"data": 42}));
    assert_eq!(got[2].2, json!({"data": "hello 2"}));
    assert_eq!(
        c.recv().await,
        json!({"op": "replayed", "id": 2, "messages": 3})
    );

    // At its pace, twice as fast, one topic, from a time: 0.2 s apart in
    // the recording are 0.1 s apart now.
    let started = std::time::Instant::now();
    let m = c
        .ask(json!({"op": "replay", "id": 3, "file": file, "speed": 2, "endpoints": ["/chatter"]}))
        .await;
    assert_eq!(m["op"], "replaying");
    c.recv().await;
    c.recv().await;
    let took = started.elapsed();
    assert!(
        took >= Duration::from_millis(180) && took < Duration::from_millis(1500),
        "{took:?}"
    );
    assert_eq!(until(&mut c, "replayed").await["messages"], 2);

    let m = c
        .ask(json!({"op": "replay", "id": 4, "file": file, "speed": 0, "from": 200.1, "to": 200.3}))
        .await;
    assert_eq!(m["op"], "replaying");
    let m = c.recv().await;
    assert_eq!(m["value"], json!({"data": 42}));
    assert_eq!(c.recv().await["op"], "replayed");

    // A long replay stops with unsubscribe.
    let m = c
        .ask(json!({"op": "replay", "id": 5, "file": file, "speed": 0.001}))
        .await;
    assert_eq!(m["op"], "replaying");
    c.recv().await;
    c.send(json!({"op": "unsubscribe", "id": 5})).await;
    assert!(
        tokio::time::timeout(Duration::from_millis(400), c.recv())
            .await
            .is_err()
    );

    // Only files in the folder.
    for bad in ["../x.mcap", "/etc/passwd", "missing.mcap"] {
        let m = c.ask(json!({"op": "replay", "id": 6, "file": bad})).await;
        assert_eq!(m["op"], "error", "{bad}");
        assert_eq!(m["id"], 6);
    }
}

#[tokio::test]
async fn finishes_a_recording_when_the_browser_goes() {
    let r = start(false, &[]).await;
    let (mut c, _) = paired(&r).await;
    let m = c
        .ask(json!({"op": "record", "id": 1, "name": "left", "endpoints": [{"kind": "ros2.topic", "name": "/chatter"}]}))
        .await;
    let file = m["file"].as_str().unwrap().to_string();
    r.ros2.feed().send(received_at(300.0, 1)).await.unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    drop(c);
    let path = r.recordings.path().join(&file);
    let mut info = None;
    for _ in 0..50 {
        tokio::time::sleep(Duration::from_millis(50)).await;
        if let Ok(i) = architecttree_link::record::info(&path) {
            info = Some(i);
            break;
        }
    }
    let info = info.expect("a finished file");
    assert_eq!(info.channels[0].messages, 1);
}

/// A model that reads the model once and then answers; with `wait`, its
/// second turn writes dots until told to stop.
struct FakeLlm {
    turns: Mutex<usize>,
    wait: bool,
}

impl Llm for FakeLlm {
    fn chat(&self, messages: &[LlmMessage], tools: &[Json]) -> anyhow::Result<Reply> {
        self.chat_stream(messages, tools, &mut |_| true)
    }

    fn chat_stream(
        &self,
        messages: &[LlmMessage],
        _tools: &[Json],
        on_text: &mut dyn FnMut(&str) -> bool,
    ) -> anyhow::Result<Reply> {
        let turn = {
            let mut t = self.turns.lock().unwrap();
            *t += 1;
            *t
        };
        if turn == 1 {
            let Some(LlmMessage::System(system)) = messages.first() else {
                panic!("no system message");
            };
            assert!(system.contains("me/robot"), "{system}");
            assert!(system.contains("selected in the editor: e1"), "{system}");
            return Ok(Reply {
                tool_calls: vec![ToolCall {
                    name: "read_model".into(),
                    arguments: json!({"project": "me/robot"}),
                    raw: None,
                }],
                ..Reply::default()
            });
        }
        if self.wait {
            for _ in 0..500 {
                if !on_text(".") {
                    anyhow::bail!("stopped");
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        }
        for piece in ["It has ", "two parts."] {
            on_text(piece);
        }
        Ok(Reply {
            content: "It has two parts.".into(),
            ..Reply::default()
        })
    }
}

/// The server's MCP with one tool, read_model.
struct FakeTools;

impl Tools for FakeTools {
    fn list(&self) -> anyhow::Result<Vec<Json>> {
        Ok(vec![json!({"name": "read_model", "description": "Reads.",
            "inputSchema": {"type": "object", "properties": {"project": {"type": "string"}},
                            "required": ["project"]}})])
    }
    fn call(&self, name: &str, _arguments: &Json) -> anyhow::Result<ToolOutput> {
        assert_eq!(name, "read_model");
        Ok(ToolOutput {
            text: "part def A; part def B;".into(),
            is_error: false,
        })
    }
    fn prompt(&self, _name: &str) -> anyhow::Result<Option<String>> {
        Ok(None)
    }
}

fn fake_assistant(server: &str, wait: bool) -> Assistant {
    Assistant {
        llm: Box::new(FakeLlm {
            turns: Mutex::new(0),
            wait,
        }),
        tools: Box::new(FakeTools),
        server: server.into(),
        model: "fake:7b".into(),
        profile: Profile::Full,
        max_turns: DEFAULT_MAX_TURNS,
        log_dir: None,
    }
}

fn ask_robot(id: u64) -> Json {
    json!({"op": "assist_start", "id": id, "text": "How many parts?",
           "context": {"project": "me/robot", "diagram": "d1", "selection": ["e1"]}})
}

#[tokio::test]
async fn answers_in_the_ai_panel_with_the_text_as_it_comes_and_each_tool_call() {
    let r = start_full(false, &[], false, Some(fake_assistant(ORIGIN, false))).await;
    let mut c = connect_raw(r.port, Some(ORIGIN), None).await.unwrap();
    c.schema = r.schema.clone();
    c.ask(json!({"op": "hello", "protocol": 1})).await;
    let code = r.codes.lock().unwrap().last().unwrap().1.clone();
    let token = c.ask(json!({"op": "pair", "code": code})).await["token"].clone();
    let hello = c
        .ask(json!({"op": "hello", "protocol": 1, "token": token}))
        .await;
    assert_eq!(
        hello["assist"],
        json!({"model": "fake:7b", "server": ORIGIN})
    );

    c.send(ask_robot(5)).await;
    let step = until(&mut c, "assist_step").await;
    assert_eq!(step["id"], 5);
    assert_eq!(step["tool"], "read_model");
    assert_eq!(step["arguments"], json!({"project": "me/robot"}));
    assert_eq!(step["result"], "part def A; part def B;");
    assert_eq!(step["isError"], false);
    let mut text = String::new();
    let done = loop {
        let m = c.recv().await;
        match m["op"].as_str().unwrap() {
            "assist_delta" => text.push_str(m["text"].as_str().unwrap()),
            "assist_done" => break m,
            other => panic!("unexpected {other}: {m}"),
        }
    };
    assert_eq!(text, "It has two parts.");
    assert_eq!(done["id"], 5);
    assert_eq!(done["answer"], "It has two parts.");
    assert!(done.get("stopped").is_none(), "{done}");
}

#[tokio::test]
async fn stops_the_ai_panel_when_asked() {
    let r = start_full(false, &[], false, Some(fake_assistant(ORIGIN, true))).await;
    let (mut c, _) = paired(&r).await;
    c.send(ask_robot(6)).await;
    assert_eq!(until(&mut c, "assist_step").await["op"], "assist_step");
    assert_eq!(until(&mut c, "assist_delta").await["text"], ".");
    c.send(json!({"op": "assist_stop", "id": 6})).await;
    let done = until(&mut c, "assist_done").await;
    assert_eq!(done["op"], "assist_done", "{done}");
    assert_eq!(done["stopped"], "stopped");
}

#[tokio::test]
async fn refuses_the_ai_panel_without_assist_or_for_another_server() {
    let r = start(false, &[]).await;
    let (mut c, _) = paired(&r).await;
    let m = c.ask(ask_robot(1)).await;
    assert_eq!(m["code"], "assist_off", "{m}");
    assert_eq!(m["id"], 1);

    let r = start_full(
        false,
        &[],
        false,
        Some(fake_assistant("https://staging.architecttree.com", false)),
    )
    .await;
    let (mut c, _) = paired(&r).await;
    let m = c.ask(ask_robot(2)).await;
    assert_eq!(m["code"], "wrong_server", "{m}");
    assert!(m["message"].as_str().unwrap().contains("--server"), "{m}");
}
