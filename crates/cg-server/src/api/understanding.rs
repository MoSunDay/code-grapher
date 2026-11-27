//! Repo-understanding API: trigger generation and report job status.
//!
//! Addresses are feature repo_ids (`sha256(canonical git_url)`), matching the
//! rest of `/api/features/*`.

use crate::doc_jobs;
use crate::state::AppState;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::Json;
use cg_analyzer::understanding::DocConfig;
use cg_analyzer::OpencodeClient;
use cg_core::repo_status::READY;
use serde_json::{json, Value};

type ApiResult = Result<Json<Value>, (StatusCode, Json<Value>)>;

fn not_found(message: &str) -> (StatusCode, Json<Value>) {
    (StatusCode::NOT_FOUND, Json(json!({ "error": message })))
}

fn conflict(message: &str) -> (StatusCode, Json<Value>) {
    (StatusCode::CONFLICT, Json(json!({ "error": message })))
}

fn internal(error: impl std::fmt::Display) -> (StatusCode, Json<Value>) {
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        Json(json!({ "error": error.to_string() })),
    )
}

/// POST /api/features/{repo_id}/generate — start an understanding job.
/// Always returns immediately; progress arrives on the WS event stream.
pub async fn generate(State(state): State<AppState>, Path(repo_id): Path<String>) -> ApiResult {
    cg_feature::validate_repo_id(&repo_id).map_err(|e| {
        (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": e.to_string() })),
        )
    })?;
    let repo = cg_db::repos::find_by_feature_repo_id(&state.db, &repo_id)
        .await
        .map_err(internal)?
        .ok_or_else(|| not_found("repo not found for feature id"))?;
    if repo.status != READY {
        return Err(conflict("repo is not ready (still cloning or failed)"));
    }
    let started = doc_jobs::spawn(
        state.clone(),
        repo,
        repo_id.clone(),
        OpencodeClient::from_env(),
        DocConfig::from_env(),
    );
    Ok(Json(json!({
        "repo_id": repo_id,
        "ok": true,
        "started": started,
        "running": !started,
    })))
}

/// GET /api/features/{repo_id}/generate — current job status.
pub async fn status(State(state): State<AppState>, Path(repo_id): Path<String>) -> ApiResult {
    cg_feature::validate_repo_id(&repo_id).map_err(|e| {
        (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": e.to_string() })),
        )
    })?;
    let status = doc_jobs::status(&state, &repo_id);
    Ok(Json(json!({ "repo_id": repo_id, "status": status })))
}
