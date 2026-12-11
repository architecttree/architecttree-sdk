//! The real ROS 2 side against ROS 2 nodes made with rustorb-dds-ros2 in
//! the same process (as ROS 2 itself would be seen on DDS): the graph,
//! subscribing, publishing and calling a service.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use architecttree_link::backend::Ros2;
use architecttree_link::ros2::DdsRos2;
use rustorb_dds::rpc::{Replier, RpcConfig};
use rustorb_dds_ros2::{QosProfile, RosParticipant, TypeLibrary, UserData, Value};
use serde_json::json;

const STRING: &str = "string data\n";
const ADD: &str = "int64 a\nint64 b\n---\nint64 sum\n";

/// A domain of its own for each test run, away from a ROS 2 on this
/// machine (domain 0).
fn domain() -> u32 {
    100 + std::process::id() % 100
}

fn eventually<T>(what: &str, mut f: impl FnMut() -> Option<T>) -> T {
    let until = Instant::now() + Duration::from_secs(20);
    loop {
        if let Some(v) = f() {
            return v;
        }
        assert!(Instant::now() < until, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn talks_with_ros2_nodes() {
    let domain = domain();
    let mut types = TypeLibrary::with_dirs::<&str>([]);
    types.add_text("std_msgs/msg/String", STRING).unwrap();
    types
        .add_text("example_interfaces/srv/AddTwoInts", ADD)
        .unwrap();
    let string = types.message("std_msgs/msg/String").unwrap();
    let ros = RosParticipant::new(domain).unwrap();
    let node = ros.create_node("/demo", "talker").unwrap();
    let chatter = node
        .create_publisher("chatter", &string, &QosProfile::DEFAULT, &UserData::new())
        .unwrap();
    let heard = node
        .create_subscription("heard", &string, &QosProfile::DEFAULT, &UserData::new())
        .unwrap();

    let agent = DdsRos2::new(domain, &[]).unwrap();
    let mut defs = BTreeMap::new();
    defs.insert("std_msgs/msg/String".to_string(), STRING.to_string());
    defs.insert(
        "example_interfaces/srv/AddTwoInts".to_string(),
        ADD.to_string(),
    );
    agent.add_types(&defs).unwrap();

    // The graph, without the agent's own node.
    let g = eventually("the talker in the graph", || {
        let g = agent.graph().unwrap();
        g.nodes
            .iter()
            .any(|n| n.name == "talker" && !n.publishers.is_empty() && !n.subscribers.is_empty())
            .then_some(g)
    });
    assert!(g.nodes.iter().all(|n| n.name != "architecttree_link"));
    let talker = g.nodes.iter().find(|n| n.name == "talker").unwrap();
    assert_eq!(talker.namespace, "/demo");
    assert_eq!(talker.publishers[0].topic, "/demo/chatter");
    assert_eq!(talker.publishers[0].ty, "std_msgs/msg/String");

    // Subscribing with the type the publisher has.
    let mut sub = agent.subscribe("/demo/chatter", None, None).unwrap();
    assert_eq!(sub.ty, "std_msgs/msg/String");
    let mut n = 0;
    let got = loop {
        n += 1;
        chatter
            .publish(&Value::Struct(vec![(
                "data".into(),
                Value::String(format!("hello {n}")),
            )]))
            .unwrap();
        if let Ok(Some(r)) =
            tokio::time::timeout(Duration::from_millis(200), sub.samples.recv()).await
        {
            break r;
        }
        assert!(n < 100, "no sample");
    };
    assert!(
        got.value.unwrap()["data"]
            .as_str()
            .unwrap()
            .starts_with("hello ")
    );

    // Publishing to the node.
    let got = eventually("the agent's message", || {
        agent
            .publish(
                "/demo/heard",
                Some("std_msgs/msg/String"),
                &json!({"data": "from the browser"}),
            )
            .unwrap();
        std::thread::sleep(Duration::from_millis(100));
        heard.take().unwrap().into_iter().next()
    });
    assert_eq!(
        got.0.get("data"),
        Some(&Value::String("from the browser".into()))
    );

    // Calling a service the node serves.
    let add = {
        let mut t = TypeLibrary::new();
        t.add_text("example_interfaces/srv/AddTwoInts", ADD)
            .unwrap();
        t.service("example_interfaces/srv/AddTwoInts").unwrap()
    };
    let (rq, rr) = node.service_topics("add").unwrap();
    let p = ros.participant();
    let request_topic = p
        .create_dynamic_topic(&rq, add.request().dynamic_type())
        .unwrap();
    let reply_topic = p
        .create_dynamic_topic(&rr, add.response().dynamic_type())
        .unwrap();
    let replier = Replier::with_topics(
        p,
        &request_topic,
        &reply_topic,
        &RpcConfig::with_topics(&rq, &rr),
    )
    .unwrap();
    let server = std::thread::spawn(move || {
        let requests = replier.receive_requests(Duration::from_secs(20)).unwrap();
        let r = &requests[0];
        let v = add.request().from_data(&r.data).unwrap();
        let sum = match (v.get("a"), v.get("b")) {
            (Some(Value::Int(a)), Some(Value::Int(b))) => a + b,
            other => panic!("{other:?}"),
        };
        let reply = add
            .response()
            .to_data(&Value::Struct(vec![("sum".into(), Value::Int(sum))]))
            .unwrap();
        replier.send_reply(&reply, &r.id).unwrap();
        std::thread::sleep(Duration::from_secs(1));
    });
    let response = tokio::task::spawn_blocking(move || {
        agent.call(
            "/demo/add",
            None,
            &json!({"a": 2, "b": "40"}),
            Duration::from_secs(20),
        )
    })
    .await
    .unwrap()
    .unwrap();
    assert_eq!(response, json!({"sum": 42}));
    server.join().unwrap();
}
