//! Reading models and generators from an ArchitectTree server, with a
//! personal access token (ARCHITECTTREE_TOKEN) for what is not public.

use serde_json::Value;

pub struct Server {
    url: String,
    token: Option<String>,
    agent: ureq::Agent,
}

/// A registered generator's version, as the server lists it.
pub struct Release {
    pub full_name: String,
    pub version: String,
    pub kind: String,
    pub options: Value,
}

impl Server {
    pub fn new(url: &str, token: Option<String>) -> Server {
        let agent = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .build()
            .new_agent();
        Server {
            url: url.trim_end_matches('/').to_string(),
            token: token.filter(|t| !t.is_empty()),
            agent,
        }
    }

    fn get(&self, path: &str) -> Result<ureq::http::Response<ureq::Body>, String> {
        let mut request = self.agent.get(format!("{}{path}", self.url));
        if let Some(token) = &self.token {
            request = request.header("Authorization", format!("Bearer {token}"));
        }
        let response = request.call().map_err(|e| format!("{}: {e}", self.url))?;
        if response.status().is_success() {
            return Ok(response);
        }
        let status = response.status();
        let mut response = response;
        let body = response.body_mut().read_to_string().unwrap_or_default();
        let hint = if status == 404 && self.token.is_none() {
            " (set ARCHITECTTREE_TOKEN to a personal access token for what is not public)"
        } else {
            ""
        };
        Err(format!("GET {path}: HTTP {status}{hint}: {body}"))
    }

    fn get_text(&self, path: &str) -> Result<String, String> {
        self.get(path)?
            .body_mut()
            .with_config()
            .limit(200 * 1024 * 1024)
            .read_to_string()
            .map_err(|e| e.to_string())
    }

    fn get_json(&self, path: &str) -> Result<Value, String> {
        serde_json::from_str(&self.get_text(path)?).map_err(|e| e.to_string())
    }

    /// The generation model of `project` (owner/slug) from `root`.
    pub fn generation_model(
        &self,
        project: &str,
        root: Option<&str>,
        version: Option<i64>,
    ) -> Result<String, String> {
        let mut query = Vec::new();
        if let Some(root) = root {
            query.push(format!("root={root}"));
        }
        if let Some(version) = version {
            query.push(format!("version={version}"));
        }
        self.get_text(&format!(
            "/api/v1/projects/{project}/generation-model/?{}",
            query.join("&")
        ))
    }

    /// A registered generator's version (`owner/name`, the latest when
    /// `version` is None), usable from `project`.
    pub fn release(
        &self,
        name: &str,
        version: Option<&str>,
        project: Option<&str>,
    ) -> Result<Release, String> {
        let query = project.map(|p| format!("?project={p}")).unwrap_or_default();
        let detail = self.get_json(&format!("/api/v1/generators/{name}/{query}"))?;
        let wanted = match version {
            Some(v) => v.to_string(),
            None => detail["latest"]
                .as_str()
                .ok_or(format!("{name} has no version to use."))?
                .to_string(),
        };
        let found = detail["versions"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|v| v["version"] == wanted.as_str())
            .ok_or(format!("{name} has no version {wanted}."))?;
        Ok(Release {
            full_name: name.to_string(),
            version: wanted,
            kind: found["kind"].as_str().unwrap_or_default().to_string(),
            options: found["options"].clone(),
        })
    }

    /// A registered generator's pack (a zip).
    pub fn pack(&self, release: &Release, project: Option<&str>) -> Result<Vec<u8>, String> {
        let query = project.map(|p| format!("?project={p}")).unwrap_or_default();
        let mut response = self.get(&format!(
            "/api/v1/generators/{}/versions/{}/download/{query}",
            release.full_name, release.version
        ))?;
        response
            .body_mut()
            .with_config()
            .limit(60 * 1024 * 1024)
            .read_to_vec()
            .map_err(|e| e.to_string())
    }

    /// Registers a pack (a zip) as a new version of a generator of `owner`
    /// (a user or an organization); `visibility` is for a new generator.
    /// Needs a token that may write.
    pub fn publish(&self, owner: &str, zip: &[u8], visibility: &str) -> Result<Value, String> {
        let token = self.token.as_ref().ok_or(
            "Publishing needs ARCHITECTTREE_TOKEN (a personal access token that may write).",
        )?;
        let path = format!("/api/v1/generators/{owner}/?visibility={visibility}");
        let mut response = self
            .agent
            .post(format!("{}{path}", self.url))
            .header("Authorization", format!("Bearer {token}"))
            .header("Content-Type", "application/zip")
            .header("Accept", "application/json")
            .send(zip)
            .map_err(|e| format!("{}: {e}", self.url))?;
        let status = response.status();
        let body = response.body_mut().read_to_string().unwrap_or_default();
        if !status.is_success() {
            return Err(format!("POST {path}: HTTP {status}: {body}"));
        }
        serde_json::from_str(&body).map_err(|e| e.to_string())
    }

    /// A WASM generator's component.
    pub fn component(&self, release: &Release, project: Option<&str>) -> Result<Vec<u8>, String> {
        let query = project.map(|p| format!("?project={p}")).unwrap_or_default();
        let mut response = self.get(&format!(
            "/api/v1/generators/{}/versions/{}/component/{query}",
            release.full_name, release.version
        ))?;
        response
            .body_mut()
            .with_config()
            .limit(60 * 1024 * 1024)
            .read_to_vec()
            .map_err(|e| e.to_string())
    }
}
