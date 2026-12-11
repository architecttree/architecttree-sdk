//! Who may connect: the browser's origin, a pairing code shown in the
//! terminal, and the tokens pairing gives.

use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime};

use anyhow::Context as _;
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use rand::Rng as _;
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use std::io::Write as _;

/// The origins accepted by default: ArchitectTree, its staging and the
/// development server.
pub const DEFAULT_ORIGINS: &[&str] = &[
    "https://architecttree.com",
    "https://staging.architecttree.com",
    "http://localhost:5173",
];

/// How long a pairing code is valid.
pub const CODE_LIFETIME: Duration = Duration::from_secs(300);
/// Wrong codes after which the code is thrown away.
pub const MAX_ATTEMPTS: u32 = 5;

/// Whether `origin` is one of `allowed` (exactly, without a trailing
/// slash).
pub fn origin_allowed(allowed: &[String], origin: &str) -> bool {
    let origin = origin.strip_suffix('/').unwrap_or(origin);
    !origin.is_empty()
        && allowed
            .iter()
            .any(|a| a.strip_suffix('/').unwrap_or(a) == origin)
}

/// Whether the Host header names this machine's loopback on `port`
/// (against DNS rebinding).
pub fn host_allowed(host: &str, port: u16) -> bool {
    ["127.0.0.1", "localhost", "[::1]"]
        .iter()
        .any(|h| host.eq_ignore_ascii_case(&format!("{h}:{port}")))
}

/// The pairing code in force, if any.
#[derive(Debug, Default)]
pub struct Pairing {
    active: Mutex<Option<ActiveCode>>,
}

#[derive(Debug)]
struct ActiveCode {
    code: String,
    origin: String,
    until: Instant,
    attempts: u32,
}

impl Pairing {
    /// The code for `origin`: the one in force, else a new one (`true`
    /// when new, to be shown).
    pub fn code(&self, origin: &str, now: Instant) -> (String, bool) {
        let mut active = self.active.lock().expect("not poisoned");
        if let Some(a) = active.as_ref()
            && a.origin == origin
            && now < a.until
        {
            return (a.code.clone(), false);
        }
        let code = format!("{:06}", rand::rng().random_range(0..1_000_000u32));
        *active = Some(ActiveCode {
            code: code.clone(),
            origin: origin.to_string(),
            until: now + CODE_LIFETIME,
            attempts: 0,
        });
        (code, true)
    }

    /// Whether `code` is the code in force for `origin`; a right code is
    /// used up, and too many wrong ones throw it away.
    pub fn check(&self, origin: &str, code: &str, now: Instant) -> bool {
        let mut active = self.active.lock().expect("not poisoned");
        let Some(a) = active.as_mut() else {
            return false;
        };
        if now >= a.until {
            *active = None;
            return false;
        }
        if a.origin == origin && same(a.code.as_bytes(), code.as_bytes()) {
            *active = None;
            return true;
        }
        a.attempts += 1;
        if a.attempts >= MAX_ATTEMPTS {
            *active = None;
        }
        false
    }
}

/// A token given by pairing, as kept on disk: its hash, not the token.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct TokenRecord {
    /// Short, to name it in `tokens revoke`.
    pub id: String,
    /// SHA-256 of the token, hex.
    pub hash: String,
    /// The origin it was given to; it is valid there only.
    pub origin: String,
    /// Seconds since 1970.
    pub created: u64,
}

/// The tokens, kept in a file (or only in memory, for tests).
#[derive(Debug)]
pub struct TokenStore {
    path: Option<PathBuf>,
    tokens: Mutex<Vec<TokenRecord>>,
}

impl TokenStore {
    /// The tokens of the file `path` (none if it does not exist yet).
    pub fn open(path: PathBuf) -> anyhow::Result<TokenStore> {
        let tokens = match std::fs::read_to_string(&path) {
            Ok(text) => {
                serde_json::from_str(&text).with_context(|| format!("{}", path.display()))?
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(e) => return Err(e).with_context(|| format!("{}", path.display())),
        };
        Ok(TokenStore {
            path: Some(path),
            tokens: Mutex::new(tokens),
        })
    }

    /// Tokens kept in memory only.
    pub fn in_memory() -> TokenStore {
        TokenStore {
            path: None,
            tokens: Mutex::new(Vec::new()),
        }
    }

    /// A new token for `origin`.
    pub fn issue(&self, origin: &str, now: SystemTime) -> anyhow::Result<String> {
        let mut bytes = [0u8; 32];
        rand::rng().fill(&mut bytes);
        let token = format!("atl_{}", URL_SAFE_NO_PAD.encode(bytes));
        let hash = hash(&token);
        let mut tokens = self.tokens.lock().expect("not poisoned");
        tokens.push(TokenRecord {
            id: hash[..8].to_string(),
            hash,
            origin: origin.to_string(),
            created: now
                .duration_since(SystemTime::UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0),
        });
        self.save(&tokens)?;
        Ok(token)
    }

    /// Whether `token` was given to `origin` and not revoked.
    pub fn verify(&self, token: &str, origin: &str) -> bool {
        let h = hash(token);
        self.tokens
            .lock()
            .expect("not poisoned")
            .iter()
            .any(|t| same(t.hash.as_bytes(), h.as_bytes()) && t.origin == origin)
    }

    /// The tokens.
    pub fn list(&self) -> Vec<TokenRecord> {
        self.tokens.lock().expect("not poisoned").clone()
    }

    /// Revokes the token `id` (`all`: every one); how many were revoked.
    pub fn revoke(&self, id: &str) -> anyhow::Result<usize> {
        let mut tokens = self.tokens.lock().expect("not poisoned");
        let before = tokens.len();
        tokens.retain(|t| id != "all" && t.id != id);
        let n = before - tokens.len();
        if n > 0 {
            self.save(&tokens)?;
        }
        Ok(n)
    }

    fn save(&self, tokens: &[TokenRecord]) -> anyhow::Result<()> {
        let Some(path) = &self.path else {
            return Ok(());
        };
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = path.with_extension("json.tmp");
        {
            let mut options = std::fs::OpenOptions::new();
            options.write(true).create(true).truncate(true);
            #[cfg(unix)]
            std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
            let mut f = options.open(&tmp)?;
            f.write_all(serde_json::to_string_pretty(tokens)?.as_bytes())?;
        }
        std::fs::rename(&tmp, path)?;
        Ok(())
    }
}

/// SHA-256 of `token`, hex.
fn hash(token: &str) -> String {
    Sha256::digest(token.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Compares without stopping at the first difference.
fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_only_the_listed_origins() {
        let allowed: Vec<String> = DEFAULT_ORIGINS.iter().map(|s| s.to_string()).collect();
        assert!(origin_allowed(&allowed, "https://architecttree.com"));
        assert!(origin_allowed(&allowed, "https://architecttree.com/"));
        assert!(!origin_allowed(&allowed, "https://evil.example"));
        assert!(!origin_allowed(
            &allowed,
            "https://architecttree.com.evil.example"
        ));
        assert!(!origin_allowed(&allowed, "null"));
        assert!(!origin_allowed(&allowed, ""));
    }

    #[test]
    fn accepts_only_loopback_hosts() {
        assert!(host_allowed("127.0.0.1:7447", 7447));
        assert!(host_allowed("localhost:7447", 7447));
        assert!(host_allowed("[::1]:7447", 7447));
        assert!(!host_allowed("127.0.0.1:7448", 7447));
        assert!(!host_allowed("evil.example:7447", 7447));
        assert!(!host_allowed("127.0.0.1", 7447));
    }

    #[test]
    fn a_code_is_six_digits_kept_until_used() {
        let p = Pairing::default();
        let now = Instant::now();
        let (code, new) = p.code("https://architecttree.com", now);
        assert!(new);
        assert_eq!(code.len(), 6);
        assert!(code.chars().all(|c| c.is_ascii_digit()));
        assert_eq!(
            p.code("https://architecttree.com", now),
            (code.clone(), false)
        );
        // For another origin only.
        assert!(!p.check("https://staging.architecttree.com", &code, now));
        assert!(p.check("https://architecttree.com", &code, now));
        // Used up.
        assert!(!p.check("https://architecttree.com", &code, now));
    }

    #[test]
    fn a_code_expires_and_wrong_guesses_end_it() {
        let p = Pairing::default();
        let now = Instant::now();
        let (code, _) = p.code("o", now);
        assert!(!p.check("o", &code, now + CODE_LIFETIME + Duration::from_secs(1)));

        let (code, new) = p.code("o", now);
        assert!(new);
        let wrong = if code == "000000" { "000001" } else { "000000" };
        for _ in 0..MAX_ATTEMPTS {
            assert!(!p.check("o", wrong, now));
        }
        assert!(!p.check("o", &code, now));
    }

    #[test]
    fn tokens_are_kept_hashed_per_origin_and_revocable() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tokens.json");
        let store = TokenStore::open(path.clone()).unwrap();
        let now = SystemTime::now();
        let token = store.issue("https://architecttree.com", now).unwrap();
        assert!(token.len() >= 40);
        assert!(store.verify(&token, "https://architecttree.com"));
        assert!(!store.verify(&token, "https://staging.architecttree.com"));
        assert!(!store.verify("atl_wrong", "https://architecttree.com"));
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(!text.contains(&token), "the file keeps hashes only");

        let again = TokenStore::open(path.clone()).unwrap();
        assert!(again.verify(&token, "https://architecttree.com"));
        let id = again.list()[0].id.clone();
        assert_eq!(again.revoke(&id).unwrap(), 1);
        assert!(!again.verify(&token, "https://architecttree.com"));
        assert!(TokenStore::open(path).unwrap().list().is_empty());
    }
}
