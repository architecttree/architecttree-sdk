//! Recordings: MCAP files in the shape rosbag2 writes (CDR with `ros2msg`
//! schemas for ROS 2, JSON for OpenRTM-aist ports), read back, and
//! rosbag2's own files (chunked, compressed) read too.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::io::BufWriter;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use architecttree_link::backend::Ros2;
use architecttree_link::protocol::{ErrorCode, ROS2_TOPIC, RTM_PORT};
use architecttree_link::record::{self, Channel, Format, Recorder, Schema};
use architecttree_link::ros2::DdsRos2;
use serde_json::json;

const PAIR: &str = "demo_msgs/Inner a\nint32 b\n";
const INNER: &str = "float64 x\nstring label\n";

fn domain() -> u32 {
    120 + std::process::id() % 80
}

fn at(secs: f64) -> SystemTime {
    UNIX_EPOCH + Duration::from_secs_f64(secs)
}

#[test]
fn names_files_and_keeps_them_in_the_folder() {
    let now = at(1_765_500_000.0); // 2025-12-12 00:40:00 UTC
    assert_eq!(
        record::file_name(None, now),
        "recording-20251212-004000.mcap"
    );
    assert_eq!(
        record::file_name(Some("run 1/../x"), now),
        "run_1____x-20251212-004000.mcap"
    );

    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("rosbag2_a")).unwrap();
    std::fs::write(dir.path().join("rosbag2_a/rosbag2_a_0.mcap"), b"x").unwrap();
    std::fs::write(dir.path().join("b.mcap"), b"xy").unwrap();
    std::fs::write(dir.path().join("notes.txt"), b"no").unwrap();
    let files = record::list(dir.path());
    let names: Vec<&str> = files.iter().map(|f| f.file.as_str()).collect();
    assert_eq!(names, ["b.mcap", "rosbag2_a/rosbag2_a_0.mcap"]);
    assert_eq!(files[0].size, 2);

    assert!(record::resolve(dir.path(), "b.mcap").is_ok());
    assert!(record::resolve(dir.path(), "rosbag2_a/rosbag2_a_0.mcap").is_ok());
    for bad in [
        "../b.mcap",
        "/etc/passwd",
        "rosbag2_a/../../b.mcap",
        "notes.txt",
        "missing.mcap",
        "",
    ] {
        let e = record::resolve(dir.path(), bad).unwrap_err();
        assert!(
            matches!(e.code, ErrorCode::NotFound | ErrorCode::BadRequest),
            "{bad}: {e:?}"
        );
    }
}

#[test]
fn writes_and_reads_a_recording() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("r.mcap");
    let mut r = Recorder::create(
        &path,
        vec![
            Channel {
                kind: ROS2_TOPIC.into(),
                name: "/chatter".into(),
                ty: "std_msgs/msg/String".into(),
                format: Format {
                    message_encoding: "cdr".into(),
                    schema: Some(Schema {
                        name: "std_msgs/msg/String".into(),
                        encoding: "ros2msg".into(),
                        data: b"string data\n".to_vec(),
                    }),
                },
            },
            Channel {
                kind: RTM_PORT.into(),
                name: "host.host_cxt/Talker0.rtc:out".into(),
                ty: "IDL:RTC/TimedLong:1.0".into(),
                format: Format::json(),
            },
        ],
    )
    .unwrap();
    r.write(0, at(10.0), &[0, 1, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0])
        .unwrap();
    r.write(1, at(10.5), br#"{"data":5}"#).unwrap();
    r.write(0, at(11.0), &[0, 1, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0])
        .unwrap();
    let stats = r.finish().unwrap();
    assert_eq!(stats.messages, 3);
    assert_eq!(stats.start, Some(10.0));
    assert_eq!(stats.end, Some(11.0));

    // rosbag2's fields, as `ros2 bag info` reads them.
    let bytes = std::fs::read(&path).unwrap();
    let summary = mcap::Summary::read(&bytes).unwrap().unwrap();
    let chatter = summary
        .channels
        .values()
        .find(|c| c.topic == "/chatter")
        .unwrap();
    assert_eq!(chatter.message_encoding, "cdr");
    let s = chatter.schema.as_ref().unwrap();
    assert_eq!(s.name, "std_msgs/msg/String");
    assert_eq!(s.encoding, "ros2msg");
    assert_eq!(&s.data[..], b"string data\n");

    let info = record::info(&path).unwrap();
    assert_eq!(info.start, Some(10.0));
    assert_eq!(info.end, Some(11.0));
    let channels: Vec<(&str, &str, &str, u64)> = info
        .channels
        .iter()
        .map(|c| (c.kind.as_str(), c.name.as_str(), c.ty.as_str(), c.messages))
        .collect();
    assert_eq!(
        channels,
        [
            (ROS2_TOPIC, "/chatter", "std_msgs/msg/String", 2),
            (
                RTM_PORT,
                "host.host_cxt/Talker0.rtc:out",
                "IDL:RTC/TimedLong:1.0",
                1
            ),
        ]
    );

    let all = record::messages(&path, None, None, None).unwrap();
    let times: Vec<f64> = all.iter().map(|m| m.at).collect();
    assert_eq!(times, [10.0, 10.5, 11.0]);
    assert_eq!(all[1].kind, RTM_PORT);
    assert_eq!(all[1].message_encoding, "json");
    assert_eq!(all[1].data, br#"{"data":5}"#);
    assert_eq!(all[0].schema.as_ref().unwrap().encoding, "ros2msg");

    let some = record::messages(&path, Some(&["/chatter".to_string()]), Some(10.2), None).unwrap();
    assert_eq!(some.len(), 1);
    assert_eq!(some[0].at, 11.0);
    let none = record::messages(&path, None, Some(10.6), Some(10.9)).unwrap();
    assert!(none.is_empty());
}

/// A file as rosbag2 writes it: zstd chunks, QoS metadata on channels.
#[test]
fn reads_rosbag2_files() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("bag_0.mcap");
    {
        let f = BufWriter::new(std::fs::File::create(&path).unwrap());
        let mut w = mcap::WriteOptions::new()
            .profile("ros2")
            .compression(Some(mcap::Compression::Zstd))
            .create(f)
            .unwrap();
        let schema = Arc::new(mcap::Schema {
            id: 1,
            name: "std_msgs/msg/String".into(),
            encoding: "ros2msg".into(),
            data: Cow::Borrowed(b"string data\n"),
        });
        let mut metadata = BTreeMap::new();
        metadata.insert(
            "offered_qos_profiles".to_string(),
            "- history: 3".to_string(),
        );
        let channel = Arc::new(mcap::Channel {
            id: 1,
            topic: "/rosout_like".into(),
            schema: Some(schema),
            message_encoding: "cdr".into(),
            metadata,
        });
        for i in 0..3u64 {
            w.write(&mcap::Message {
                channel: channel.clone(),
                sequence: i as u32,
                log_time: 5_000_000_000 + i * 100_000_000,
                publish_time: 5_000_000_000 + i * 100_000_000,
                data: Cow::Borrowed(&[0, 1, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0]),
            })
            .unwrap();
        }
        w.finish().unwrap();
    }
    let info = record::info(&path).unwrap();
    assert_eq!(info.channels.len(), 1);
    assert_eq!(info.channels[0].kind, ROS2_TOPIC);
    assert_eq!(info.channels[0].messages, 3);
    assert_eq!(info.start, Some(5.0));
    let m = record::messages(&path, None, None, None).unwrap();
    assert_eq!(m.len(), 3);
    assert!((m[2].at - 5.2).abs() < 1e-9);
}

#[test]
fn encodes_ros2_messages_as_cdr_with_their_definitions() {
    let agent = DdsRos2::new(domain(), &[]).unwrap();
    let mut defs = BTreeMap::new();
    defs.insert("demo_msgs/msg/Pair".to_string(), PAIR.to_string());
    defs.insert("demo_msgs/msg/Inner".to_string(), INNER.to_string());
    agent.add_types(&defs).unwrap();

    let format = agent.format("demo_msgs/msg/Pair").unwrap();
    assert_eq!(format.message_encoding, "cdr");
    let schema = format.schema.unwrap();
    assert_eq!(schema.name, "demo_msgs/msg/Pair");
    assert_eq!(schema.encoding, "ros2msg");
    let text = String::from_utf8(schema.data.clone()).unwrap();
    assert_eq!(
        text,
        "demo_msgs/Inner a\nint32 b\n\
         ================================================================================\n\
         MSG: demo_msgs/Inner\nfloat64 x\nstring label\n"
    );

    let value = json!({"a": {"x": 1.5, "label": "here"}, "b": 7});
    let data = agent.encode("demo_msgs/msg/Pair", &value).unwrap();
    // The encapsulation header of plain CDR, little endian.
    assert_eq!(&data[..4], &[0, 1, 0, 0]);
    assert_eq!(
        agent
            .decode("demo_msgs/msg/Pair", "cdr", Some(&schema), &data)
            .unwrap(),
        value
    );

    // Another agent without the types reads it from the recording's
    // schema alone.
    let other = DdsRos2::new(domain(), &[]).unwrap();
    assert_eq!(
        other
            .decode("demo_msgs/msg/Pair", "cdr", Some(&schema), &data)
            .unwrap(),
        value
    );
    let e = DdsRos2::new(domain(), &[])
        .unwrap()
        .decode("demo_msgs/msg/Pair", "cdr", None, &data)
        .unwrap_err();
    assert_eq!(e.code, ErrorCode::TypeNotFound);

    // JSON is read as it is.
    assert_eq!(
        agent
            .decode("demo_msgs/msg/Pair", "json", None, br#"{"b":1}"#)
            .unwrap(),
        json!({"b": 1})
    );
}
