//! Minimal Bugzilla REST client.
//!
//! Wraps the two endpoints `moztree bug` needs:
//! - `whoami`  → discover the current user's email
//! - `bug`     → list open bugs assigned to a user
//!
//! Token lookup mirrors `bzexport` / `bz`: `~/.bugzillarc` INI file, keyed by
//! host (e.g., `[bugzilla.mozilla.org]`). `BUGZILLA_URL` and `BUGZILLA_API_KEY`
//! env vars override the file.

use anyhow::{Context, Result, anyhow};
use serde::Deserialize;
use serde_json::Value;
use std::time::Duration;

pub const DEFAULT_HOST: &str = "https://bugzilla.mozilla.org";

#[derive(Debug, Clone)]
pub struct BugzillaClient {
    /// API root without a trailing slash (e.g. `https://bugzilla.mozilla.org`).
    base_url: String,
    api_key: String,
    agent: ureq::Agent,
}

#[derive(Debug, Clone, Deserialize)]
pub struct WhoAmI {
    #[serde(default)]
    pub id: u64,
    /// Bugzilla "name" is the login email.
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub real_name: String,
}

#[derive(Debug, Clone)]
pub struct Comment {
    /// Comment index — 0 is the bug description.
    pub count: u64,
    /// Login (often `local@domain`) of the user who left this comment.
    pub creator: String,
    /// ISO-8601 timestamp Bugzilla supplied verbatim (e.g.
    /// `2026-01-15T12:34:56Z`). Stored as a string so the caller can format
    /// it however it wants without depending on a date crate.
    pub creation_time: String,
    pub text: String,
    pub is_private: bool,
}

#[derive(Debug, Clone)]
pub struct Bug {
    pub id: u64,
    pub summary: String,
    pub status: String,
    pub resolution: String,
    pub product: String,
    pub component: String,
    pub priority: String,
    pub severity: String,
    pub last_change_time: String,
}

impl Bug {
    /// Worktree directory name moztree assigns to this bug: `bug-<id>`.
    #[must_use]
    pub fn feature_name(&self) -> String {
        format!("bug-{}", self.id)
    }

    #[must_use]
    pub fn url(&self, base_url: &str) -> String {
        format!("{}/show_bug.cgi?id={}", base_url.trim_end_matches('/'), self.id)
    }
}

impl BugzillaClient {
    /// Build a client from env + `~/.bugzillarc`.
    ///
    /// Resolution order:
    /// 1. `BUGZILLA_URL` env (else `DEFAULT_HOST`)
    /// 2. `BUGZILLA_API_KEY` env (else look up the host in `~/.bugzillarc`)
    ///
    /// # Errors
    /// Returns an error if no API key can be located, or `~/.bugzillarc` is
    /// malformed.
    pub fn from_env() -> Result<Self> {
        let base_url = std::env::var("BUGZILLA_URL")
            .ok()
            .filter(|s| !s.is_empty())
            .map_or_else(|| DEFAULT_HOST.to_string(), |s| normalize_base_url(&s));

        let api_key = std::env::var("BUGZILLA_API_KEY")
            .ok()
            .filter(|s| !s.is_empty())
            .map_or_else(|| load_bugzillarc_token(&base_url), Ok)?;

        Ok(Self::new(base_url, api_key))
    }

    #[must_use]
    pub fn new(base_url: String, api_key: String) -> Self {
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(30)))
            .build()
            .into();
        Self {
            base_url,
            api_key,
            agent,
        }
    }

    #[must_use]
    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    /// Look up the authenticated user.
    ///
    /// # Errors
    /// Returns an error if the request fails or the response is malformed.
    pub fn whoami(&self) -> Result<WhoAmI> {
        let body = self.get("/rest/whoami", &[])?;
        serde_json::from_value(body).context("Unexpected response shape from /rest/whoami")
    }

    /// Fetch a single bug by id.
    ///
    /// Returns `Ok(None)` if Bugzilla responds with an empty `bugs` array
    /// (e.g., the id doesn't exist or the caller isn't allowed to see it).
    ///
    /// # Errors
    /// Returns an error if the request fails or the response is malformed.
    pub fn get_bug(&self, id: u64) -> Result<Option<Bug>> {
        let path = format!("/rest/bug/{}", id);
        let body = self.get(
            &path,
            &[(
                "include_fields",
                "id,summary,status,resolution,product,component,priority,severity,last_change_time",
            )],
        )?;
        let bugs = body
            .get("bugs")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        Ok(bugs.first().and_then(parse_bug))
    }

    /// Fetch every comment on a bug in chronological order.
    ///
    /// Bugzilla numbers comments starting at 0 (the description). Returns an
    /// empty vec if the bug has no comments visible to the caller.
    ///
    /// # Errors
    /// Returns an error if the request fails or the response is malformed.
    pub fn bug_comments(&self, bug_id: u64) -> Result<Vec<Comment>> {
        let path = format!("/rest/bug/{}/comment", bug_id);
        let body = self.get(&path, &[])?;
        let comments = body
            .get("bugs")
            .and_then(|v| v.get(bug_id.to_string()))
            .and_then(|v| v.get("comments"))
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let mut out = Vec::with_capacity(comments.len());
        for item in &comments {
            out.push(Comment {
                count: item.get("count").and_then(Value::as_u64).unwrap_or(0),
                creator: item
                    .get("creator")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
                creation_time: item
                    .get("creation_time")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
                text: item
                    .get("text")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
                is_private: item
                    .get("is_private")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
            });
        }
        Ok(out)
    }

    /// Fetch open bugs assigned to `email`.
    ///
    /// Bugzilla treats `resolution=---` as "unresolved". We further restrict to
    /// canonical open statuses so REOPENED/UNCONFIRMED/NEW/ASSIGNED bugs show
    /// up while CLOSED/VERIFIED do not, even when their resolution field is
    /// empty for some reason.
    ///
    /// # Errors
    /// Returns an error if the request fails or the response is malformed.
    pub fn open_bugs_assigned_to(&self, email: &str) -> Result<Vec<Bug>> {
        let params: Vec<(&str, &str)> = vec![
            ("assigned_to", email),
            ("resolution", "---"),
            ("bug_status", "UNCONFIRMED"),
            ("bug_status", "NEW"),
            ("bug_status", "ASSIGNED"),
            ("bug_status", "REOPENED"),
            (
                "include_fields",
                "id,summary,status,resolution,product,component,priority,severity,last_change_time",
            ),
        ];
        self.search_bugs("/rest/bug", &params)
    }

    /// Fetch open bugs where `email` has a pending `needinfo?` flag.
    ///
    /// Uses Bugzilla's `requestees.login_name` field clause — the most direct
    /// way to match flags requested of a specific user. In practice nearly
    /// all such flags on Mozilla bugs are needinfo, so we don't bother
    /// joining against `flagtypes.name`.
    ///
    /// # Errors
    /// Returns an error if the request fails or the response is malformed.
    pub fn needinfo_bugs(&self, email: &str) -> Result<Vec<Bug>> {
        let params: Vec<(&str, &str)> = vec![
            ("f1", "requestees.login_name"),
            ("o1", "equals"),
            ("v1", email),
            ("resolution", "---"),
            ("bug_status", "UNCONFIRMED"),
            ("bug_status", "NEW"),
            ("bug_status", "ASSIGNED"),
            ("bug_status", "REOPENED"),
            (
                "include_fields",
                "id,summary,status,resolution,product,component,priority,severity,last_change_time",
            ),
        ];
        self.search_bugs("/rest/bug", &params)
    }

    fn search_bugs(&self, path: &str, params: &[(&str, &str)]) -> Result<Vec<Bug>> {
        let body = self.get(path, params)?;
        let data = body
            .get("bugs")
            .and_then(Value::as_array)
            .ok_or_else(|| anyhow!("missing `bugs` array in {} response", path))?;

        let mut out = Vec::with_capacity(data.len());
        for item in data {
            if let Some(bug) = parse_bug(item) {
                out.push(bug);
            }
        }
        out.sort_by(|a, b| b.last_change_time.cmp(&a.last_change_time));
        Ok(out)
    }

    fn get(&self, path: &str, params: &[(&str, &str)]) -> Result<Value> {
        let url = format!("{}{}", self.base_url, path);
        let mut request = self.agent.get(&url).query("api_key", &self.api_key);
        for (k, v) in params {
            request = request.query(*k, *v);
        }

        let response = request
            .call()
            .with_context(|| format!("Bugzilla GET {} failed", path))?;

        let body: Value = response
            .into_body()
            .read_json()
            .with_context(|| format!("Failed to decode Bugzilla {} response", path))?;

        if let Some(message) = body.get("message").and_then(Value::as_str) {
            if body.get("error").is_some() {
                anyhow::bail!("Bugzilla {}: {}", path, message);
            }
        }

        Ok(body)
    }
}

fn parse_bug(item: &Value) -> Option<Bug> {
    let id = item.get("id")?.as_u64()?;
    let summary = item
        .get("summary")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let status = item
        .get("status")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let resolution = item
        .get("resolution")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let product = item
        .get("product")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let component = item
        .get("component")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let priority = item
        .get("priority")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let severity = item
        .get("severity")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let last_change_time = item
        .get("last_change_time")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();

    Some(Bug {
        id,
        summary,
        status,
        resolution,
        product,
        component,
        priority,
        severity,
        last_change_time,
    })
}

fn normalize_base_url(input: &str) -> String {
    input.trim_end_matches('/').to_string()
}

fn host_from_url(url: &str) -> String {
    let without_scheme = url
        .trim_start_matches("https://")
        .trim_start_matches("http://");
    without_scheme
        .split('/')
        .next()
        .unwrap_or(without_scheme)
        .to_string()
}

fn load_bugzillarc_token(base_url: &str) -> Result<String> {
    let home = dirs::home_dir().ok_or_else(|| anyhow!("Could not determine home directory"))?;
    let bugzillarc = home.join(".bugzillarc");
    if !bugzillarc.exists() {
        anyhow::bail!(
            "No Bugzilla API key found. Set BUGZILLA_API_KEY, or write your key into ~/.bugzillarc \
             ([{}] / api_key = ...).",
            host_from_url(base_url)
        );
    }
    let raw = std::fs::read_to_string(&bugzillarc)
        .with_context(|| format!("Failed to read {}", bugzillarc.display()))?;

    let target_host = host_from_url(base_url);
    let mut current_section: Option<String> = None;
    let mut fallback: Option<String> = None;
    let mut matched: Option<String> = None;

    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with(';') {
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            current_section = Some(rest.trim().to_string());
            continue;
        }
        let Some((key, value)) = trimmed.split_once('=') else {
            continue;
        };
        let key = key.trim();
        let value = value.trim().trim_matches('"').trim_matches('\'');
        if key != "api_key" {
            continue;
        }
        match &current_section {
            Some(section) if section == &target_host => {
                matched = Some(value.to_string());
                break;
            }
            _ => {
                if fallback.is_none() {
                    fallback = Some(value.to_string());
                }
            }
        }
    }

    matched
        .or(fallback)
        .ok_or_else(|| {
            anyhow!(
                "No api_key for {} in {}. Add an [{}] section with api_key, or set BUGZILLA_API_KEY.",
                target_host,
                bugzillarc.display(),
                target_host
            )
        })
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn normalize_strips_trailing_slash() {
        assert_eq!(normalize_base_url("https://example.com/"), "https://example.com");
        assert_eq!(normalize_base_url("https://example.com"), "https://example.com");
    }

    #[test]
    fn host_extraction() {
        assert_eq!(host_from_url("https://bugzilla.mozilla.org"), "bugzilla.mozilla.org");
        assert_eq!(host_from_url("https://bugzilla.mozilla.org/"), "bugzilla.mozilla.org");
        assert_eq!(host_from_url("http://localhost:8080/rest"), "localhost:8080");
    }

    #[test]
    fn bug_feature_name_and_url() {
        let bug = Bug {
            id: 42,
            summary: "test".into(),
            status: "NEW".into(),
            resolution: String::new(),
            product: "Firefox".into(),
            component: "General".into(),
            priority: "P1".into(),
            severity: "normal".into(),
            last_change_time: "2026-01-01T00:00:00Z".into(),
        };
        assert_eq!(bug.feature_name(), "bug-42");
        assert_eq!(
            bug.url("https://bugzilla.mozilla.org"),
            "https://bugzilla.mozilla.org/show_bug.cgi?id=42"
        );
    }
}
