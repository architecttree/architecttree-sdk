//! `architecttree-link`: connects the ArchitectTree editor in a browser to
//! the ROS 2 and OpenRTM-aist systems running on this machine (docs/design/live-simulation.md
//! of ArchitectTree, phase 20).
//!
//! The browser cannot speak DDS, so this agent does, with rustorb-dds, and
//! talks with the browser over a WebSocket on 127.0.0.1 only
//! ([`protocol`], `protocol.schema.json`). Only the origins of
//! ArchitectTree may connect, after pairing with a code shown in the
//! terminal; by default nothing is written to the running system.

pub mod assist;
pub mod auth;
pub mod backend;
pub mod binding;
pub mod config;
pub mod eval;
pub mod graph;
pub mod json;
pub mod mcp;
pub mod models;
pub mod params;
pub mod protocol;
pub mod record;
pub mod ros2;
pub mod rtm;
pub mod server;
