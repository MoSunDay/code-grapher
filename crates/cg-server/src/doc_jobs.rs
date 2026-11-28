//! Background repo-understanding jobs: on-demand API trigger plus optional
//! periodic refresh. Single-flight per feature repo_id, like index jobs.

use crate::state::{AppState, DocStatus};
use cg_analyzer::understanding::{self, DocConfig, DocProgress};
use cg_analyzer::OpencodeClient;
use cg_core::repo_status::READY;
use cg_core::Repo;
use serde_json::{json, Value};
use std::time::Duration;

/// Try to claim the per-feature-repo doc job slot.
pub fn claim(state: &AppState, feature_repo_id: &str) -> bool {
    let mut guard = state.docs.lock().unwrap_or_else(|p| p.into_inner());
    let entry = guard.entry(feature_repo_id.to_string()).or_default();
    if entry.running {
        return false;
    }
    entry.running = true;
    entry.stage = "queued".into();
    entry.doc = String::new();
    entry.done = 0;
    entry.total = 0;
    entry.message = "任务已排队".into();
    entry.last_error = None;
    entry.updated_at = Some(now_ms());
    true
}

fn release(state: &AppState, feature_repo_id: &str) {
    let mut guard = state.docs.lock().unwrap_or_else(|p| p.into_inner());
    if let Some(entry) = guard.get_mut(feature_repo_id) {
        entry.running = false;
        entry.updated_at = Some(now_ms());
    }
}

fn emit_progress(state: &AppState, repo: &Repo, feature_repo_id: &str, progress: &DocProgress) {
    {
        let mut guard = state.docs.lock().unwrap_or_else(|p| p.into_inner());
        let entry = guard.entry(feature_repo_id.to_string()).or_default();
        entry.stage = progress.stage.to_string();
        entry.doc = progress.doc.clone();
        entry.done = progress.done;
        entry.total = progress.total;
        entry.message = progress.message.clone();
        entry.updated_at = Some(now_ms());
    }
    state.emit(&json!({
        "type": "doc_progress",
        "repo_id": repo.id,
        "feature_repo_id": feature_repo_id,
        "stage": progress.stage,
        "doc": progress.doc,
        "done": progress.done,
        "total": progress.total,
        "message": progress.message,
    }));
}

/// Claim and spawn a generation job. Returns false when one already runs.
pub fn spawn(
    state: AppState,
    repo: Repo,
    feature_repo_id: String,
    client: OpencodeClient,
    cfg: DocConfig,
) -> bool {
    if !claim(&state, &feature_repo_id) {
        return false;
    }
    tokio::spawn(async move {
        let job_state = state.clone();
        let job_repo = repo.clone();
        let job_feature = feature_repo_id.clone();
        let progress = move |p: DocProgress| emit_progress(&job_state, &job_repo, &job_feature, &p);
        let endpoint = crate::tools::endpoint(&state, &feature_repo_id, &cfg.feature_name);
        let result = understanding::generate(
            &state.db,
            &repo,
            &state.cfg.feature_root,
            &client,
            &cfg,
            Some(&endpoint),
            progress,
        )
        .await;
        // Pipeline mode never calls the gateway; revoking anyway keeps the
        // store empty between runs.
        crate::tools::revoke(&state, &endpoint);
        let status = match result {
            Ok(res) => {
                if let Ok(fp) = cg_db::files::fingerprint(&state.db, repo.id).await {
                    state
                        .doc_fingerprints
                        .lock()
                        .unwrap_or_else(|p| p.into_inner())
                        .insert(repo.id, fp);
                }
                state.emit(&json!({
                    "type": "doc_done",
                    "repo_id": repo.id,
                    "feature_repo_id": feature_repo_id,
                    "feature": res.feature,
                    "outcome": res.outcome,
                    "files": res.files,
                    "commit": res.commit,
                    "model": res.model,
                    "duration_ms": res.duration_ms,
                    "mode": res.mode,
                    "agent": res.agent,
                    "warnings": res.warnings,
                }));
                "ok"
            }
            Err(e) => {
                let message = format!("{e:#}");
                tracing::warn!(repo_id = repo.id, error = %message, "repo understanding failed");
                state.emit(&json!({
                    "type": "doc_failed",
                    "repo_id": repo.id,
                    "feature_repo_id": feature_repo_id,
                    "error": message,
                }));
                "error"
            }
        };
        finish(&state, &feature_repo_id, status);
        release(&state, &feature_repo_id);
    });
    true
}

fn finish(state: &AppState, feature_repo_id: &str, status: &str) {
    let mut guard = state.docs.lock().unwrap_or_else(|p| p.into_inner());
    if let Some(entry) = guard.get_mut(feature_repo_id) {
        if status == "ok" {
            entry.last_outcome = Some("ok".into());
        } else {
            entry.last_error = Some("generation failed; see server log".into());
        }
        entry.updated_at = Some(now_ms());
    }
}

/// `CG_DOC_INTERVAL_SECS` (0/unset = disabled), clamped to one day.
pub fn interval_from_env() -> Duration {
    std::env::var("CG_DOC_INTERVAL_SECS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .map(|n| Duration::from_secs(n.min(86_400)))
        .unwrap_or(Duration::ZERO)
}

/// Periodically regenerate documents for repos whose indexed content changed.
pub fn spawn_periodic(state: AppState, interval: Duration) {
    tokio::spawn(async move {
        let mut ticker = tokio::time::interval(interval);
        ticker.tick().await; // skip the immediate tick at startup
        loop {
            ticker.tick().await;
            let repos = cg_db::repos::all(&state.db).await.unwrap_or_default();
            for repo in repos {
                if repo.status != READY || repo.git_url.is_none() {
                    continue;
                }
                let Some(feature_repo_id) = cg_db::repos::feature_repo_id_of(&repo) else {
                    continue;
                };
                let Ok(fingerprint) = cg_db::files::fingerprint(&state.db, repo.id).await else {
                    continue;
                };
                let unchanged = state
                    .doc_fingerprints
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .get(&repo.id)
                    .is_some_and(|last| *last == fingerprint);
                if unchanged {
                    continue;
                }
                let client = OpencodeClient::from_env();
                let cfg = DocConfig::from_env();
                spawn(state.clone(), repo.clone(), feature_repo_id, client, cfg);
            }
        }
    });
}

/// Current status snapshot for the API.
pub fn status(state: &AppState, feature_repo_id: &str) -> DocStatus {
    state
        .docs
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .get(feature_repo_id)
        .cloned()
        .unwrap_or_default()
}

/// Config summary exposed by `GET /api/config`.
pub fn config_summary() -> Value {
    let cfg = DocConfig::from_env();
    json!({
        "feature_name": cfg.feature_name,
        "timeout_secs": cfg.timeout.as_secs(),
        "interval_secs": interval_from_env().as_secs(),
        "model": std::env::var("CG_LLM_MODEL").ok(),
    })
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}
