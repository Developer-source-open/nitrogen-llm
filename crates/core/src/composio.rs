use std::time::Duration;

use reqwest::header::{ACCEPT, CONTENT_TYPE};
use reqwest::{Client, Method, Url};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::error::CoreError;

pub const COMPOSIO_BASE_URL: &str = "https://backend.composio.dev/api/v3.1";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ConnectedAccount {
    pub id: String,
    pub toolkit: String,
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alias: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ComposioStatus {
    pub has_key: bool,
    pub accounts: Vec<ConnectedAccount>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ComposioToolkit {
    pub slug: String,
    pub name: String,
    pub description: String,
    pub tools_count: u64,
    pub no_auth: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ComposioTool {
    pub slug: String,
    pub name: String,
    pub description: String,
    pub toolkit: String,
    pub toolkit_name: String,
    pub parameters: Value,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ComposioToolSummary {
    pub slug: String,
    pub name: String,
    pub description: String,
    pub toolkit: String,
    pub toolkit_name: String,
    pub parameters: Value,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ConnectLink {
    pub toolkit: String,
    pub redirect_url: String,
    pub connected_account_id: String,
    pub expires_at: String,
}

#[derive(Debug, Clone)]
pub struct ToolOutcome {
    pub ok: bool,
    pub content: String,
}

/// Minimal client for Composio REST API v3.1 using the user's own project API key.
/// Redirects are disabled and the base URL is fixed so the key is only sent to Composio.
pub struct ComposioClient {
    http: Client,
    base_url: String,
    api_key: String,
    user_id: String,
}

impl ComposioClient {
    pub fn new(api_key: impl Into<String>, user_id: impl Into<String>) -> Result<Self, CoreError> {
        let http = Client::builder()
            .connect_timeout(Duration::from_secs(15))
            .redirect(reqwest::redirect::Policy::none())
            .user_agent(concat!("NitrogenLLM/", env!("CARGO_PKG_VERSION")))
            .build()
            .map_err(|e| CoreError::Network(format!("cannot build Composio HTTP client: {e}")))?;
        Ok(Self {
            http,
            base_url: COMPOSIO_BASE_URL.to_string(),
            api_key: api_key.into(),
            user_id: user_id.into(),
        })
    }

    /// Test seam: point at a local mock server; production always uses `COMPOSIO_BASE_URL`.
    pub fn with_base_url(
        http: Client,
        base_url: impl Into<String>,
        api_key: impl Into<String>,
        user_id: impl Into<String>,
    ) -> Self {
        Self {
            http,
            base_url: base_url.into().trim_end_matches('/').to_string(),
            api_key: api_key.into(),
            user_id: user_id.into(),
        }
    }

    async fn request(&self, method: Method, path: &str, query: &[(&str, &str)], body: Option<Value>) -> Result<Value, CoreError> {
        let url = format!("{}{}", self.base_url, path);
        let mut request = self
            .http
            .request(method, url)
            .header(ACCEPT, "application/json")
            .header("x-api-key", &self.api_key)
            .timeout(Duration::from_secs(60));
        if !query.is_empty() {
            request = request.query(query);
        }
        if let Some(body) = body {
            request = request.header(CONTENT_TYPE, "application/json").json(&body);
        }
        let response = request
            .send()
            .await
            .map_err(|e| if e.is_timeout() { CoreError::Timeout { provider: "Composio".into(), message: "request timed out".into() } } else { CoreError::Network(format!("Composio: {e}")) })?;
        let status = response.status();
        let text = response.text().await.unwrap_or_default();
        if !status.is_success() {
            let message = error_message(&text);
            return Err(match status.as_u16() {
                401 | 403 => CoreError::Provider {
                    provider: "Composio".into(),
                    message: format!("API key rejected (HTTP {}). Check the key in Integrations. {message}", status.as_u16()),
                },
                429 => CoreError::RateLimited {
                    provider: "Composio".into(),
                    message,
                    retry_after_secs: None,
                },
                _ => CoreError::Provider {
                    provider: "Composio".into(),
                    message: format!("HTTP {}: {message}", status.as_u16()),
                },
            });
        }
        serde_json::from_str(&text).map_err(|e| CoreError::Provider {
            provider: "Composio".into(),
            message: format!("invalid JSON response: {e}"),
        })
    }

    async fn list_all(&self, path: &str, base_query: &[(&str, &str)], page_limit: &str) -> Result<Vec<Value>, CoreError> {
        let mut items: Vec<Value> = Vec::new();
        let mut cursor: Option<String> = None;
        loop {
            let mut query: Vec<(&str, &str)> = base_query.to_vec();
            query.push(("limit", page_limit));
            if let Some(current) = cursor.as_deref() {
                query.push(("cursor", current));
            }
            let value = self.request(Method::GET, path, &query, None).await?;
            if let Some(page) = value.get("items").and_then(Value::as_array) {
                items.extend(page.iter().cloned());
            }
            let next = value
                .get("next_cursor")
                .and_then(Value::as_str)
                .filter(|next| !next.is_empty())
                .map(str::to_string);
            match next {
                Some(next) if cursor.as_deref() != Some(next.as_str()) => cursor = Some(next),
                _ => break,
            }
        }
        Ok(items)
    }

    pub async fn verify(&self) -> Result<(), CoreError> {
        self.request(Method::GET, "/connected_accounts", &[("limit", "1")], None)
            .await
            .map(|_| ())
    }

    pub async fn accounts(&self) -> Result<Vec<ConnectedAccount>, CoreError> {
        let items = self.list_all("/connected_accounts", &[("user_ids", self.user_id.as_str())], "100").await?;
        let mut accounts: Vec<ConnectedAccount> = items
            .iter()
            .filter_map(|item| {
                let id = item.get("id")?.as_str()?.to_string();
                let toolkit = item
                    .get("toolkit")
                    .and_then(|t| t.get("slug"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let status = item.get("status").and_then(Value::as_str).unwrap_or("UNKNOWN").to_string();
                let alias = item.get("alias").and_then(Value::as_str).map(str::to_string);
                Some(ConnectedAccount { id, toolkit, status, alias })
            })
            .collect();
        accounts.sort_by(|a, b| (a.status != "ACTIVE").cmp(&(b.status != "ACTIVE")).then_with(|| a.toolkit.cmp(&b.toolkit)));
        Ok(accounts)
    }

    pub async fn status(&self) -> ComposioStatus {
        match self.accounts().await {
            Ok(accounts) => ComposioStatus { has_key: true, accounts, error: None },
            Err(err) => ComposioStatus { has_key: true, accounts: Vec::new(), error: Some(err.to_string()) },
        }
    }

    pub async fn toolkits(&self, search: &str) -> Result<Vec<ComposioToolkit>, CoreError> {
        let search = search.trim();
        let mut base: Vec<(&str, &str)> = vec![("sort_by", "usage")];
        if !search.is_empty() {
            base.push(("search", search));
        }
        let items = self.list_all("/toolkits", &base, "1000").await?;
        let toolkits = items
            .iter()
            .filter_map(|item| {
                let slug = item.get("slug")?.as_str()?.to_string();
                let name = item.get("name").and_then(Value::as_str).unwrap_or(&slug).to_string();
                let description = item.get("description").and_then(Value::as_str).unwrap_or("").to_string();
                let tools_count = item.get("tools_count").and_then(Value::as_u64).unwrap_or(0);
                let no_auth = item.get("no_auth").and_then(Value::as_bool).unwrap_or(false);
                Some(ComposioToolkit { slug, name, description, tools_count, no_auth })
            })
            .collect();
        Ok(toolkits)
    }

    pub async fn tools(&self, search: &str, enabled_toolkits: &[String]) -> Result<Vec<ComposioTool>, CoreError> {
        if enabled_toolkits.is_empty() {
            return Ok(Vec::new());
        }
        let search = search.trim();
        let allowed: Vec<String> = enabled_toolkits.iter().map(|t| t.trim().to_ascii_lowercase()).collect();
        let mut seen = std::collections::HashSet::new();
        let mut tools: Vec<ComposioTool> = Vec::new();
        // Query each enabled toolkit explicitly so a busy global catalog cannot hide its tools.
        for raw in enabled_toolkits {
            let toolkit_slug = raw.trim().to_ascii_lowercase();
            if validate_toolkit_slug(&toolkit_slug).is_err() {
                continue;
            }
            let mut base: Vec<(&str, &str)> = vec![
                ("toolkit_versions", "latest"),
                ("toolkit_slug", toolkit_slug.as_str()),
            ];
            if !search.is_empty() {
                base.push(("query", search));
            }
            let items = self.list_all("/tools", &base, "1000").await?;
            for item in &items {
                let Some(slug) = item.get("slug").and_then(Value::as_str).map(str::to_string) else {
                    continue;
                };
                let toolkit = item
                    .get("toolkit")
                    .and_then(|t| t.get("slug"))
                    .and_then(Value::as_str)
                    .map(|s| s.to_ascii_lowercase())
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| toolkit_slug.clone());
                if !allowed.iter().any(|t| t == &toolkit) {
                    continue;
                }
                if !seen.insert(slug.clone()) {
                    continue;
                }
                let toolkit_name = item
                    .get("toolkit")
                    .and_then(|t| t.get("name"))
                    .and_then(Value::as_str)
                    .unwrap_or(&toolkit)
                    .to_string();
                let name = item.get("name").and_then(Value::as_str).unwrap_or(&slug).to_string();
                let description = item
                    .get("description")
                    .or_else(|| item.get("human_description"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let parameters = item.get("input_parameters").cloned().unwrap_or_else(|| json!({"type": "object"}));
                tools.push(ComposioTool { slug, name, description, toolkit, toolkit_name, parameters });
            }
        }
        Ok(tools)
    }

    pub async fn search_tools(&self, search: &str, enabled_toolkits: &[String]) -> Result<Vec<ComposioToolSummary>, CoreError> {
        Ok(self
            .tools(search, enabled_toolkits)
            .await?
            .into_iter()
            .map(|tool| ComposioToolSummary {
                slug: tool.slug,
                name: tool.name,
                description: tool.description,
                toolkit: tool.toolkit,
                toolkit_name: tool.toolkit_name,
                parameters: tool.parameters,
            })
            .collect())
    }

    pub async fn execute_tool(&self, tool_slug: &str, arguments: Value, enabled_toolkits: &[String]) -> Result<ToolOutcome, CoreError> {
        validate_tool_slug(tool_slug)?;
        if !tool_in_enabled_toolkit(tool_slug, enabled_toolkits) {
            return Err(CoreError::InvalidInput(format!(
                "Tool “{tool_slug}” is not in a toolkit enabled for the agent. Enable its toolkit in Integrations first."
            )));
        }
        let arguments = if arguments.is_object() {
            arguments
        } else if arguments.is_null() {
            json!({})
        } else {
            return Err(CoreError::InvalidInput("Tool arguments must be a JSON object.".to_string()));
        };
        let body = json!({
            "arguments": arguments,
            "user_id": self.user_id,
            "version": "latest",
        });
        let value = self
            .request(Method::POST, &format!("/tools/execute/{tool_slug}"), &[], Some(body))
            .await?;
        let ok = value.get("successful").and_then(Value::as_bool).unwrap_or(false);
        let error = value.get("error").and_then(Value::as_str).unwrap_or("").to_string();
        let data = value.get("data").cloned().unwrap_or(Value::Null);
        let content = if ok {
            serde_json::to_string(&data).unwrap_or_else(|_| data.to_string())
        } else {
            format!("Error: {}", if error.is_empty() { "Composio reported the tool call failed." } else { &error })
        };
        Ok(ToolOutcome { ok, content })
    }

    pub async fn connect_link(&self, toolkit_slug: &str) -> Result<ConnectLink, CoreError> {
        let toolkit = toolkit_slug.trim().to_ascii_lowercase();
        validate_toolkit_slug(&toolkit)?;
        let items = self.list_all("/auth_configs", &[("toolkit_slug", toolkit.as_str())], "200").await?;
        let pick = items
            .iter()
            .find(|item| {
                item.get("is_composio_managed").and_then(Value::as_bool) == Some(true)
                    && item.get("status").and_then(Value::as_str) != Some("DISABLED")
            })
            .or_else(|| {
                items.iter().find(|item| item.get("status").and_then(Value::as_str) != Some("DISABLED"))
            });
        let Some(config) = pick else {
            return Err(CoreError::InvalidInput(format!(
                "Composio has no enabled auth config for “{toolkit}” in this project. Create or enable one in the Composio dashboard, then try again."
            )));
        };
        let auth_config_id = config.get("id").and_then(Value::as_str).unwrap_or("").to_string();
        if auth_config_id.is_empty() {
            return Err(CoreError::Provider { provider: "Composio".into(), message: "auth config response had no id".into() });
        }
        let value = self
            .request(
                Method::POST,
                "/connected_accounts/link",
                &[],
                Some(json!({ "auth_config_id": auth_config_id, "user_id": self.user_id })),
            )
            .await?;
        let redirect_url = value.get("redirect_url").and_then(Value::as_str).unwrap_or("").to_string();
        if !allowed_connect_url(&redirect_url) {
            return Err(CoreError::Provider {
                provider: "Composio".into(),
                message: "Composio returned a connect URL outside composio.dev; refusing to open it.".into(),
            });
        }
        Ok(ConnectLink {
            toolkit,
            redirect_url,
            connected_account_id: value.get("connected_account_id").and_then(Value::as_str).unwrap_or("").to_string(),
            expires_at: value.get("expires_at").and_then(Value::as_str).unwrap_or("").to_string(),
        })
    }
}

fn error_message(body: &str) -> String {
    if let Ok(value) = serde_json::from_str::<Value>(body) {
        if let Some(message) = value
            .get("error")
            .and_then(|e| e.get("message").or_else(|| e.as_str().map(|_| e)))
            .and_then(Value::as_str)
        {
            return message.chars().take(300).collect();
        }
        if let Some(message) = value.get("message").and_then(Value::as_str) {
            return message.chars().take(300).collect();
        }
    }
    let trimmed = body.trim();
    if trimmed.is_empty() {
        "empty error response".to_string()
    } else {
        trimmed.chars().take(300).collect()
    }
}

/// Conservative read-only heuristic for Composio tool slugs. Anything that does not clearly
/// look like a read operation is treated as an external side effect and needs the user's opt-in.
pub fn tool_is_read_only(tool_slug: &str) -> bool {
    const READ_ONLY_TOKENS: &[&str] = &[
        "GET", "LIST", "SEARCH", "FETCH", "FIND", "QUERY", "COUNT", "STATUS", "DESCRIBE", "CHECK", "VIEW", "RETRIEVE",
        "LOOKUP", "RESOLVE", "DOWNLOAD", "EXPORT", "INSPECT", "SHOW", "WHOAMI",
    ];
    tool_slug
        .to_ascii_uppercase()
        .split('_')
        .any(|token| READ_ONLY_TOKENS.contains(&token))
}

pub fn validate_toolkit_slug(slug: &str) -> Result<(), CoreError> {
    if slug.is_empty()
        || slug.len() > 64
        || !slug.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-')
    {
        return Err(CoreError::InvalidInput(format!("invalid Composio toolkit slug: {slug}")));
    }
    Ok(())
}

pub fn validate_tool_slug(slug: &str) -> Result<(), CoreError> {
    if slug.is_empty()
        || slug.len() > 128
        || !slug.chars().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
    {
        return Err(CoreError::InvalidInput(format!("invalid Composio tool slug: {slug}")));
    }
    Ok(())
}

/// A Composio tool slug starts with its toolkit slug in upper snake case (`GMAIL_SEND_EMAIL`).
pub fn tool_in_enabled_toolkit(tool_slug: &str, enabled_toolkits: &[String]) -> bool {
    let tool = tool_slug.to_ascii_uppercase();
    enabled_toolkits.iter().any(|toolkit| {
        let toolkit = toolkit.trim().to_ascii_lowercase();
        if validate_toolkit_slug(&toolkit).is_err() {
            return false;
        }
        let prefix = format!("{}_", toolkit.to_ascii_uppercase().replace('-', "_"));
        tool.starts_with(&prefix)
    })
}

pub fn allowed_connect_url(raw: &str) -> bool {
    let Ok(url) = Url::parse(raw) else {
        return false;
    };
    if url.scheme() != "https" || !url.username().is_empty() || url.password().is_some() {
        return false;
    }
    let Some(host) = url.host_str().map(str::to_ascii_lowercase) else {
        return false;
    };
    host == "composio.dev" || host.ends_with(".composio.dev")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tool_slugs_are_limited_to_enabled_toolkits() {
        let enabled = vec!["gmail".to_string(), "google_sheets".to_string()];
        assert!(tool_in_enabled_toolkit("GMAIL_SEND_EMAIL", &enabled));
        assert!(tool_in_enabled_toolkit("GOOGLE_SHEETS_APPEND_ROW", &enabled));
        assert!(!tool_in_enabled_toolkit("GITHUB_CREATE_ISSUE", &enabled));
        assert!(!tool_in_enabled_toolkit("GMAILX_SEND", &enabled));
        assert!(validate_tool_slug("gmail_send_email").is_err());
        assert!(validate_tool_slug("GMAIL_SEND_EMAIL;rm").is_err());
        assert!(validate_toolkit_slug("../gmail").is_err());
    }

    #[test]
    fn read_only_classifier_is_conservative() {
        assert!(tool_is_read_only("GMAIL_FETCH_EMAILS"));
        assert!(tool_is_read_only("GMAIL_LIST_LABELS"));
        assert!(tool_is_read_only("GITHUB_GET_REPO"));
        assert!(tool_is_read_only("NOTION_SEARCH"));
        assert!(!tool_is_read_only("GMAIL_SEND_EMAIL"));
        assert!(!tool_is_read_only("GITHUB_CREATE_ISSUE"));
        assert!(!tool_is_read_only("SLACK_SEND_MESSAGE"));
        assert!(!tool_is_read_only("GMAIL_DELETE_MESSAGE"));
        assert!(!tool_is_read_only("GMAIL_MARK_EMAIL_READ"));
        assert!(!tool_is_read_only(""));
    }

    #[test]
    fn connect_urls_must_be_https_composio_hosts() {
        assert!(allowed_connect_url("https://backend.composio.dev/connect?token=abc"));
        assert!(allowed_connect_url("https://composio.dev/auth"));
        assert!(!allowed_connect_url("http://backend.composio.dev/connect"));
        assert!(!allowed_connect_url("https://backend.composio.dev.evil.example/connect"));
        assert!(!allowed_connect_url("https://evilcomposio.dev/connect"));
        assert!(!allowed_connect_url("https://user:pass@composio.dev/connect"));
        assert!(!allowed_connect_url("javascript:alert(1)"));
    }

    #[test]
    fn error_messages_are_extracted_and_bounded() {
        let msg = error_message(r#"{"error":{"message":"invalid key","code":401}}"#);
        assert_eq!(msg, "invalid key");
        assert!(error_message(&"x".repeat(1000)).chars().count() <= 300);
    }

    #[tokio::test]
    async fn tools_paginate_all_pages_and_keep_full_schema_and_output() {
        use std::collections::HashMap;
        use std::sync::{Arc, Mutex};

        use axum::extract::{Query, State};
        use axum::routing::{get, post};
        use axum::{Json, Router};
        use tokio::net::TcpListener;

        type Log = Arc<Mutex<Vec<HashMap<String, String>>>>;
        type ToolState = (Log, String, Value);

        async fn tools_handler(
            State((log, desc, schema)): State<ToolState>,
            Query(query): Query<HashMap<String, String>>,
        ) -> Json<Value> {
            log.lock().unwrap().push(query.clone());
            if query.get("cursor").map(String::as_str) == Some("page2") {
                Json(json!({
                    "items": [{
                        "slug": "GMAIL_GET_TWO",
                        "name": "Two",
                        "toolkit": {"slug": "gmail", "name": "Gmail"},
                        "description": "second",
                        "input_parameters": {"type": "object"}
                    }],
                    "next_cursor": null
                }))
            } else {
                Json(json!({
                    "items": [{
                        "slug": "GMAIL_GET_ONE",
                        "name": "One",
                        "toolkit": {"slug": "gmail", "name": "Gmail"},
                        "description": desc,
                        "input_parameters": schema
                    }],
                    "next_cursor": "page2"
                }))
            }
        }

        async fn execute_handler() -> Json<Value> {
            Json(json!({"successful": true, "data": "o".repeat(20_000)}))
        }

        let big_desc = "d".repeat(900);
        let big_schema = json!({"type": "object", "properties": {"payload": {"type": "string", "description": "s".repeat(7000)}}});
        let log: Log = Arc::new(Mutex::new(Vec::new()));
        let state: ToolState = (log.clone(), big_desc.clone(), big_schema.clone());
        let app = Router::new()
            .route("/tools", get(tools_handler))
            .route("/tools/execute/GMAIL_GET_BIG", post(execute_handler))
            .with_state(state);
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let client = ComposioClient::with_base_url(
            crate::providers::openai_compat::http_client().unwrap(),
            format!("http://{addr}"),
            "test-key",
            "user-1",
        );
        let tools = client.tools("", &["gmail".to_string()]).await.unwrap();
        assert_eq!(tools.len(), 2);
        assert_eq!(tools[0].slug, "GMAIL_GET_ONE");
        assert_eq!(tools[0].description, big_desc);
        assert_eq!(tools[0].parameters, big_schema);
        assert_eq!(tools[1].slug, "GMAIL_GET_TWO");
        let calls = log.lock().unwrap();
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0].get("toolkit_slug").map(String::as_str), Some("gmail"));
        assert_eq!(calls[0].get("limit").map(String::as_str), Some("1000"));
        assert_eq!(calls[1].get("cursor").map(String::as_str), Some("page2"));
        let outcome = client.execute_tool("GMAIL_GET_BIG", json!({}), &["gmail".to_string()]).await.unwrap();
        assert!(outcome.ok);
        assert!(outcome.content.len() > 20_000);
    }

    #[tokio::test]
    async fn connect_link_paginates_auth_configs_with_endpoint_page_limit() {
        use std::collections::HashMap;
        use std::sync::{Arc, Mutex};

        use axum::extract::{Query, State};
        use axum::routing::{get, post};
        use axum::{Json, Router};
        use tokio::net::TcpListener;

        async fn auth_configs_handler(
            State(log): State<Arc<Mutex<Vec<HashMap<String, String>>>>>,
            Query(query): Query<HashMap<String, String>>,
        ) -> Json<Value> {
            log.lock().unwrap().push(query.clone());
            if query.get("cursor").map(String::as_str) == Some("page2") {
                Json(json!({
                    "items": [{"id": "cfg-enabled", "is_composio_managed": true, "status": "ENABLED"}],
                    "next_cursor": null
                }))
            } else {
                Json(json!({
                    "items": [{"id": "cfg-disabled", "is_composio_managed": true, "status": "DISABLED"}],
                    "next_cursor": "page2"
                }))
            }
        }

        async fn link_handler(Json(body): Json<Value>) -> Json<Value> {
            assert_eq!(body["auth_config_id"], "cfg-enabled");
            Json(json!({
                "redirect_url": "https://backend.composio.dev/connect?token=abc",
                "connected_account_id": "acct-1",
                "expires_at": "2026-12-18T00:00:00Z"
            }))
        }

        let log: Arc<Mutex<Vec<HashMap<String, String>>>> = Arc::new(Mutex::new(Vec::new()));
        let app = Router::new()
            .route("/auth_configs", get(auth_configs_handler))
            .route("/connected_accounts/link", post(link_handler))
            .with_state(log.clone());
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let client = ComposioClient::with_base_url(
            crate::providers::openai_compat::http_client().unwrap(),
            format!("http://{addr}"),
            "test-key",
            "user-1",
        );
        let link = client.connect_link("gmail").await.unwrap();
        assert_eq!(link.connected_account_id, "acct-1");
        assert!(link.redirect_url.starts_with("https://backend.composio.dev/"));
        let calls = log.lock().unwrap();
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0].get("limit").map(String::as_str), Some("200"));
        assert_eq!(calls[1].get("cursor").map(String::as_str), Some("page2"));
    }
}
