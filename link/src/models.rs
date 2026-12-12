//! Reading a project's model from an ArchitectTree server, for
//! `compare_model`: the generation model
//! (`GET /api/v1/projects/{owner}/{project}/generation-model/`), with a
//! personal access token (`ARCHITECTTREE_TOKEN`) for what is not public.

use serde_json::Value as Json;

use crate::backend::LinkError;
use crate::protocol::ErrorCode;

/// The default server.
pub const DEFAULT_SERVER: &str = "https://architecttree.com";

/// Where models come from.
pub trait Models: Send + Sync + 'static {
    /// The generation model of `project` (`owner/slug` or
    /// `owner/slug@branch`, already checked).
    fn generation_model(&self, project: &str) -> Result<Json, LinkError>;
}

/// Whether `project` is `owner/slug` or `owner/slug@branch`, of the
/// characters names may have (nothing else goes into the URL).
pub fn valid_project(project: &str) -> bool {
    let Some((owner, rest)) = project.split_once('/') else {
        return false;
    };
    let (slug, branch) = match rest.split_once('@') {
        Some((s, b)) => (s, Some(b)),
        None => (rest, None),
    };
    let ok = |s: &str| {
        !s.is_empty()
            && s.len() <= 100
            && s.chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
            && !s.starts_with('.')
    };
    ok(owner) && ok(slug) && branch.is_none_or(ok)
}

/// An ArchitectTree server.
pub struct ServerModels {
    url: String,
    token: Option<String>,
    agent: ureq::Agent,
}

impl ServerModels {
    /// The server at `url`, with `token` if given.
    pub fn new(url: &str, token: Option<String>) -> ServerModels {
        let agent = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .timeout_global(Some(std::time::Duration::from_secs(30)))
            .build()
            .new_agent();
        ServerModels {
            url: url.trim_end_matches('/').to_string(),
            token: token.filter(|t| !t.is_empty()),
            agent,
        }
    }
}

impl Models for ServerModels {
    fn generation_model(&self, project: &str) -> Result<Json, LinkError> {
        let path = format!("/api/v1/projects/{project}/generation-model/");
        let mut request = self.agent.get(format!("{}{path}", self.url));
        if let Some(token) = &self.token {
            request = request.header("Authorization", format!("Bearer {token}"));
        }
        let fail = |m: String| LinkError::new(ErrorCode::Backend, m);
        let mut response = request
            .call()
            .map_err(|e| fail(format!("{}: {e}", self.url)))?;
        let status = response.status();
        let body = response
            .body_mut()
            .with_config()
            .limit(200 * 1024 * 1024)
            .read_to_string()
            .map_err(|e| fail(e.to_string()))?;
        if !status.is_success() {
            let hint = if status == 404 && self.token.is_none() {
                " (set ARCHITECTTREE_TOKEN to a personal access token for a project that is not public)"
            } else {
                ""
            };
            return Err(LinkError::new(
                if status == 404 {
                    ErrorCode::NotFound
                } else {
                    ErrorCode::Backend
                },
                format!("{}{path}: HTTP {status}{hint}", self.url),
            ));
        }
        serde_json::from_str(&body).map_err(|e| fail(format!("a bad generation model: {e}")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn projects_are_names_only() {
        assert!(valid_project("ysuga/navigation-robot"));
        assert!(valid_project("ysuga/navigation-robot@pfs"));
        assert!(!valid_project("ysuga"));
        assert!(!valid_project("ysuga/a/b"));
        assert!(!valid_project("ysuga/../x"));
        assert!(!valid_project("ysuga/x?y=1"));
        assert!(!valid_project("/x"));
    }
}
