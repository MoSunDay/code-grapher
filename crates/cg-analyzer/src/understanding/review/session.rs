//! One review session on `cg-repo-review`: create, attach the review skill,
//! send the prompt, wait for the reply, delete — the sequence of
//! `agent::run_document_spec`, but the opencode session id is returned as
//! well so the review row can name the session that produced each report.
//! The prompt carries the review token and is never logged.

use crate::opencode::OpencodeClient;
use crate::understanding::agent;
use anyhow::{Context, Result};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Poll interval of `wait_reply` (same cadence as the document sessions).
const POLL: Duration = Duration::from_millis(800);

/// Outcome of one session. `reply` is `Err` when the prompt could not be
/// delivered or no reply arrived in time; the session is deleted either way.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionOutcome {
    /// opencode session id (stored on the review row).
    pub id: String,
    /// The reviewer's closing text, or the failure formatted for a warning.
    pub reply: Result<String, String>,
}

/// Run one review session titled `title`. Fails only when no session could
/// be created (then there is no id to report).
pub async fn run(
    client: &OpencodeClient,
    title: &str,
    prompt: &str,
    timeout: Duration,
) -> Result<SessionOutcome> {
    let spec = agent::review::spec();
    let client = client.clone().with_agent(Some(spec.name));
    let id = client
        .create_session(title)
        .await
        .with_context(|| format!("create review session {title}"))?;
    let since = now_ms();
    if let Err(e) = client.attach_skill(&id, spec.skill).await {
        tracing::warn!(session = %id, error = %e, "attach review skill failed; continuing without it");
    }
    let reply = async {
        client.send_prompt(&id, prompt).await?;
        client.wait_reply(&id, since, timeout, POLL).await
    }
    .await
    .map_err(|e| format!("{e:#}"));
    let _ = client.delete_session(&id).await;
    tracing::debug!(session = %id, title, ok = reply.is_ok(), "review session finished");
    Ok(SessionOutcome { id, reply })
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}
