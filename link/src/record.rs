//! Recordings: what the agent hears, written to MCAP files in a folder of
//! the machine (never sent to the server), and read back for replay.
//!
//! A ROS 2 topic is written as rosbag2 writes it (profile `ros2`, CDR with
//! a `ros2msg` schema), so that `ros2 bag play` reads the file; the files
//! of `ros2 bag record -s mcap` are read in turn. An OpenRTM-aist port is
//! written as JSON, its kind and type in the channel's metadata.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::fs::File;
use std::io::BufWriter;
use std::path::{Component, Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::backend::LinkError;
use crate::protocol::{ErrorCode, ROS2_TOPIC, RecordingFile};

/// Metadata of a channel: the kind of endpoint (`rtm.port`); absent for
/// ROS 2 topics.
pub const KIND_KEY: &str = "architecttree.kind";
/// Metadata of a channel without a schema: the endpoint's type.
pub const TYPE_KEY: &str = "architecttree.type";
/// The file name's extension.
pub const EXTENSION: &str = "mcap";

/// How the messages of a channel are written.
#[derive(Clone, Debug, PartialEq)]
pub struct Format {
    /// `cdr` or `json`.
    pub message_encoding: String,
    /// The definition of the type, when there is one.
    pub schema: Option<Schema>,
}

impl Format {
    /// JSON, without a schema.
    pub fn json() -> Format {
        Format {
            message_encoding: "json".into(),
            schema: None,
        }
    }
}

/// The definition of a type in a recording.
#[derive(Clone, Debug, PartialEq)]
pub struct Schema {
    /// `pkg/msg/Name`.
    pub name: String,
    /// `ros2msg`.
    pub encoding: String,
    /// The definition's text.
    pub data: Vec<u8>,
}

/// An endpoint recorded.
#[derive(Clone, Debug, PartialEq)]
pub struct Channel {
    /// `ros2.topic` or `rtm.port`.
    pub kind: String,
    /// The topic or port.
    pub name: String,
    /// Its type.
    pub ty: String,
    /// How its messages are written.
    pub format: Format,
}

/// How much was recorded.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Stats {
    /// The messages.
    pub messages: u64,
    /// The first message's time (seconds since 1970).
    pub start: Option<f64>,
    /// The last message's time.
    pub end: Option<f64>,
}

/// An endpoint in a recording.
#[derive(Clone, Debug, PartialEq)]
pub struct ChannelInfo {
    /// `ros2.topic` or `rtm.port`.
    pub kind: String,
    /// The topic or port.
    pub name: String,
    /// Its type.
    pub ty: String,
    /// How many messages it has.
    pub messages: u64,
}

/// What a recording holds.
#[derive(Clone, Debug, PartialEq)]
pub struct Info {
    /// The first message's time.
    pub start: Option<f64>,
    /// The last message's time.
    pub end: Option<f64>,
    /// Its endpoints, in the order they were added.
    pub channels: Vec<ChannelInfo>,
}

/// A message read from a recording.
#[derive(Clone, Debug, PartialEq)]
pub struct Recorded {
    /// The endpoint's kind.
    pub kind: String,
    /// The topic or port.
    pub name: String,
    /// Its type.
    pub ty: String,
    /// `cdr` or `json`.
    pub message_encoding: String,
    /// The type's definition, when the file has one.
    pub schema: Option<Schema>,
    /// When it was received (seconds since 1970).
    pub at: f64,
    /// The message as written.
    pub data: Vec<u8>,
}

fn failed(e: impl std::fmt::Display) -> LinkError {
    LinkError::new(ErrorCode::Backend, format!("recording: {e}"))
}

fn nanos(t: SystemTime) -> u64 {
    t.duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0)
}

fn seconds(ns: u64) -> f64 {
    ns as f64 / 1e9
}

/// Writes one recording.
pub struct Recorder {
    writer: mcap::Writer<BufWriter<File>>,
    channels: Vec<u16>,
    sequences: Vec<u32>,
    stats: Stats,
}

impl std::fmt::Debug for Recorder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Recorder")
            .field("stats", &self.stats)
            .finish_non_exhaustive()
    }
}

impl Recorder {
    /// Starts the file `path` (made anew) with `channels`; messages name
    /// a channel by its place in the list.
    pub fn create(path: &Path, channels: Vec<Channel>) -> Result<Recorder, LinkError> {
        let file = File::create(path).map_err(failed)?;
        let mut writer = mcap::WriteOptions::new()
            .profile("ros2")
            .library(concat!("architecttree-link ", env!("CARGO_PKG_VERSION")))
            .create(BufWriter::new(file))
            .map_err(failed)?;
        let mut ids = Vec::new();
        for c in &channels {
            let schema_id = match &c.format.schema {
                Some(s) => writer
                    .add_schema(&s.name, &s.encoding, &s.data)
                    .map_err(failed)?,
                None => 0,
            };
            let mut metadata = BTreeMap::new();
            if c.kind != ROS2_TOPIC {
                metadata.insert(KIND_KEY.to_string(), c.kind.clone());
            }
            if c.format.schema.is_none() {
                metadata.insert(TYPE_KEY.to_string(), c.ty.clone());
            }
            ids.push(
                writer
                    .add_channel(schema_id, &c.name, &c.format.message_encoding, &metadata)
                    .map_err(failed)?,
            );
        }
        Ok(Recorder {
            writer,
            sequences: vec![0; ids.len()],
            channels: ids,
            stats: Stats::default(),
        })
    }

    /// Writes a message of the channel at `channel`, received `at`.
    pub fn write(&mut self, channel: usize, at: SystemTime, data: &[u8]) -> Result<(), LinkError> {
        let id = *self
            .channels
            .get(channel)
            .ok_or_else(|| failed(format!("no channel {channel}")))?;
        let t = nanos(at);
        self.sequences[channel] += 1;
        self.writer
            .write_to_known_channel(
                &mcap::records::MessageHeader {
                    channel_id: id,
                    sequence: self.sequences[channel],
                    log_time: t,
                    publish_time: t,
                },
                data,
            )
            .map_err(failed)?;
        let s = seconds(t);
        self.stats.messages += 1;
        self.stats.start = Some(self.stats.start.map_or(s, |a| a.min(s)));
        self.stats.end = Some(self.stats.end.map_or(s, |a| a.max(s)));
        Ok(())
    }

    /// Ends the file.
    pub fn finish(mut self) -> Result<Stats, LinkError> {
        self.writer.finish().map_err(failed)?;
        Ok(self.stats)
    }
}

fn channel_kind(c: &mcap::Channel<'_>) -> String {
    c.metadata
        .get(KIND_KEY)
        .cloned()
        .unwrap_or_else(|| ROS2_TOPIC.to_string())
}

fn channel_type(c: &mcap::Channel<'_>) -> String {
    c.schema
        .as_ref()
        .map(|s| s.name.clone())
        .or_else(|| c.metadata.get(TYPE_KEY).cloned())
        .unwrap_or_default()
}

fn read_file(path: &Path) -> Result<Vec<u8>, LinkError> {
    std::fs::read(path)
        .map_err(|e| LinkError::new(ErrorCode::NotFound, format!("{}: {e}", path.display())))
}

fn unreadable(e: impl std::fmt::Display) -> LinkError {
    LinkError::new(
        ErrorCode::BadRequest,
        format!("not a readable MCAP file: {e}"),
    )
}

/// What the recording at `path` holds.
pub fn info(path: &Path) -> Result<Info, LinkError> {
    let bytes = read_file(path)?;
    let summary = mcap::Summary::read(&bytes).map_err(unreadable)?;
    let (mut channels, counts, start, end): (Vec<_>, BTreeMap<u16, u64>, _, _) = match summary {
        Some(s) if s.stats.is_some() => {
            let stats = s.stats.expect("stats");
            let channels = s.channels.into_values().collect();
            let any = stats.message_count > 0;
            (
                channels,
                stats.channel_message_counts,
                any.then(|| seconds(stats.message_start_time)),
                any.then(|| seconds(stats.message_end_time)),
            )
        }
        _ => {
            // No summary (a file cut short): read every message.
            let mut channels: BTreeMap<u16, std::sync::Arc<mcap::Channel<'static>>> =
                BTreeMap::new();
            let mut counts = BTreeMap::new();
            let (mut start, mut end): (Option<u64>, Option<u64>) = (None, None);
            for m in mcap::MessageStream::new(&bytes).map_err(unreadable)? {
                let m = m.map_err(unreadable)?;
                let c = &m.channel;
                channels.entry(c.id).or_insert_with(|| {
                    std::sync::Arc::new(mcap::Channel {
                        id: c.id,
                        topic: c.topic.clone(),
                        schema: c.schema.as_ref().map(|s| {
                            std::sync::Arc::new(mcap::Schema {
                                id: s.id,
                                name: s.name.clone(),
                                encoding: s.encoding.clone(),
                                data: Cow::Owned(s.data.to_vec()),
                            })
                        }),
                        message_encoding: c.message_encoding.clone(),
                        metadata: c.metadata.clone(),
                    })
                });
                *counts.entry(c.id).or_insert(0) += 1;
                start = Some(start.map_or(m.log_time, |s| s.min(m.log_time)));
                end = Some(end.map_or(m.log_time, |e| e.max(m.log_time)));
            }
            (
                channels.into_values().collect(),
                counts,
                start.map(seconds),
                end.map(seconds),
            )
        }
    };
    channels.sort_by_key(|c| c.id);
    Ok(Info {
        start,
        end,
        channels: channels
            .iter()
            .map(|c| ChannelInfo {
                kind: channel_kind(c),
                name: c.topic.clone(),
                ty: channel_type(c),
                messages: counts.get(&c.id).copied().unwrap_or(0),
            })
            .collect(),
    })
}

/// The messages of the recording at `path`, by time: of the endpoints
/// named in `names` (all when `None`), from `from` to `to` (seconds since
/// 1970, both included).
pub fn messages(
    path: &Path,
    names: Option<&[String]>,
    from: Option<f64>,
    to: Option<f64>,
) -> Result<Vec<Recorded>, LinkError> {
    let bytes = read_file(path)?;
    let mut out = Vec::new();
    for m in mcap::MessageStream::new(&bytes).map_err(unreadable)? {
        let m = m.map_err(unreadable)?;
        let at = seconds(m.log_time);
        if from.is_some_and(|f| at < f) || to.is_some_and(|t| at > t) {
            continue;
        }
        let c = &m.channel;
        if names.is_some_and(|n| !n.iter().any(|n| *n == c.topic)) {
            continue;
        }
        out.push(Recorded {
            kind: channel_kind(c),
            name: c.topic.clone(),
            ty: channel_type(c),
            message_encoding: c.message_encoding.clone(),
            schema: c.schema.as_ref().map(|s| Schema {
                name: s.name.clone(),
                encoding: s.encoding.clone(),
                data: s.data.to_vec(),
            }),
            at,
            data: m.data.to_vec(),
        });
    }
    // Chunks need not be in order.
    out.sort_by(|a, b| a.at.total_cmp(&b.at));
    Ok(out)
}

fn is_recording(p: &Path) -> bool {
    p.is_file() && p.extension().is_some_and(|e| e == EXTENSION)
}

fn entry(dir: &Path, path: &Path) -> Option<RecordingFile> {
    let meta = std::fs::metadata(path).ok()?;
    let file = path
        .strip_prefix(dir)
        .ok()?
        .components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect::<Vec<_>>()
        .join("/");
    Some(RecordingFile {
        file,
        size: meta.len(),
        modified: meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_secs_f64()),
    })
}

/// The recordings in `dir` and in its folders one level down (where
/// `ros2 bag record` puts its files), by name.
pub fn list(dir: &Path) -> Vec<RecordingFile> {
    let mut out = Vec::new();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return out;
    };
    for e in entries.flatten() {
        let p = e.path();
        if is_recording(&p) {
            out.extend(entry(dir, &p));
        } else if p.is_dir()
            && let Ok(inner) = std::fs::read_dir(&p)
        {
            for e in inner.flatten() {
                if is_recording(&e.path()) {
                    out.extend(entry(dir, &e.path()));
                }
            }
        }
    }
    out.sort_by(|a, b| a.file.cmp(&b.file));
    out
}

/// The path of the recording `file` (as [`list`] names it) in `dir`;
/// nothing outside of it.
pub fn resolve(dir: &Path, file: &str) -> Result<PathBuf, LinkError> {
    let relative = Path::new(file);
    let parts: Vec<_> = relative.components().collect();
    if file.is_empty()
        || parts.len() > 2
        || !parts.iter().all(|c| matches!(c, Component::Normal(_)))
    {
        return Err(LinkError::new(
            ErrorCode::BadRequest,
            format!("{file:?} is not a recording's name: give one from recordings"),
        ));
    }
    let path = dir.join(relative);
    if !is_recording(&path) {
        return Err(LinkError::new(
            ErrorCode::NotFound,
            format!("no recording {file}"),
        ));
    }
    Ok(path)
}

/// The days since 1970-01-01 as a date (proleptic Gregorian).
fn civil(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let y = yoe + era * 400 + i64::from(m <= 2);
    (y, m, d)
}

/// A new recording's file name: `name` (letters, digits, `-` and `_`
/// kept, others made `_`; `recording` when not given) and the time in
/// UTC.
pub fn file_name(name: Option<&str>, now: SystemTime) -> String {
    let base: String = match name.map(str::trim).filter(|n| !n.is_empty()) {
        Some(n) => n
            .chars()
            .take(60)
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                    c
                } else {
                    '_'
                }
            })
            .collect(),
        None => "recording".into(),
    };
    let secs = now
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let (y, mo, d) = civil(secs.div_euclid(86_400));
    let t = secs.rem_euclid(86_400);
    format!(
        "{base}-{y:04}{mo:02}{d:02}-{:02}{:02}{:02}.{EXTENSION}",
        t / 3600,
        t % 3600 / 60,
        t % 60
    )
}

/// The definitions in a `ros2msg` schema of `name`: its own text, then
/// `MSG: pkg/Name` sections for the types it uses, by `pkg/msg/Name`.
pub fn split_definitions(name: &str, text: &str) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let mut current = name.to_string();
    let mut body = String::new();
    for line in text.lines() {
        if line.len() >= 3 && line.chars().all(|c| c == '=') {
            out.insert(std::mem::take(&mut current), std::mem::take(&mut body));
            continue;
        }
        if let Some(n) = line.strip_prefix("MSG: ") {
            current = full_name(n.trim());
            continue;
        }
        body.push_str(line);
        body.push('\n');
    }
    out.insert(current, body);
    out.retain(|k, _| !k.is_empty());
    out
}

/// `pkg/Name` as `pkg/msg/Name`.
fn full_name(n: &str) -> String {
    match n.split_once('/') {
        Some((pkg, rest)) if !rest.contains('/') => format!("{pkg}/msg/{rest}"),
        _ => n.to_string(),
    }
}
