//! The guide the model is given as its instructions: SysML v2 in short,
//! how to change a model with the tools, and to check after writing.
//! The server hands out the same text as the MCP prompt [`GUIDE_PROMPT`]
//! (docs/design/local-llm.md, #606; its copy is
//! backend/src/mcp/sysml-v2-guide.md, kept equal by a backend test). The
//! server's is used when it can be read, else the built-in [`GUIDE`].

/// The name of the guide among the server's MCP prompts.
pub const GUIDE_PROMPT: &str = "sysml-v2-guide";

/// The guide built into the agent, for a server without the prompt.
pub const GUIDE: &str = include_str!("guide.md");
