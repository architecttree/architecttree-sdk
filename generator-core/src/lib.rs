//! Generator packs and template generators (docs/design/code-generators.md),
//! shared by the server (backend/src/generation/) and the CLI
//! architecttree-gen (sdk/cli).

pub mod pack;
pub mod template;

/// The version of the generation model (sdk/generation-model.schema.json)
/// the server makes.
pub const SCHEMA_VERSION: i64 = 1;

/// A sha256 as lowercase hex.
pub fn sha256_hex(data: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(data)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}
