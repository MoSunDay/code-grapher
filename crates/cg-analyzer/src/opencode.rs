//! opencode server HTTP client (contract: docs/opencode-server.md).

use anyhow::{anyhow, Context, Result};
use serde::Deserialize;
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

    async fn post_json<T: for<'de> Deserialize<'de>>(
        &self,
        path: &str,
        body: &serde_json::Value,
    ) -> Result<T> {
        let mut req = self.http.post(format!("{}{path}", self.base)).json(body);
        if let Some(token) = &self.token {
            req = req.bearer_auth(token);
        }
        let resp = req.send().await.with_context(|| format!("POST {path}"))?;
        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            return Err(anyhow!("POST {path} -> {status}: {text}"));
        }
        Ok(resp.json::<T>().await?)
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

    /// Poll messages until an assistant reply newer than `since` appears.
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
                Ok(_) => {}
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
        let url = format!("{}/api/sessions/{session_id}/messages", self.base);
        let mut req = self.http.get(&url);
        if let Some(token) = &self.token {
            req = req.bearer_auth(token);
        }
        let resp = req.send().await.context("fetch messages")?;
        if !resp.status().is_success() {
            return Err(anyhow!("fetch messages -> {}", resp.status()));
        }
        let msgs: Msgs = resp.json().await?;
        if msgs.draining == Some(true) {
            return Ok(None);
        }
        Ok(msgs
            .messages
            .iter()
            .filter(|m| m.role == "assistant" && m.created_at > since_ms)
            .max_by_key(|m| m.created_at)
            .map(|m| {
                m.blocks
                    .iter()
                    .filter(|b| b.kind == "text")
                    .map(|b| b.text.as_str())
                    .collect::<Vec<_>>()
                    .join("\n")
            }))
    }

    pub async fn delete_session(&self, session_id: &str) -> Result<()> {
        let url = format!("{}/api/sessions/{session_id}", self.base);
        let mut req = self.http.delete(&url);
        if let Some(token) = &self.token {
            req = req.bearer_auth(token);
        }
        let _ = req.send().await;
        Ok(())
    }

    /// One-shot: fresh session, prompt, wait for reply, cleanup.
    pub async fn complete(&self, title: &str, prompt: &str, timeout: Duration) -> Result<String> {
        let sid = self.create_session(title).await?;
        let before = chrono_now_ms();
        let result = async {
            self.send_prompt(&sid, prompt).await?;
            self.wait_reply(&sid, before, timeout, Duration::from_millis(800))
                .await
        }
        .await;
        let _ = self.delete_session(&sid).await;
        result
    }
}

fn is_retryable(e: &anyhow::Error) -> bool {
    let msg = format!("{e:#}").to_lowercase();
    msg.contains("timeout")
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
