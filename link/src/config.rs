//! `~/.config/architecttree-link/config.toml`: the same settings as the
//! command line, which wins over it.

use std::path::{Path, PathBuf};

use anyhow::Context as _;
use serde::Deserialize;

/// The default port.
pub const DEFAULT_PORT: u16 = 7447;

/// The settings of the file.
#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields, rename_all = "kebab-case")]
pub struct FileConfig {
    /// The port on 127.0.0.1.
    pub port: Option<u16>,
    /// The ROS 2 domain (else `ROS_DOMAIN_ID`, else 0).
    pub domain: Option<u32>,
    /// Origins accepted besides the defaults.
    pub origins: Vec<String>,
    /// Whether the browser may publish, call services and set parameters.
    pub allow_write: bool,
    /// Topics and services the browser may write to even without
    /// `allow-write`.
    pub write_topics: Vec<String>,
    /// Folders with `.msg` and `.srv` files besides `AMENT_PREFIX_PATH`.
    pub msg_dirs: Vec<PathBuf>,
    /// The OpenRTM-aist naming service (`host:port`); none: no OpenRTM.
    pub naming: Option<String>,
    /// Where the components can reach the agent's in ports (else
    /// 127.0.0.1).
    pub rtm_host: Option<String>,
    /// The folder of recordings (else `~/architecttree-recordings`).
    pub record_dir: Option<PathBuf>,
    /// The ArchitectTree server `compare_model` reads models from (else
    /// <https://architecttree.com>).
    pub server: Option<String>,
    /// Answer the editor's AI panel with a model on Ollama.
    pub assist: bool,
    /// The model of the AI panel, as `ollama list` names it.
    pub model: Option<String>,
    /// Where Ollama listens (else <http://127.0.0.1:11434>).
    pub ollama: Option<String>,
    /// Keep the AI panel's conversations in
    /// `~/architecttree-llm/logs/`.
    pub assist_log: bool,
}

/// Where the AI panel's conversations are kept when asked:
/// `architecttree-llm/logs` in the home folder (with the training data of
/// docs/design/local-llm.md, 23c), else in the current one.
pub fn default_log_dir() -> PathBuf {
    let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    home.join("architecttree-llm").join("logs")
}

/// The default folder of recordings: `architecttree-recordings` in the
/// home folder, else in the current one.
pub fn default_record_dir() -> PathBuf {
    let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    home.join("architecttree-recordings")
}

/// The agent's folder: `$XDG_CONFIG_HOME/architecttree-link`,
/// `~/.config/architecttree-link`, or `%APPDATA%\architecttree-link`.
pub fn config_dir() -> Option<PathBuf> {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            if cfg!(windows) {
                std::env::var_os("APPDATA").map(PathBuf::from)
            } else {
                std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config"))
            }
        })?;
    Some(base.join("architecttree-link"))
}

/// The settings of the file `path`; the defaults when it does not exist.
pub fn load(path: &Path) -> anyhow::Result<FileConfig> {
    match std::fs::read_to_string(path) {
        Ok(text) => toml::from_str(&text).with_context(|| format!("{}", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(FileConfig::default()),
        Err(e) => Err(e).with_context(|| format!("{}", path.display())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_settings() {
        let c: FileConfig = toml::from_str(
            "port = 9000\nallow-write = true\nwrite-topics = [\"/cmd_vel\"]\nmsg-dirs = [\"/opt/msgs\"]\n",
        )
        .unwrap();
        assert_eq!(c.port, Some(9000));
        assert!(c.allow_write);
        assert_eq!(c.write_topics, ["/cmd_vel"]);
        assert_eq!(c.msg_dirs, [PathBuf::from("/opt/msgs")]);
        assert!(toml::from_str::<FileConfig>("unknown = 1").is_err());
        let c: FileConfig =
            toml::from_str("assist = true\nmodel = \"qwen3:30b\"\nassist-log = true\n").unwrap();
        assert!(c.assist && c.assist_log);
        assert_eq!(c.model.as_deref(), Some("qwen3:30b"));
    }
}
