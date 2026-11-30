//! Understanding artifacts API: the persisted AST baseline, the latest module
//! review and the dynamic facts a repo-understanding run produced (the
//! baseline's own dynamic edges plus the review / agent / LLM assertions).
//!
//! Addresses are feature repo_ids (`sha256(canonical git_url)`), like the rest
//! of `/api/features/*`. Rows are returned as stored: `baseline_json` /
//! `report_json` stay serialized JSON strings.

use crate::state::AppState;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::Json;
use cg_core::model::Repo;
use cg_core::understanding::fact_source;
use cg_feature::validate_repo_id;
use serde::Deserialize;
use serde_json::{json, Value};

type ApiResult = Result<Json<Value>, (StatusCode, Json<Value>)>;

fn bad_request(error: impl std::fmt::Display) -> (StatusCode, Json<Value>) {
    (
        StatusCode::BAD_REQUEST,
        Json(json!({ "error": error.to_string() })),
    )
}

fn not_found(error: impl std::fmt::Display) -> (StatusCode, Json<Value>) {
    (
        StatusCode::NOT_FOUND,
        Json(json!({ "error": error.to_string() })),
    )
}

fn internal(error: impl std::fmt::Display) -> (StatusCode, Json<Value>) {
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        Json(json!({ "error": error.to_string() })),
    )
}

/// Sources accepted by `?source=`, in the order they are listed in errors.
/// `ast` is the persisted AST-baseline dynamic edges; the others are the
/// facts the review, agent and LLM stages asserted.
const FACT_SOURCES: &[&str] = &[
    fact_source::AST,
    fact_source::REVIEW,
    fact_source::AGENT,
    fact_source::LLM,
];

/// `{repo_id}` -> DB row: 400 on a malformed feature id, 404 when no
/// repository carries it (same convention as `POST .../generate`).
async fn resolve_repo(state: &AppState, repo_id: &str) -> Result<Repo, (StatusCode, Json<Value>)> {
    validate_repo_id(repo_id).map_err(bad_request)?;
    cg_db::repos::find_by_feature_repo_id(&state.db, repo_id)
        .await
        .map_err(internal)?
        .ok_or_else(|| not_found("repo not found for feature id"))
}

/// `?source=`: trimmed and lower-cased; must be a known, nonempty source.
/// `ast` selects the dynamic edges the AST baseline persisted; the other
/// sources select facts asserted by a later stage of the understanding run.
fn normalize_source(raw: Option<&str>) -> Result<&'static str, (StatusCode, Json<Value>)> {
    let expected = format!("expected one of: {}", FACT_SOURCES.join(" | "));
    let raw = raw
        .map(str::trim)
        .filter(|source| !source.is_empty())
        .ok_or_else(|| bad_request(format!("query parameter 'source' is required; {expected}")))?;
    let lowered = raw.to_ascii_lowercase();
    FACT_SOURCES
        .iter()
        .copied()
        .find(|known| *known == lowered)
        .ok_or_else(|| bad_request(format!("unknown source {raw:?}; {expected}")))
}

/// GET /api/features/{repo_id}/ast-baseline — the graph snapshot the
/// understanding run was reviewed against, or 404 before the first run.
pub async fn ast_baseline(State(state): State<AppState>, Path(repo_id): Path<String>) -> ApiResult {
    let repo = resolve_repo(&state, &repo_id).await?;
    let baseline = cg_db::baseline::ast_baseline(&state.db, repo.id)
        .await
        .map_err(internal)?
        .ok_or_else(|| {
            not_found("no ast baseline for this repo; run the understanding job first")
        })?;
    let baseline = serde_json::to_value(&baseline).map_err(internal)?;
    Ok(Json(json!({ "repo_id": repo_id, "baseline": baseline })))
}

/// GET /api/features/{repo_id}/review — latest module review of the repo, or
/// 404 before the first reviewed run.
pub async fn review(State(state): State<AppState>, Path(repo_id): Path<String>) -> ApiResult {
    let repo = resolve_repo(&state, &repo_id).await?;
    let review = cg_db::reviews::review(&state.db, repo.id)
        .await
        .map_err(internal)?
        .ok_or_else(|| not_found("no review for this repo; run the understanding job first"))?;
    let review = serde_json::to_value(&review).map_err(internal)?;
    Ok(Json(json!({ "repo_id": repo_id, "review": review })))
}

#[derive(Deserialize, Default)]
pub struct DynamicFactsQuery {
    pub source: Option<String>,
}

/// GET /api/features/{repo_id}/dynamic-facts?source=ast|review|agent|llm —
/// the facts of that source, oldest first. The body is the array itself
/// (empty until a run produced facts for the source).
pub async fn dynamic_facts(
    State(state): State<AppState>,
    Path(repo_id): Path<String>,
    Query(query): Query<DynamicFactsQuery>,
) -> ApiResult {
    let repo = resolve_repo(&state, &repo_id).await?;
    let source = normalize_source(query.source.as_deref())?;
    let facts = cg_db::reviews::list_dynamic_facts(&state.db, repo.id, source)
        .await
        .map_err(internal)?;
    Ok(Json(serde_json::to_value(&facts).map_err(internal)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn source_is_normalized_and_validated() {
        assert_eq!(normalize_source(Some(" AST ")).unwrap(), fact_source::AST);
        assert_eq!(
            normalize_source(Some(" Review ")).unwrap(),
            fact_source::REVIEW
        );
        assert_eq!(normalize_source(Some("AGENT")).unwrap(), fact_source::AGENT);
        assert_eq!(normalize_source(Some("llm")).unwrap(), fact_source::LLM);
        for missing in [None, Some(""), Some("   ")] {
            assert_eq!(
                normalize_source(missing).map_err(|e| e.0),
                Err(StatusCode::BAD_REQUEST)
            );
        }
        for unknown in ["pipeline", "reviewer", "static"] {
            assert_eq!(
                normalize_source(Some(unknown)).map_err(|e| e.0),
                Err(StatusCode::BAD_REQUEST),
                "{unknown} must not be a dynamic-fact source"
            );
        }
    }
}
