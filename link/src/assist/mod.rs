//! The assistant: a conversation between a language model on this
//! machine (Ollama) and the tools of the ArchitectTree server's MCP
//! (docs/design/local-llm.md of ArchitectTree, phase 23). The server
//! never connects in: the agent calls the model on 127.0.0.1 and the
//! server outward over HTTPS with a personal access token.

pub mod conversation;
pub mod guide;
pub mod llm;
pub mod panel;
pub mod tools;
