//! Minimal Phabricator Conduit client.
//!
//! Wraps the two endpoints `fxy patch` needs:
//! - `user.whoami`             → discover the current user's PHID
//! - `differential.revision.search` → list revisions the user is responsible for
//!
//! Token lookup mirrors `moz-phab` / `arc`: `~/.arcrc` JSON, keyed by host
//! (e.g., `https://phabricator.services.mozilla.com/api/`). `PHABRICATOR_URL`
//! and `PHABRICATOR_API_TOKEN` env vars override the file.

use anyhow::{Context, Result, anyhow};
use serde::Deserialize;
use serde_json::Value;
use std::collections::HashMap;
use std::time::Duration;

pub const DEFAULT_HOST: &str = "https://phabricator.services.mozilla.com/api/";

#[derive(Debug, Clone)]
pub struct ConduitClient {
    /// API root, ending in `/api/`.
    api_root: String,
    api_token: String,
    agent: ureq::Agent,
}

#[derive(Debug, Clone, Deserialize)]
pub struct WhoAmI {
    pub phid: String,
    #[serde(rename = "userName")]
    pub username: String,
    #[serde(default, rename = "realName")]
    pub real_name: String,
}

#[derive(Debug, Clone)]
pub struct Revision {
    pub id: u64,
    pub phid: String,
    pub title: String,
    /// Revision description in Phabricator Remarkup (markdown-compatible).
    pub summary: String,
    pub author_phid: String,
    pub status: String,
    pub status_label: String,
    pub date_modified: i64,
    pub uri: String,
}

/// One entry in a revision's chronological discussion thread.
///
/// `transaction.search` returns many transaction kinds (accept, reject, diff
/// updates, …); only `type=="comment"` carries actual review text and that's
/// what this struct represents.
#[derive(Debug, Clone)]
pub struct RevisionComment {
    pub author_phid: String,
    /// Display nickname when resolvable; falls back to the raw PHID.
    pub author: String,
    /// Unix epoch seconds (Conduit's `dateCreated`).
    pub date_created: i64,
    pub text: String,
}

impl Revision {
    #[must_use]
    pub fn monogram(&self) -> String {
        format!("D{}", self.id)
    }

    /// Worktree directory name Foxy assigns to this revision: `patch-D<id>`.
    #[must_use]
    pub fn feature_name(&self) -> String {
        format!("patch-{}", self.monogram())
    }
}

impl ConduitClient {
    /// Build a client from env + `~/.arcrc`.
    ///
    /// Resolution order:
    /// 1. `PHABRICATOR_URL` env (else `DEFAULT_HOST`)
    /// 2. `PHABRICATOR_API_TOKEN` env (else look up the URL in `~/.arcrc`)
    ///
    /// # Errors
    /// Returns an error if no token can be located, or `~/.arcrc` is malformed.
    pub fn from_env() -> Result<Self> {
        let api_root = std::env::var("PHABRICATOR_URL")
            .ok()
            .filter(|s| !s.is_empty())
            .map_or_else(|| DEFAULT_HOST.to_string(), |s| normalize_api_root(&s));

        let token = if let Ok(t) = std::env::var("PHABRICATOR_API_TOKEN") {
            if t.is_empty() {
                load_arcrc_token(&api_root)?
            } else {
                t
            }
        } else {
            load_arcrc_token(&api_root)?
        };

        Ok(Self::new(api_root, token))
    }

    #[must_use]
    pub fn new(api_root: String, api_token: String) -> Self {
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(30)))
            .build()
            .into();
        Self {
            api_root,
            api_token,
            agent,
        }
    }

    /// Look up the authenticated user.
    ///
    /// # Errors
    /// Returns an error if the request fails or the response is malformed.
    pub fn whoami(&self) -> Result<WhoAmI> {
        let body = self.call("user.whoami", &[])?;
        serde_json::from_value(body)
            .context("Unexpected response shape from user.whoami")
    }

    /// Fetch revisions the user should act on (author + reviewer, direct or via
    /// a project they're a member of). Filters to open revisions client-side
    /// and drops ones the user authored — only review-targets remain.
    ///
    /// # Errors
    /// Returns an error if the request fails or the response is malformed.
    pub fn revisions_to_review(&self, user_phid: &str) -> Result<Vec<Revision>> {
        let params = [
            ("constraints[responsiblePHIDs][0]".to_string(), user_phid.to_string()),
            ("constraints[statuses][0]".to_string(), "needs-review".to_string()),
            ("constraints[statuses][1]".to_string(), "needs-revision".to_string()),
            ("constraints[statuses][2]".to_string(), "changes-planned".to_string()),
            ("order".to_string(), "newest".to_string()),
            ("limit".to_string(), "100".to_string()),
        ];
        let body = self.call("differential.revision.search", &params)?;
        let data = body
            .get("data")
            .and_then(Value::as_array)
            .ok_or_else(|| anyhow!("missing `data` array in revision.search response"))?;

        let mut out = Vec::with_capacity(data.len());
        for item in data {
            if let Some(rev) = parse_revision(item) {
                if rev.author_phid != user_phid {
                    out.push(rev);
                }
            }
        }
        Ok(out)
    }

    /// Fetch a revision's discussion thread in chronological order.
    ///
    /// Calls `transaction.search` and keeps only `type=="comment"` entries,
    /// dropping inline review notes and bookkeeping transactions (accepts,
    /// diff updates, etc.). Author PHIDs are resolved to usernames in a
    /// single batched `user.search`; resolution failures are non-fatal —
    /// the raw PHID is used as the fallback display name.
    ///
    /// # Errors
    /// Returns an error if the Conduit call fails or the response is malformed.
    pub fn revision_comments(&self, monogram_or_phid: &str) -> Result<Vec<RevisionComment>> {
        let params = [
            (
                "objectIdentifier".to_string(),
                monogram_or_phid.to_string(),
            ),
            ("limit".to_string(), "100".to_string()),
        ];
        let body = self.call("transaction.search", &params)?;
        let data = body
            .get("data")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();

        let mut comments: Vec<RevisionComment> = Vec::new();
        let mut author_phids: std::collections::BTreeSet<String> =
            std::collections::BTreeSet::new();
        for tx in &data {
            if tx.get("type").and_then(Value::as_str) != Some("comment") {
                continue;
            }
            let Some(items) = tx.get("comments").and_then(Value::as_array) else {
                continue;
            };
            // A comment transaction can carry multiple `comments` entries when
            // the author edits — keep the highest non-removed version.
            let mut latest: Option<&Value> = None;
            let mut latest_version: i64 = -1;
            for item in items {
                if item
                    .get("removed")
                    .and_then(Value::as_bool)
                    .unwrap_or(false)
                {
                    continue;
                }
                let v = item.get("version").and_then(Value::as_i64).unwrap_or(0);
                if v >= latest_version {
                    latest_version = v;
                    latest = Some(item);
                }
            }
            let Some(item) = latest else { continue };
            let text = item
                .get("content")
                .and_then(|c| c.get("raw"))
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            if text.trim().is_empty() {
                continue;
            }
            let author_phid = item
                .get("authorPHID")
                .and_then(Value::as_str)
                .or_else(|| tx.get("authorPHID").and_then(Value::as_str))
                .unwrap_or_default()
                .to_string();
            let date_created = item
                .get("dateCreated")
                .and_then(Value::as_i64)
                .or_else(|| tx.get("dateCreated").and_then(Value::as_i64))
                .unwrap_or(0);
            if !author_phid.is_empty() {
                author_phids.insert(author_phid.clone());
            }
            comments.push(RevisionComment {
                author: author_phid.clone(),
                author_phid,
                date_created,
                text,
            });
        }

        if !author_phids.is_empty() {
            let phids: Vec<String> = author_phids.into_iter().collect();
            if let Ok(names) = self.user_names(&phids) {
                for c in &mut comments {
                    if let Some(name) = names.get(&c.author_phid) {
                        c.author = name.clone();
                    }
                }
            }
        }

        comments.sort_by_key(|c| c.date_created);
        Ok(comments)
    }

    /// Batched PHID → username lookup via `user.search`. Returns a map keyed
    /// by PHID; users that aren't in the response are simply absent.
    fn user_names(&self, phids: &[String]) -> Result<HashMap<String, String>> {
        if phids.is_empty() {
            return Ok(HashMap::new());
        }
        let mut params: Vec<(String, String)> = Vec::with_capacity(phids.len() + 1);
        for (i, phid) in phids.iter().enumerate() {
            params.push((format!("constraints[phids][{}]", i), phid.clone()));
        }
        params.push(("limit".to_string(), "100".to_string()));
        let body = self.call("user.search", &params)?;
        let data = body
            .get("data")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let mut out: HashMap<String, String> = HashMap::new();
        for user in &data {
            let phid = user
                .get("phid")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            let username = user
                .get("fields")
                .and_then(|f| f.get("username"))
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            if !phid.is_empty() && !username.is_empty() {
                out.insert(phid, username);
            }
        }
        Ok(out)
    }

    /// POST a form-encoded Conduit request and return the unwrapped `result`.
    fn call(&self, method: &str, params: &[(String, String)]) -> Result<Value> {
        let url = format!("{}{}", self.api_root, method);
        let mut form: Vec<(&str, &str)> = Vec::with_capacity(params.len() + 2);
        form.push(("api.token", self.api_token.as_str()));
        form.push(("output", "json"));
        for (k, v) in params {
            form.push((k.as_str(), v.as_str()));
        }

        let response = self
            .agent
            .post(&url)
            .send_form(form)
            .with_context(|| format!("Conduit {} request failed", method))?;

        let body: Value = response
            .into_body()
            .read_json()
            .with_context(|| format!("Failed to decode {} response", method))?;

        if let Some(code) = body.get("error_code").and_then(Value::as_str) {
            let info = body
                .get("error_info")
                .and_then(Value::as_str)
                .unwrap_or("(no detail)");
            anyhow::bail!("Conduit {}: {} — {}", method, code, info);
        }

        body.get("result")
            .cloned()
            .ok_or_else(|| anyhow!("Conduit {}: missing `result`", method))
    }
}

fn parse_revision(item: &Value) -> Option<Revision> {
    let id = item.get("id")?.as_u64()?;
    let phid = item.get("phid")?.as_str()?.to_string();
    let fields = item.get("fields")?;
    let title = fields.get("title")?.as_str()?.to_string();
    let summary = fields
        .get("summary")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let author_phid = fields.get("authorPHID")?.as_str()?.to_string();
    let status = fields.get("status")?;
    let status_value = status.get("value")?.as_str()?.to_string();
    let status_label = status
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or(&status_value)
        .to_string();
    let date_modified = fields
        .get("dateModified")
        .and_then(Value::as_i64)
        .unwrap_or(0);
    let uri = fields
        .get("uri")
        .and_then(Value::as_str)
        .map(ToString::to_string)
        .unwrap_or_default();

    Some(Revision {
        id,
        phid,
        title,
        summary,
        author_phid,
        status: status_value,
        status_label,
        date_modified,
        uri,
    })
}

fn normalize_api_root(input: &str) -> String {
    let trimmed = input.trim_end_matches('/');
    if trimmed.ends_with("/api") {
        format!("{}/", trimmed)
    } else {
        format!("{}/api/", trimmed)
    }
}

fn load_arcrc_token(api_root: &str) -> Result<String> {
    let home = dirs::home_dir().ok_or_else(|| anyhow!("Could not determine home directory"))?;
    let arcrc = home.join(".arcrc");
    if !arcrc.exists() {
        anyhow::bail!(
            "No Phabricator token found. Set PHABRICATOR_API_TOKEN, or run `moz-phab install-certificate` to create ~/.arcrc."
        );
    }
    let raw = std::fs::read_to_string(&arcrc)
        .with_context(|| format!("Failed to read {}", arcrc.display()))?;
    let parsed: Value = serde_json::from_str(&raw)
        .with_context(|| format!("Failed to parse {} as JSON", arcrc.display()))?;
    let hosts = parsed
        .get("hosts")
        .and_then(Value::as_object)
        .ok_or_else(|| anyhow!("{} is missing a `hosts` object", arcrc.display()))?;

    let normalized: HashMap<String, &Value> = hosts
        .iter()
        .map(|(k, v)| (normalize_api_root(k), v))
        .collect();

    let entry = normalized
        .get(api_root)
        .copied()
        .or_else(|| {
            normalized
                .iter()
                .find(|(_, v)| v.get("default").and_then(Value::as_bool).unwrap_or(false))
                .map(|(_, v)| *v)
        })
        .ok_or_else(|| {
            anyhow!(
                "No token for {} in {}. Run `moz-phab install-certificate` or set PHABRICATOR_API_TOKEN.",
                api_root,
                arcrc.display()
            )
        })?;

    entry
        .get("token")
        .and_then(Value::as_str)
        .map(ToString::to_string)
        .ok_or_else(|| anyhow!("Token entry for {} is missing `token` field", api_root))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn normalize_adds_api_suffix() {
        assert_eq!(
            normalize_api_root("https://example.com"),
            "https://example.com/api/"
        );
        assert_eq!(
            normalize_api_root("https://example.com/"),
            "https://example.com/api/"
        );
        assert_eq!(
            normalize_api_root("https://example.com/api/"),
            "https://example.com/api/"
        );
        assert_eq!(
            normalize_api_root("https://example.com/api"),
            "https://example.com/api/"
        );
    }

    #[test]
    fn revision_monogram() {
        let r = Revision {
            id: 12345,
            phid: "PHID-DREV-x".into(),
            title: "t".into(),
            summary: String::new(),
            author_phid: "PHID-USER-x".into(),
            status: "needs-review".into(),
            status_label: "Needs Review".into(),
            date_modified: 0,
            uri: String::new(),
        };
        assert_eq!(r.monogram(), "D12345");
    }
}
