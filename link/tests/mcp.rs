//! `architecttree-link mcp`: the agent as a local MCP server over stdio,
//! with a fake ROS 2 and OpenRTM-aist. Read-only unless allowed, as for
//! the browser.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use architecttree_link::backend::{LinkError, Received, Ros2, Rtm, Subscription};
use architecttree_link::mcp::{Mcp, serve};
use architecttree_link::protocol::{
    ErrorCode, Ros2Graph, Ros2Node, RtmComponent, RtmGraph, RtmPort, TopicRef,
};
use serde_json::{Value as Json, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::{mpsc, watch};

/// `/talker` publishing `/chatter`: a subscription gets `messages`
/// messages at once, then ends.
struct FakeRos2 {
    messages: usize,
    published: Mutex<Vec<(String, Json)>>,
    called: Mutex<Vec<(String, Option<String>, Json)>>,
}

impl FakeRos2 {
    fn new(messages: usize) -> FakeRos2 {
        FakeRos2 {
            messages,
            published: Mutex::default(),
            called: Mutex::default(),
        }
    }
}

fn received(i: usize) -> Received {
    Received {
        at: SystemTime::now(),
        value: Some(json!({"data": format!("hello {i}")})),
        size: 12,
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
        watch::channel(0).1
    }

    fn add_types(&self, _definitions: &BTreeMap<String, String>) -> Result<(), LinkError> {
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
        for i in 0..self.messages {
            tx.try_send(received(i)).unwrap();
        }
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
        if service.ends_with("/set_parameters") {
            return Ok(json!({"results": [{"successful": true, "reason": ""}]}));
        }
        if service.ends_with("/get_state") {
            return Ok(json!({"current_state": {"id": 3, "label": "active"}}));
        }
        Ok(json!({"sum": request["a"].as_i64().unwrap_or(0) + request["b"].as_i64().unwrap_or(0)}))
    }
}

const TALKER: &str = "localhost.host_cxt/Talker0.rtc";

#[derive(Default)]
struct FakeRtm {
    published: Mutex<Vec<(String, Json)>>,
}

impl Rtm for FakeRtm {
    fn graph(&self) -> Result<RtmGraph, LinkError> {
        Ok(RtmGraph {
            components: vec![RtmComponent {
                path: TALKER.into(),
                name: "Talker0".into(),
                type_name: "Talker".into(),
                state: "ACTIVE".into(),
                ports: vec![RtmPort {
                    name: "Talker0.out".into(),
                    kind: "DataOutPort".into(),
                    ty: Some("IDL:RTC/TimedLong:1.0".into()),
                }],
                configuration: [("gain".to_string(), "2".to_string())].into(),
            }],
        })
    }

    fn subscribe(&self, port: &str, _summary: Option<bool>) -> Result<Subscription, LinkError> {
        assert_eq!(port, format!("{TALKER}:Talker0.out"));
        let (tx, rx) = mpsc::channel(10);
        tx.try_send(Received {
            at: SystemTime::now(),
            value: Some(json!({"data": 7})),
            size: 4,
        })
        .unwrap();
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
        Ok(names.iter().map(|n| (n.clone(), json!("2"))).collect())
    }

    fn set_config(
        &self,
        _component: &str,
        values: &BTreeMap<String, Json>,
    ) -> Result<BTreeMap<String, Option<String>>, LinkError> {
        Ok(values.keys().map(|k| (k.clone(), None)).collect())
    }
}

struct Setup {
    ros2: Arc<FakeRos2>,
    rtm: Arc<FakeRtm>,
    mcp: Arc<Mcp>,
}

fn setup(messages: usize, allow_write: bool, write_topics: &[&str]) -> Setup {
    let ros2 = Arc::new(FakeRos2::new(messages));
    let rtm = Arc::new(FakeRtm::default());
    let mcp = Arc::new(Mcp {
        ros2: ros2.clone(),
        rtm: Some(rtm.clone()),
        allow_write,
        write_topics: write_topics.iter().map(|s| s.to_string()).collect(),
    });
    Setup { ros2, rtm, mcp }
}

async fn call(mcp: &Mcp, tool: &str, arguments: Json) -> Json {
    let r = mcp
        .handle(json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": {"name": tool, "arguments": arguments}}))
        .await
        .expect("a response");
    assert_eq!(r["id"], 1, "{r}");
    r["result"].clone()
}

/// The structured result of a tool that succeeded.
async fn ok(mcp: &Mcp, tool: &str, arguments: Json) -> Json {
    let r = call(mcp, tool, arguments).await;
    assert_ne!(r["isError"], true, "{r}");
    let text = r["content"][0]["text"].as_str().expect("text");
    let parsed: Json = serde_json::from_str(text).expect("JSON text");
    assert_eq!(
        parsed.as_object().unwrap().keys().collect::<Vec<_>>(),
        r["structuredContent"]
            .as_object()
            .unwrap()
            .keys()
            .collect::<Vec<_>>()
    );
    r["structuredContent"].clone()
}

/// The message of a tool that failed.
async fn refused(mcp: &Mcp, tool: &str, arguments: Json) -> String {
    let r = call(mcp, tool, arguments).await;
    assert_eq!(r["isError"], true, "{r}");
    r["content"][0]["text"].as_str().unwrap().to_string()
}

#[tokio::test]
async fn initializes_and_lists_the_tools() {
    let s = setup(0, false, &[]);
    let r = s
        .mcp
        .handle(
            json!({"jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {
            "protocolVersion": "2025-06-18", "capabilities": {},
            "clientInfo": {"name": "test", "version": "1"}}}),
        )
        .await
        .unwrap();
    assert_eq!(r["result"]["protocolVersion"], "2025-06-18");
    assert_eq!(r["result"]["serverInfo"]["name"], "architecttree-link");
    assert!(r["result"]["capabilities"]["tools"].is_object());
    assert!(
        r["result"]["instructions"]
            .as_str()
            .unwrap()
            .contains("read-only")
    );

    // An unknown version: the newest the agent speaks.
    let r = s
        .mcp
        .handle(json!({"jsonrpc": "2.0", "id": 0, "method": "initialize",
            "params": {"protocolVersion": "1999-01-01"}}))
        .await
        .unwrap();
    assert_eq!(r["result"]["protocolVersion"], "2025-11-25");

    // Notifications get no answer.
    assert!(
        s.mcp
            .handle(json!({"jsonrpc": "2.0", "method": "notifications/initialized"}))
            .await
            .is_none()
    );
    let r = s
        .mcp
        .handle(json!({"jsonrpc": "2.0", "id": 2, "method": "ping"}))
        .await
        .unwrap();
    assert_eq!(r["result"], json!({}));

    let r = s
        .mcp
        .handle(json!({"jsonrpc": "2.0", "id": 3, "method": "tools/list"}))
        .await
        .unwrap();
    let tools = r["result"]["tools"].as_array().unwrap();
    let names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
    assert_eq!(
        names,
        [
            "graph",
            "echo",
            "rate",
            "get_parameters",
            "set_parameters",
            "call_service",
            "publish"
        ]
    );
    for t in tools {
        assert_eq!(t["inputSchema"]["type"], "object", "{t}");
        assert!(t["description"].as_str().unwrap().len() > 20);
    }
    let graph = &tools[0];
    assert_eq!(graph["annotations"]["readOnlyHint"], true);
    let publish = &tools[6];
    assert_eq!(publish["annotations"]["readOnlyHint"], false);

    let r = s
        .mcp
        .handle(json!({"jsonrpc": "2.0", "id": 4, "method": "nope"}))
        .await
        .unwrap();
    assert_eq!(r["error"]["code"], -32601);
    let r = s
        .mcp
        .handle(json!({"jsonrpc": "2.0", "id": 5, "method": "tools/call",
            "params": {"name": "nope", "arguments": {}}}))
        .await
        .unwrap();
    assert_eq!(r["error"]["code"], -32602);
}

#[tokio::test]
async fn reads_the_graph_of_both_middlewares() {
    let s = setup(0, false, &[]);
    let g = ok(&s.mcp, "graph", json!({})).await;
    assert_eq!(g["ros2"]["nodes"][0]["name"], "talker");
    assert_eq!(g["ros2"]["nodes"][0]["publishers"][0]["topic"], "/chatter");
    assert_eq!(g["rtm"]["components"][0]["path"], TALKER);
    assert_eq!(g["rtm"]["components"][0]["state"], "ACTIVE");
}

#[tokio::test]
async fn echoes_a_few_messages_of_a_topic_or_port() {
    let s = setup(5, false, &[]);
    let r = ok(&s.mcp, "echo", json!({"name": "/chatter", "count": 3})).await;
    assert_eq!(r["type"], "std_msgs/msg/String");
    let msgs = r["messages"].as_array().unwrap();
    assert_eq!(msgs.len(), 3);
    assert_eq!(msgs[0]["value"], json!({"data": "hello 0"}));
    assert!(msgs[0]["t"].as_f64().unwrap() > 1.0e9);

    // The subscription ends before the count: what came.
    let r = ok(&s.mcp, "echo", json!({"name": "/chatter", "count": 20})).await;
    assert_eq!(r["messages"].as_array().unwrap().len(), 5);

    let r = ok(
        &s.mcp,
        "echo",
        json!({"name": format!("{TALKER}:Talker0.out")}),
    )
    .await;
    assert_eq!(r["messages"][0]["value"], json!({"data": 7}));

    let m = refused(&s.mcp, "echo", json!({"name": "/nothing"})).await;
    assert!(m.contains("no publisher"), "{m}");
    let m = refused(&s.mcp, "echo", json!({"name": "/chatter", "count": 21})).await;
    assert!(m.contains("count"), "{m}");
    let m = refused(&s.mcp, "echo", json!({"name": "/chatter", "seconds": 11})).await;
    assert!(m.contains("seconds"), "{m}");
}

#[tokio::test]
async fn measures_the_rate() {
    let s = setup(4, false, &[]);
    let r = ok(&s.mcp, "rate", json!({"name": "/chatter", "seconds": 1})).await;
    assert_eq!(r["messages"], 4);
    assert_eq!(r["seconds"], 1.0);
    assert_eq!(r["hz"], 4.0);
    assert_eq!(r["averageBytes"], 12.0);
}

#[tokio::test]
async fn parameters_are_read_and_set_only_when_allowed() {
    let s = setup(0, false, &[]);
    let r = ok(
        &s.mcp,
        "get_parameters",
        json!({"node": "/talker", "names": ["rate"]}),
    )
    .await;
    assert_eq!(r["values"]["rate"], 5.0);
    let r = ok(
        &s.mcp,
        "get_parameters",
        json!({"node": TALKER, "names": ["gain"]}),
    )
    .await;
    assert_eq!(r["values"]["gain"], "2");

    let m = refused(
        &s.mcp,
        "set_parameters",
        json!({"node": "/talker", "values": {"rate": 10.0}}),
    )
    .await;
    assert!(m.contains("--allow-write"), "{m}");
    assert!(
        !s.ros2
            .called
            .lock()
            .unwrap()
            .iter()
            .any(|c| c.0.ends_with("/set_parameters"))
    );

    let s = setup(0, false, &["/talker", TALKER]);
    let r = ok(
        &s.mcp,
        "set_parameters",
        json!({"node": "/talker", "values": {"rate": 10.0}}),
    )
    .await;
    assert_eq!(r["results"]["rate"], Json::Null);
    let r = ok(
        &s.mcp,
        "set_parameters",
        json!({"node": TALKER, "values": {"gain": "3"}}),
    )
    .await;
    assert_eq!(r["results"], json!({"gain": null}));
}

#[tokio::test]
async fn read_only_services_are_called_others_only_when_allowed() {
    let s = setup(0, false, &[]);
    let r = ok(
        &s.mcp,
        "call_service",
        json!({"name": "/talker/get_state", "type": "lifecycle_msgs/srv/GetState"}),
    )
    .await;
    assert_eq!(r["response"]["current_state"]["label"], "active");
    let m = refused(
        &s.mcp,
        "call_service",
        json!({"name": "/add", "type": "example_interfaces/srv/AddTwoInts",
            "request": {"a": 1, "b": 2}}),
    )
    .await;
    assert!(m.contains("--allow-write"), "{m}");
    assert_eq!(s.ros2.called.lock().unwrap().len(), 1);

    let s = setup(0, true, &[]);
    let r = ok(
        &s.mcp,
        "call_service",
        json!({"name": "/add", "request": {"a": 1, "b": 2}}),
    )
    .await;
    assert_eq!(r["response"]["sum"], 3);
}

#[tokio::test]
async fn publishes_only_when_allowed() {
    let s = setup(0, false, &[]);
    let m = refused(
        &s.mcp,
        "publish",
        json!({"name": "/cmd", "value": {"data": "go"}}),
    )
    .await;
    assert!(m.contains("--allow-write"), "{m}");
    assert!(s.ros2.published.lock().unwrap().is_empty());

    let s = setup(0, false, &["/cmd"]);
    ok(
        &s.mcp,
        "publish",
        json!({"name": "/cmd", "type": "std_msgs/msg/String", "value": {"data": "go"}}),
    )
    .await;
    assert_eq!(
        *s.ros2.published.lock().unwrap(),
        [("/cmd".to_string(), json!({"data": "go"}))]
    );
    let m = refused(
        &s.mcp,
        "publish",
        json!({"name": format!("{TALKER}:Talker0.in"), "value": {"data": 1}}),
    )
    .await;
    assert!(m.contains("--allow-write"), "{m}");

    let s = setup(0, true, &[]);
    ok(
        &s.mcp,
        "publish",
        json!({"name": format!("{TALKER}:Talker0.in"), "value": {"data": 1}}),
    )
    .await;
    assert_eq!(
        *s.rtm.published.lock().unwrap(),
        [(format!("{TALKER}:Talker0.in"), json!({"data": 1}))]
    );
}

#[tokio::test]
async fn without_openrtm_its_names_are_refused() {
    let ros2 = Arc::new(FakeRos2::new(0));
    let mcp = Mcp {
        ros2,
        rtm: None,
        allow_write: true,
        write_topics: Vec::new(),
    };
    let g = ok(&mcp, "graph", json!({})).await;
    assert_eq!(g["rtm"], Json::Null);
    let m = refused(
        &mcp,
        "echo",
        json!({"name": format!("{TALKER}:Talker0.out")}),
    )
    .await;
    assert!(m.contains("--naming"), "{m}");
}

#[tokio::test]
async fn serves_newline_delimited_json_rpc_on_a_stream() {
    let s = setup(1, false, &[]);
    let (client, server) = tokio::io::duplex(64 * 1024);
    let (server_read, server_write) = tokio::io::split(server);
    let task = tokio::spawn(serve(
        s.mcp.clone(),
        BufReader::new(server_read),
        server_write,
    ));
    let (client_read, mut client_write) = tokio::io::split(client);
    let mut lines = BufReader::new(client_read).lines();

    client_write
        .write_all(b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\",\"params\":{\"protocolVersion\":\"2025-11-25\"}}\n")
        .await
        .unwrap();
    let r: Json = serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
    assert_eq!(r["id"], 1);
    assert_eq!(r["result"]["protocolVersion"], "2025-11-25");

    client_write
        .write_all(b"{\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\"}\nnot json\n")
        .await
        .unwrap();
    let r: Json = serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
    assert_eq!(r["error"]["code"], -32700);
    assert_eq!(r["id"], Json::Null);

    client_write
        .write_all(b"{\"jsonrpc\":\"2.0\",\"id\":\"g\",\"method\":\"tools/call\",\"params\":{\"name\":\"graph\",\"arguments\":{}}}\n")
        .await
        .unwrap();
    let r: Json = serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
    assert_eq!(r["id"], "g");
    assert_eq!(
        r["result"]["structuredContent"]["ros2"]["nodes"][0]["name"],
        "talker"
    );

    // The end of the input ends the server.
    client_write.shutdown().await.unwrap();
    task.await.unwrap().unwrap();
}
