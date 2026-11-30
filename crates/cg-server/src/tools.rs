//! HTTP tool gateway: the understanding agents reach the code graph only
//! through `POST /api/tools/{name}`, authenticated by a session token minted
//! for one run and bound to one role (production = document agent, review =
//! reviewer); `GET /api/tools/manifest` is public (skill registration).

use crate::state::{AppState, ServerConfig};
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use cg_analyzer::understanding::tools::{
    self, ToolContext, ToolError, ToolRequest, ToolRole, ToolScope,
};
use cg_analyzer::understanding::ToolEndpoint;
use cg_core::Repo;
use serde_json::{json, Value};

/// Overrides the advertised URL when the opencode server reaches the gateway
/// through another address than `127.0.0.1:<port>` (e.g. another container).
const PUBLIC_URL_ENV: &str = "CG_TOOLS_PUBLIC_URL";

/// `(status, body)` of every gateway failure; the body is the ToolError shape.
type GatewayError = (StatusCode, ToolError);
type GatewayResult = Result<Value, GatewayError>;

/// Routes: `POST /api/tools/{name}` (Bearer session token) and
/// `GET /api/tools/manifest` (public).
pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/tools/manifest", get(manifest))
        .route("/api/tools/{name}", post(call))
}

/// Public base URL the agent uses: `CG_TOOLS_PUBLIC_URL`, else
/// `http://127.0.0.1:<cfg.port>`; a trailing '/' is trimmed.
pub fn base_url(cfg: &ServerConfig) -> String {
    std::env::var(PUBLIC_URL_ENV)
        .ok()
        .map(|raw| raw.trim().trim_end_matches('/').to_string())
        .filter(|url| !url.is_empty())
        .unwrap_or_else(|| format!("http://127.0.0.1:{}", cfg.port))
}

/// Mint the session tokens of one understanding run and return the endpoint
/// handed to the orchestrator. Both tokens share the session id (which doubles
/// as the staging directory name): `token` carries the production role for the
/// document agent, `review_token` the review role for the reviewer, so each
/// agent only ever sees its own tool list.
pub fn endpoint(state: &AppState, feature_repo_id: &str, feature: &str) -> ToolEndpoint {
    let session = tools::new_session_id();
    let token = issue(
        state,
        feature_repo_id,
        feature,
        &session,
        ToolRole::Production,
    );
    let review_token = issue(state, feature_repo_id, feature, &session, ToolRole::Review);
    ToolEndpoint {
        base_url: base_url(&state.cfg),
        session,
        token,
        review_token: Some(review_token),
    }
}

fn issue(
    state: &AppState,
    feature_repo_id: &str,
    feature: &str,
    session: &str,
    role: ToolRole,
) -> String {
    state.tool_tokens.issue(ToolScope {
        repo_id: feature_repo_id.into(),
        feature: feature.into(),
        session: session.into(),
        role,
    })
}

/// Outcome of [`revoke`]: `true` when the token was still known and got removed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Revoked {
    pub production: bool,
    /// `false` when the endpoint carried no review token.
    pub review: bool,
}

/// Revoke both tokens of a finished run (idempotent). Each token is removed on
/// its own, so a token that is already gone — or was never minted — never keeps
/// the other one alive. Token values are never logged.
pub fn revoke(state: &AppState, endpoint: &ToolEndpoint) -> Revoked {
    let production = state.tool_tokens.revoke(&endpoint.token);
    let review = endpoint
        .review_token
        .as_deref()
        .is_some_and(|token| state.tool_tokens.revoke(token));
    if !production {
        tracing::debug!("production session token was already revoked");
    }
    if endpoint.review_token.is_some() && !review {
        tracing::debug!("review session token was already revoked");
    }
    Revoked { production, review }
}

/// Manifest of the production role plus the `ok` envelope and the call
/// convention. It lists `PRODUCTION_TOOLS` only: the review-only tools belong
/// to the reviewer's manifest (`tools::manifest_for(ToolRole::Review)`).
pub fn manifest_body() -> Value {
    let mut value = tools::manifest();
    if let Some(map) = value.as_object_mut() {
        map.insert("ok".into(), Value::Bool(true));
        map.insert(
            "endpoint".into(),
            json!({
                "method": "POST",
                "path": "/api/tools/{name}",
                "auth": "Authorization: Bearer <session token>",
            }),
        );
    }
    value
}

/// HTTP status of one tool error code: validation failures (including a
/// report that violates its schema) are `400`; `internal` and unknown codes
/// -> 500.
pub fn status_for(code: &str) -> StatusCode {
    match code {
        "bad_request" | "invalid_report" => StatusCode::BAD_REQUEST,
        "forbidden" => StatusCode::FORBIDDEN,
        "not_found" => StatusCode::NOT_FOUND,
        "too_large" => StatusCode::PAYLOAD_TOO_LARGE,
        "invalid_tree" => StatusCode::UNPROCESSABLE_ENTITY,
        _ => StatusCode::INTERNAL_SERVER_ERROR,
    }
}

fn unauthorized(error: &str, hint: &str) -> GatewayError {
    (
        StatusCode::UNAUTHORIZED,
        ToolError::new("unauthorized", error, hint),
    )
}

fn internal(error: impl std::fmt::Display) -> GatewayError {
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        ToolError::new(
            "internal",
            error.to_string(),
            "retry once, then report the failure",
        ),
    )
}

async fn manifest() -> Json<Value> {
    Json(manifest_body())
}

async fn call(
    State(state): State<AppState>,
    Path(name): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    match handle(&state, &name, &headers, &body).await {
        Ok(value) => (StatusCode::OK, Json(value)).into_response(),
        Err((status, error)) => (status, Json(error)).into_response(),
    }
}

async fn handle(state: &AppState, name: &str, headers: &HeaderMap, body: &[u8]) -> GatewayResult {
    let (scope, repo) = authenticate(state, headers).await?;
    let args = parse_args(body)?;
    dispatch_tool(state, &scope, &repo, name, args).await
}

/// Bearer token -> `(scope, repo)`; a token whose repo identity no longer
/// exists is a 404 rather than a 401 so the agent can tell the two apart.
async fn authenticate(
    state: &AppState,
    headers: &HeaderMap,
) -> Result<(ToolScope, Repo), GatewayError> {
    let raw = headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok());
    let token = tools::parse_bearer(raw).ok_or_else(|| {
        unauthorized(
            "missing bearer token",
            "send Authorization: Bearer <session token>",
        )
    })?;
    let scope = state.tool_tokens.resolve(&token).ok_or_else(|| {
        unauthorized(
            "unknown or revoked session token",
            "the token is only valid while the understanding job runs",
        )
    })?;
    let repo = cg_db::repos::find_by_feature_repo_id(&state.db, &scope.repo_id)
        .await
        .map_err(internal)?
        .ok_or_else(|| {
            (
                StatusCode::NOT_FOUND,
                ToolError::new(
                    "not_found",
                    "repo not found for this session",
                    "the repository identity changed; re-run the understanding job",
                ),
            )
        })?;
    Ok((scope, repo))
}

/// Empty body means no arguments; otherwise the body must be a JSON object
/// (`null` counts as empty). Everything else is a `bad_request`.
fn parse_args(body: &[u8]) -> Result<Value, GatewayError> {
    if body.iter().all(u8::is_ascii_whitespace) {
        return Ok(json!({}));
    }
    let bad = |message: &str| (StatusCode::BAD_REQUEST, ToolError::bad_request(message));
    let value: Value =
        serde_json::from_slice(body).map_err(|e| bad(&format!("invalid JSON body: {e}")))?;
    match value {
        Value::Null => Ok(json!({})),
        Value::Object(_) => Ok(value),
        _ => Err(bad("body must be a JSON object of tool arguments")),
    }
}

async fn dispatch_tool(
    state: &AppState,
    scope: &ToolScope,
    repo: &Repo,
    name: &str,
    args: Value,
) -> GatewayResult {
    let staging = tools::staging_dir(&state.cfg.feature_root, &scope.repo_id, &scope.session)
        .map_err(|e| (status_for(e.code), e))?;
    // Write tools create their own directories, so a failure here only
    // matters for read-only tools that never touch the staging area.
    let _ = std::fs::create_dir_all(&staging);
    let ctx = ToolContext {
        conn: &state.db,
        repo,
        repo_root: std::path::Path::new(&repo.path),
        feature_root: &state.cfg.feature_root,
        feature: &scope.feature,
        staging: &staging,
        scope,
    };
    let request = ToolRequest {
        name: name.to_string(),
        args,
    };
    tools::dispatch(&ctx, &request)
        .await
        .map_err(|e| (status_for(e.code), e))
}

/// Loopback-only gateway on an OS-assigned port, used by `cg-cli understand`
/// in agent mode: no daemon, no other routes, torn down with the run.
pub struct EphemeralGateway {
    pub base_url: String,
    /// The state actually serving the gateway. Its `cfg.port` was rewritten to
    /// the bound port, so `endpoint(&gateway.state, ..)` advertises a URL the
    /// agent can reach; it shares the token store with the router.
    pub state: AppState,
    task: tokio::task::JoinHandle<()>,
}

impl EphemeralGateway {
    /// Stop the gateway. Dropping the handle without calling this leaves the
    /// server running until the runtime shuts down.
    pub async fn shutdown(self) {
        self.task.abort();
        let _ = self.task.await;
    }
}

pub async fn serve_ephemeral(state: AppState) -> anyhow::Result<EphemeralGateway> {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let mut state = state;
    state.cfg.port = addr.port();
    let app = routes().with_state(state.clone());
    let task = tokio::spawn(async move {
        if let Err(e) = axum::serve(listener, app).await {
            tracing::error!(error = %e, "ephemeral tool gateway stopped");
        }
    });
    Ok(EphemeralGateway {
        base_url: format!("http://{addr}"),
        state,
        task,
    })
}
