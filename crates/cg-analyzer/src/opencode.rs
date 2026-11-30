//! opencode server HTTP client (contract: docs/opencode-server.md).

use anyhow::{anyhow, Context, Result};
use reqwest::{Method, StatusCode};
use serde::Deserialize;
use serde_json::Value;
use std::time::{Duration, Instant};

#[derive(Clone)]
pub struct OpencodeClient {
    base: String,
    token: Option<String>,
    /// Optional model override (`CG_LLM_MODEL`), sent when creating a session.
    model: Option<String>,
    /// Session lane (`CG_LLM_SESSION_KIND`, default `agent`) and primary agent
    /// (`CG_LLM_AGENT`, default read-only `plan`). The opencoder fleet control
    /// plane defaults to the `operator` lane, which enforces per-execution Linux
    /// identities (root node); `agent` runs the plain session executor. Legacy
    /// `opencode serve` ignores `kind` and accepts `agent` natively.
    kind: Option<String>,
    agent: Option<String>,
    http: reqwest::Client,
}

/// Attempts to attach a skill to a freshly created session before giving up
/// (the control plane may answer 404 for a session it has just returned).
pub const SKILL_ATTACH_ATTEMPTS: u32 = 5;
/// Pause between those attempts.
pub const SKILL_ATTACH_BACKOFF: Duration = Duration::from_millis(400);

fn env_url() -> String {
    std::env::var("OPENCODER_SERVER_URL").unwrap_or_else(|_| "http://127.0.0.1:34096".into())
}

fn env_non_empty(key: &str) -> Option<String> {
    std::env::var(key)
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

/// Optional model override (`CG_LLM_MODEL`, e.g. `ollama/qwen3:32b`).
fn env_model() -> Option<String> {
    env_non_empty("CG_LLM_MODEL")
}

/// Session lane override (`CG_LLM_SESSION_KIND`); unset means `agent`.
fn env_kind() -> Option<String> {
    Some(env_non_empty("CG_LLM_SESSION_KIND").unwrap_or_else(|| "agent".into()))
}

/// Primary agent override (`CG_LLM_AGENT`); unset means read-only `plan`.
fn env_agent() -> Option<String> {
    Some(env_non_empty("CG_LLM_AGENT").unwrap_or_else(|| "plan".into()))
}

impl OpencodeClient {
    pub fn from_env() -> Self {
        Self::new(env_url(), std::env::var("OPENCODER_API_KEY").ok())
            .with_model(env_model())
            .with_session(env_kind(), env_agent())
    }

    pub fn new(base: String, token: Option<String>) -> Self {
        OpencodeClient {
            base: base.trim_end_matches('/').to_string(),
            token,
            model: None,
            kind: None,
            agent: None,
            http: reqwest::Client::builder()
                .timeout(Duration::from_secs(30))
                .build()
                .expect("reqwest client"),
        }
    }

    /// Override the model for sessions created by this client.
    pub fn with_model(mut self, model: Option<String>) -> Self {
        self.model = model.filter(|m| !m.trim().is_empty());
        self
    }

    /// Override the session lane and primary agent for sessions this client creates.
    pub fn with_session(mut self, kind: Option<String>, agent: Option<String>) -> Self {
        self.kind = kind.map(|k| k.trim().to_string()).filter(|k| !k.is_empty());
        self.agent = agent
            .map(|a| a.trim().to_string())
            .filter(|a| !a.is_empty());
        self
    }

    pub fn model(&self) -> Option<&str> {
        self.model.as_deref()
    }

    pub fn session_kind(&self) -> Option<&str> {
        self.kind.as_deref()
    }

    pub fn agent(&self) -> Option<&str> {
        self.agent.as_deref()
    }

    pub fn base_url(&self) -> &str {
        &self.base
    }

    /// Low-level request. Transport errors fail; HTTP errors do not — the
    /// caller decides whether a status is acceptable (409 on create/PUT means
    /// "exists / stale baseline", not failure). An empty body yields `Null`;
    /// a non-JSON body is kept as `Value::String` so error text is preserved.
    async fn send(
        &self,
        method: Method,
        path: &str,
        body: Option<&Value>,
    ) -> Result<(StatusCode, Value)> {
        let mut req = self
            .http
            .request(method.clone(), format!("{}{path}", self.base));
        if let Some(body) = body {
            req = req.json(body);
        }
        if let Some(token) = &self.token {
            req = req.bearer_auth(token);
        }
        let resp = req
            .send()
            .await
            .with_context(|| format!("{method} {path}"))?;
        let status = resp.status();
        let text = resp
            .text()
            .await
            .with_context(|| format!("read {method} {path} body"))?;
        let value = if text.trim().is_empty() {
            Value::Null
        } else {
            serde_json::from_str(&text).unwrap_or(Value::String(text))
        };
        Ok((status, value))
    }

    /// `GET` that fails on non-2xx (status + body text in the message).
    pub async fn get_json(&self, path: &str) -> Result<Value> {
        let (status, body) = self.send(Method::GET, path, None).await?;
        if !status.is_success() {
            return Err(anyhow!("GET {path} -> {status}: {}", body_text(&body)));
        }
        Ok(body)
    }

    /// `POST` returning status + body, for endpoints whose 4xx is meaningful.
    pub async fn post_json_raw(&self, path: &str, body: &Value) -> Result<(StatusCode, Value)> {
        self.send(Method::POST, path, Some(body)).await
    }

    /// `PUT` returning status + body so callers can branch on 409.
    pub async fn put_json(&self, path: &str, body: &Value) -> Result<(StatusCode, Value)> {
        self.send(Method::PUT, path, Some(body)).await
    }

    /// Override the primary agent for sessions created by this client.
    pub fn with_agent(mut self, agent: Option<&str>) -> Self {
        self.agent = agent
            .map(|a| a.trim().to_string())
            .filter(|a| !a.is_empty());
        self
    }

    /// Attach a registered skill to a session (`POST /api/sessions/{id}/skill`).
    /// The control plane can hand out a session id before its skill route can
    /// see the session (404 right after `create_session`, observed on a cold
    /// node), so a 404 is retried [`SKILL_ATTACH_ATTEMPTS`] times with a short
    /// backoff; every other status fails immediately.
    pub async fn attach_skill(&self, session_id: &str, skill: &str) -> Result<()> {
        let path = format!("/api/sessions/{session_id}/skill");
        let body = serde_json::json!({ "skill": skill });
        let mut attempt = 0;
        loop {
            attempt += 1;
            let (status, resp) = self.send(Method::POST, &path, Some(&body)).await?;
            if status.is_success() {
                return Ok(());
            }
            if status != StatusCode::NOT_FOUND || attempt >= SKILL_ATTACH_ATTEMPTS {
                return Err(anyhow!("POST {path} -> {status}: {}", body_text(&resp)));
            }
            tracing::debug!(
                attempt,
                session_id,
                "skill attach got 404 for a fresh session; retrying"
            );
            tokio::time::sleep(SKILL_ATTACH_BACKOFF).await;
        }
    }

    async fn post_json<T: for<'de> Deserialize<'de>>(
        &self,
        path: &str,
        body: &serde_json::Value,
    ) -> Result<T> {
        let (status, resp) = self.send(Method::POST, path, Some(body)).await?;
        if !status.is_success() {
            return Err(anyhow!("POST {path} -> {status}: {}", body_text(&resp)));
        }
        serde_json::from_value(resp).with_context(|| format!("decode POST {path} response"))
    }

    pub async fn create_session(&self, title: &str) -> Result<String> {
        #[derive(Deserialize)]
        struct Created {
            id: String,
        }
        let mut body = serde_json::json!({ "title": title });
        if let Some(model) = &self.model {
            body["model"] = serde_json::Value::String(model.clone());
        }
        if let Some(kind) = &self.kind {
            body["kind"] = serde_json::Value::String(kind.clone());
        }
        if let Some(agent) = &self.agent {
            body["agent"] = serde_json::Value::String(agent.clone());
        }
        let c: Created = self
            .post_json("/api/sessions", &body)
            .await
            .context("create session")?;
        Ok(c.id)
    }

    pub async fn send_prompt(&self, session_id: &str, prompt: &str) -> Result<()> {
        #[derive(Deserialize)]
        struct Admitted {
            #[allow(dead_code)]
            ok: bool,
        }
        let _: Admitted = self
            .post_json(
                &format!("/api/sessions/{session_id}/prompt"),
                &serde_json::json!({ "prompt": prompt }),
            )
            .await
            .context("send prompt")?;
        Ok(())
    }

    /// Poll messages until an assistant reply newer than `since` appears;
    /// fails as soon as the node finishes the turn without any text
    /// (explicit `draining:false`, see [`Self::fetch_reply`] semantics in
    /// docs/opencode-server.md), or when `timeout` elapses.
    pub async fn wait_reply(
        &self,
        session_id: &str,
        since_ms: i64,
        timeout: Duration,
        poll: Duration,
    ) -> Result<String> {
        let deadline = Instant::now() + timeout;
        loop {
            if Instant::now() >= deadline {
                return Err(anyhow!("timeout waiting for opencode reply"));
            }
            match self.fetch_reply(session_id, since_ms).await {
                Ok(Some(text)) if !text.trim().is_empty() => return Ok(text),
                // `draining:false` with no text block: the node ended the turn
                // without a reply (observed: reasoning-only output); waiting
                // for the timeout would not change that.
                Ok(Some(_)) => return Err(anyhow!("turn finished without a text reply")),
                Ok(None) => {}
                Err(e) if is_retryable(&e) => tracing::warn!(error = %e, "transient fetch error"),
                Err(e) => return Err(e),
            }
            tokio::time::sleep(poll).await;
        }
    }

    async fn fetch_reply(&self, session_id: &str, since_ms: i64) -> Result<Option<String>> {
        #[derive(Deserialize)]
        struct Block {
            kind: String,
            #[serde(default)]
            text: String,
        }
        #[derive(Deserialize)]
        struct Message {
            role: String,
            #[serde(default)]
            created_at: i64,
            #[serde(default)]
            blocks: Vec<Block>,
        }
        #[derive(Deserialize)]
        struct Msgs {
            #[serde(default)]
            messages: Vec<Message>,
            /// `true` while the node is still draining this session's turn; the
            /// persisted assistant message may still be partial then.
            #[serde(default)]
            draining: Option<bool>,
        }
        let path = format!("/api/sessions/{session_id}/messages");
        let (status, body) = self.send(Method::GET, &path, None).await?;
        if !status.is_success() {
            return Err(anyhow!("fetch messages -> {status}"));
        }
        let msgs: Msgs = serde_json::from_value(body).context("decode messages")?;
        if msgs.draining == Some(true) {
            return Ok(None);
        }
        let Some(latest) = msgs
            .messages
            .iter()
            .filter(|m| m.role == "assistant" && m.created_at > since_ms)
            .max_by_key(|m| m.created_at)
        else {
            return Ok(None);
        };
        let text = latest
            .blocks
            .iter()
            .filter(|b| b.kind == "text")
            .map(|b| b.text.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        // An explicit `draining:false` means the turn is over, so even an empty
        // text (reasoning- or tool-only assistant message) is final. Without
        // the field (legacy server) an empty message may still be filling up.
        if msgs.draining == Some(false) || !text.trim().is_empty() {
            Ok(Some(text))
        } else {
            Ok(None)
        }
    }

    /// Best effort: the session is discarded even when the call fails.
    pub async fn delete_session(&self, session_id: &str) -> Result<()> {
        self.send(Method::DELETE, &format!("/api/sessions/{session_id}"), None)
            .await
            .map(|_| ())
    }

    /// One-shot: fresh session, prompt, wait for reply, cleanup.
    pub async fn complete(&self, title: &str, prompt: &str, timeout: Duration) -> Result<String> {
        self.complete_with_skill(title, prompt, timeout, None).await
    }

    /// Like [`complete`](Self::complete), attaching a registered skill first.
    /// A skill that cannot be attached fails the call before the prompt is
    /// sent (an agent session is blind without its bundle); the session is
    /// deleted either way.
    pub async fn complete_with_skill(
        &self,
        title: &str,
        prompt: &str,
        timeout: Duration,
        skill: Option<&str>,
    ) -> Result<String> {
        let sid = self.create_session(title).await?;
        let before = chrono_now_ms();
        let result = async {
            if let Some(skill) = skill {
                self.attach_skill(&sid, skill).await?;
            }
            self.send_prompt(&sid, prompt).await?;
            self.wait_reply(&sid, before, timeout, Duration::from_millis(800))
                .await
        }
        .await;
        let _ = self.delete_session(&sid).await;
        result
    }
}

/// Body of an error response, as text.
fn body_text(body: &Value) -> String {
    match body {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

fn is_retryable(e: &anyhow::Error) -> bool {
    let msg = format!("{e:#}").to_lowercase();
    msg.contains("timeout")
        || msg.contains("timed out")
        || msg.contains("connection")
        || msg.contains("502")
        || msg.contains("503")
}

fn chrono_now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}
