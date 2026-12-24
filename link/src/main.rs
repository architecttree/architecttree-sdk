//! `architecttree-link`: the agent the ArchitectTree editor connects to.

use std::path::PathBuf;
use std::sync::Arc;

use anyhow::Context as _;
use architecttree_link::assist::conversation::DEFAULT_MAX_TURNS;
use architecttree_link::assist::llm::{DEFAULT_NUM_CTX, DEFAULT_OLLAMA, Ollama};
use architecttree_link::assist::panel::Assistant;
use architecttree_link::assist::tools::{Profile, ServerMcp};
use architecttree_link::auth::{DEFAULT_ORIGINS, Pairing, TokenStore};
use architecttree_link::backend::Rtm;
use architecttree_link::config::{self, DEFAULT_PORT, FileConfig};
use architecttree_link::eval::{self, EvalArgs};
use architecttree_link::mcp::{self, Mcp};
use architecttree_link::models::{DEFAULT_SERVER, ServerModels};
use architecttree_link::ros2::DdsRos2;
use architecttree_link::rtm::CorbaRtm;
use architecttree_link::server::{Agent, Settings, router};
use clap::{Parser, Subcommand};

/// Connects the ArchitectTree editor in your browser to the ROS 2 system
/// running on this machine. Listens on 127.0.0.1 only; the browser pairs
/// with a code shown here. Read-only unless started with --allow-write.
#[derive(Debug, Parser)]
#[command(version)]
struct Cli {
    #[command(subcommand)]
    command: Option<Command>,
    /// The port on 127.0.0.1 [default: 7447].
    #[arg(long)]
    port: Option<u16>,
    /// The ROS 2 domain [default: ROS_DOMAIN_ID, else 0].
    #[arg(long)]
    domain: Option<u32>,
    /// Let the browser publish, call services and set parameters.
    #[arg(long)]
    allow_write: bool,
    /// A topic, service or node the browser may write to without
    /// --allow-write (repeatable).
    #[arg(long = "write-topic", value_name = "NAME")]
    write_topics: Vec<String>,
    /// Another origin that may connect, such as https://example.com
    /// (repeatable).
    #[arg(long = "origin", value_name = "ORIGIN")]
    origins: Vec<String>,
    /// A folder of .msg and .srv files, besides AMENT_PREFIX_PATH
    /// (repeatable).
    #[arg(long = "msg-dir", value_name = "DIR")]
    msg_dirs: Vec<PathBuf>,
    /// The OpenRTM-aist naming service, such as localhost:2809 (OpenRTM is
    /// off without it).
    #[arg(long, value_name = "HOST:PORT")]
    naming: Option<String>,
    /// The address OpenRTM-aist components reach the agent at, when they
    /// run on another machine [default: 127.0.0.1].
    #[arg(long, value_name = "HOST")]
    rtm_host: Option<String>,
    /// The folder recordings are written to and read from; put rosbag2
    /// MCAP files here to replay them [default: ~/architecttree-recordings].
    #[arg(long, value_name = "DIR")]
    record_dir: Option<PathBuf>,
    /// The ArchitectTree server `mcp`'s compare_model reads models from
    /// (with ARCHITECTTREE_TOKEN for projects that are not public)
    /// [default: https://architecttree.com].
    #[arg(long, value_name = "URL")]
    server: Option<String>,
    /// Answer the editor's AI panel with a model on Ollama, working on
    /// --server with ARCHITECTTREE_TOKEN (a personal access token).
    #[arg(long)]
    assist: bool,
    /// The model of the AI panel, as `ollama list` names it.
    #[arg(long)]
    model: Option<String>,
    /// Ollama [default: http://127.0.0.1:11434].
    #[arg(long, value_name = "URL")]
    ollama: Option<String>,
    /// The model's context length, in tokens.
    #[arg(long, default_value_t = DEFAULT_NUM_CTX)]
    num_ctx: u32,
    /// The tools offered to the model: modeling (read, edit, import,
    /// check) or full.
    #[arg(long, value_enum, default_value = "modeling")]
    profile: Profile,
    /// Keep the AI panel's conversations in ~/architecttree-llm/logs/
    /// (JSONL, on this machine only).
    #[arg(long)]
    assist_log: bool,
    /// The settings file [default: ~/.config/architecttree-link/config.toml].
    #[arg(long)]
    config: Option<PathBuf>,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Lists the browsers paired (by origin), or revokes their tokens.
    Tokens {
        #[command(subcommand)]
        action: Option<TokensAction>,
    },
    /// Runs as a local MCP server on stdin and stdout, for Claude Code,
    /// Claude Desktop and other MCP clients (no browser, no pairing). The
    /// same options apply; read-only unless --allow-write.
    Mcp,
    /// Measures how well a model on Ollama works ArchitectTree models
    /// through the server's MCP: runs the evaluation cases, each in a
    /// fresh project, and writes a Markdown table and JSON.
    Eval(Box<EvalArgs>),
}

#[derive(Debug, Subcommand)]
enum TokensAction {
    /// Lists the tokens.
    List,
    /// Revokes a token by its id, or `all`.
    Revoke { id: String },
}

fn tokens_path() -> anyhow::Result<PathBuf> {
    Ok(config::config_dir()
        .context("no home folder to keep the tokens in")?
        .join("tokens.json"))
}

fn access(allow_write: bool, write_topics: &[String]) -> String {
    if allow_write {
        "may write".to_string()
    } else if write_topics.is_empty() {
        "read-only".to_string()
    } else {
        format!("may write to {} only", write_topics.join(", "))
    }
}

fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();
    if let Some(Command::Eval(args)) = &cli.command {
        std::process::exit(eval::command(args)?);
    }
    if let Some(Command::Tokens { action }) = &cli.command {
        let store = TokenStore::open(tokens_path()?)?;
        match action {
            None | Some(TokensAction::List) => {
                let tokens = store.list();
                if tokens.is_empty() {
                    println!("No browser is paired.");
                }
                for t in tokens {
                    println!(
                        "{}  {}  paired at {} (Unix time)",
                        t.id, t.origin, t.created
                    );
                }
            }
            Some(TokensAction::Revoke { id }) => {
                let n = store.revoke(id)?;
                println!("Revoked {n} token(s).");
            }
        }
        return Ok(());
    }

    let file = match &cli.config {
        Some(p) => config::load(p)?,
        None => match config::config_dir() {
            Some(d) => config::load(&d.join("config.toml"))?,
            None => FileConfig::default(),
        },
    };
    let port = cli.port.or(file.port).unwrap_or(DEFAULT_PORT);
    let domain = match cli.domain.or(file.domain) {
        Some(d) => d,
        None => match std::env::var("ROS_DOMAIN_ID") {
            Ok(v) if !v.is_empty() => v.parse().context("ROS_DOMAIN_ID")?,
            _ => 0,
        },
    };
    let mut origins: Vec<String> = DEFAULT_ORIGINS.iter().map(|s| s.to_string()).collect();
    origins.extend(file.origins.iter().chain(&cli.origins).cloned());
    let mut write_topics = file.write_topics.clone();
    write_topics.extend(cli.write_topics.iter().cloned());
    let allow_write = cli.allow_write || file.allow_write;
    let mut msg_dirs = cli.msg_dirs.clone();
    msg_dirs.extend(file.msg_dirs.iter().cloned());

    let record_dir = cli
        .record_dir
        .clone()
        .or(file.record_dir.clone())
        .unwrap_or_else(config::default_record_dir);

    let ros2 = DdsRos2::new(domain, &msg_dirs).context("joining ROS 2 (DDS)")?;
    let naming = cli.naming.clone().or(file.naming.clone());
    let rtm: Option<Arc<dyn Rtm>> = match &naming {
        Some(n) => {
            let host = cli
                .rtm_host
                .clone()
                .or(file.rtm_host.clone())
                .unwrap_or_else(|| "127.0.0.1".into());
            Some(Arc::new(
                CorbaRtm::new(n, &host)
                    .map_err(|e| anyhow::anyhow!("{e}"))
                    .context("starting the CORBA side for OpenRTM-aist")?,
            ))
        }
        None => None,
    };
    if let Some(Command::Mcp) = &cli.command {
        // stdout carries the protocol only: everything else goes to stderr.
        let mcp = Arc::new(Mcp {
            ros2: Arc::new(ros2),
            rtm,
            allow_write,
            write_topics: write_topics.clone(),
            models: Arc::new(ServerModels::new(
                cli.server
                    .as_deref()
                    .or(file.server.as_deref())
                    .unwrap_or(DEFAULT_SERVER),
                std::env::var("ARCHITECTTREE_TOKEN").ok(),
            )),
        });
        eprintln!(
            "architecttree-link {} as an MCP server on stdio (ROS 2 domain {domain}{}, {}).",
            env!("CARGO_PKG_VERSION"),
            naming
                .as_deref()
                .map(|n| format!(", OpenRTM naming {n}"))
                .unwrap_or_default(),
            access(allow_write, &write_topics)
        );
        let runtime = tokio::runtime::Runtime::new()?;
        return runtime.block_on(async move {
            let input = tokio::io::BufReader::new(tokio::io::stdin());
            mcp::serve(mcp, input, tokio::io::stdout()).await?;
            Ok(())
        });
    }
    let server = cli
        .server
        .clone()
        .or(file.server.clone())
        .unwrap_or_else(|| DEFAULT_SERVER.to_string());
    let assist = if cli.assist || file.assist {
        let model = cli
            .model
            .clone()
            .or(file.model.clone())
            .context("--assist needs --model, as `ollama list` names it")?;
        let token = std::env::var("ARCHITECTTREE_TOKEN")
            .ok()
            .filter(|t| !t.is_empty())
            .with_context(|| {
                format!("--assist needs ARCHITECTTREE_TOKEN, a personal access token of {server}")
            })?;
        let ollama = cli
            .ollama
            .clone()
            .or(file.ollama.clone())
            .unwrap_or_else(|| DEFAULT_OLLAMA.to_string());
        Some(Arc::new(Assistant {
            llm: Box::new(Ollama::new(&ollama, &model, cli.num_ctx)),
            tools: Box::new(ServerMcp::new(&server, Some(token))),
            server: server.clone(),
            model,
            profile: cli.profile,
            max_turns: DEFAULT_MAX_TURNS,
            log_dir: (cli.assist_log || file.assist_log).then(config::default_log_dir),
        }))
    } else {
        None
    };
    let assist_line = assist.as_ref().map(|a| {
        format!(
            "AI panel: {} on {}, working on {}{}.",
            a.model,
            cli.ollama
                .clone()
                .or(file.ollama.clone())
                .unwrap_or_else(|| DEFAULT_OLLAMA.to_string()),
            a.server,
            a.log_dir
                .as_ref()
                .map(|d| format!(", conversations kept in {}", d.display()))
                .unwrap_or_default()
        )
    });
    let agent = Arc::new(Agent {
        settings: Settings {
            port,
            origins,
            allow_write,
            write_topics: write_topics.clone(),
            record_dir: record_dir.clone(),
        },
        ros2: Arc::new(ros2),
        rtm,
        pairing: Pairing::default(),
        tokens: TokenStore::open(tokens_path()?)?,
        show_code: Box::new(|origin, code| {
            eprintln!(
                "\nPairing code for {origin}: {code}  (enter it in the browser; valid for 5 minutes)\n"
            );
        }),
        assist,
    });

    let runtime = tokio::runtime::Runtime::new()?;
    runtime.block_on(async move {
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", port))
            .await
            .with_context(|| {
                format!("listening on 127.0.0.1:{port} (is another agent running?)")
            })?;
        let access = access(allow_write, &write_topics);
        eprintln!(
            "architecttree-link {} on ws://127.0.0.1:{port} (ROS 2 domain {domain}{}, {access}).",
            env!("CARGO_PKG_VERSION"),
            naming
                .as_deref()
                .map(|n| format!(", OpenRTM naming {n}"))
                .unwrap_or_default()
        );
        eprintln!("Recordings in {}.", record_dir.display());
        if let Some(line) = &assist_line {
            eprintln!("{line}");
        }
        eprintln!("Connect from the editor of ArchitectTree. Ctrl-C to stop.");
        axum::serve(listener, router(agent))
            .with_graceful_shutdown(async {
                let _ = tokio::signal::ctrl_c().await;
            })
            .await?;
        Ok(())
    })
}
