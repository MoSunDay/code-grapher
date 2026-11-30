//! Tool gateway contract: session-token auth (one production + one review
//! token per run), manifest, status-code mapping and the staging write path
//! behind `POST /api/tools/{name}`.

use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use cg_analyzer::understanding::tools::{ToolRole, PRODUCTION_TOOLS, REVIEW_TOOLS};
use cg_server::state::{AppState, ServerConfig};
use cg_server::tools;
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tower::ServiceExt;

const GIT_URL: &str = "github.com/demo/repo";

/// Temp DB + feature root, one registered repo with a single indexed file.
async fn app() -> (tempfile::TempDir, AppState, String) {
    let dir = tempfile::tempdir().unwrap();
    let db = cg_db::open_local(&dir.path().join("test.db"))
        .await
        .unwrap();
    cg_db::migrate(&db).await.unwrap();
    let cfg = ServerConfig {
        feature_root: dir.path().join("feature-data"),
        ..ServerConfig::default()
    };
    let state = AppState::new(db.clone(), cfg);
    let repo_dir = dir.path().join("repo");
    std::fs::create_dir_all(&repo_dir).unwrap();
    let repo = cg_db::repos::upsert(&db, repo_dir.to_str().unwrap(), "demo", Some(GIT_URL))
        .await
        .unwrap();
    cg_db::files::upsert(&db, repo.id, "src/lib.rs", Some("rust"), "h1", 1, 2)
        .await
        .unwrap();
    let feature_repo_id = cg_db::repos::feature_repo_id_of(&repo).unwrap();
    (dir, state, feature_repo_id)
}

async fn json_body(response: axum::response::Response) -> Value {
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

/// Tool names of a manifest, in order.
fn tool_names(manifest: &Value) -> Vec<&str> {
    manifest["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect()
}

/// One gateway call; `None` sends no Authorization header.
async fn call(
    app: &axum::Router,
    token: Option<&str>,
    name: &str,
    body: &str,
) -> (StatusCode, Value) {
    let mut request = Request::post(format!("/api/tools/{name}"))
        .header(header::CONTENT_TYPE, "application/json");
    if let Some(token) = token {
        request = request.header(header::AUTHORIZATION, format!("Bearer {token}"));
    }
    let response = app
        .clone()
        .oneshot(request.body(Body::from(body.to_string())).unwrap())
        .await
        .unwrap();
    let status = response.status();
    (status, json_body(response).await)
}

async fn get(app: &axum::Router, uri: &str) -> (StatusCode, Value) {
    let response = app
        .clone()
        .oneshot(Request::get(uri).body(Body::empty()).unwrap())
        .await
        .unwrap();
    let status = response.status();
    (status, json_body(response).await)
}

#[tokio::test]
async fn bearer_token_gates_the_tools_and_manifest_is_public() {
    let (_dir, state, feature_repo_id) = app().await;
    let app = cg_server::api::router(state.clone());
    assert!(state.tool_tokens.is_empty());

    let (status, body) = call(&app, None, "repo_overview", "{}").await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(body["code"], "unauthorized");
    assert_eq!(body["error"], "missing bearer token");
    assert!(body["hint"].as_str().unwrap().contains("Bearer"));

    let (status, body) = call(&app, Some("garbage"), "repo_overview", "{}").await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(body["code"], "unauthorized");
    assert_eq!(body["error"], "unknown or revoked session token");

    // public manifest, no token needed
    let (status, manifest) = get(&app, "/api/tools/manifest").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(manifest["ok"], true);
    // the public manifest is the production role's: its own 10 tools, never
    // the union with the review-only ones
    assert_eq!(manifest["role"], "production");
    let names = tool_names(&manifest);
    assert_eq!(names, PRODUCTION_TOOLS);
    assert_eq!(names.len(), 10);
    for review_only in REVIEW_TOOLS {
        assert!(
            PRODUCTION_TOOLS.contains(review_only) || !names.contains(review_only),
            "{review_only} must not leak into the production manifest"
        );
    }
    assert_eq!(manifest["endpoint"]["path"], "/api/tools/{name}");
    assert_eq!(manifest["endpoint"]["method"], "POST");

    let endpoint = tools::endpoint(&state, &feature_repo_id, "f");
    assert_eq!(
        state.tool_tokens.len(),
        2,
        "one production + one review token"
    );
    assert!(endpoint.base_url.starts_with("http://"));
    assert!(!endpoint.base_url.ends_with('/'));

    let (status, overview) = call(&app, Some(&endpoint.token), "repo_overview", "{}").await;
    assert_eq!(status, StatusCode::OK, "{overview}");
    assert_eq!(overview["repo"], "demo");
    assert_eq!(overview["file_count"], 1);

    // empty body = no arguments
    let (status, _) = call(&app, Some(&endpoint.token), "repo_overview", "").await;
    assert_eq!(status, StatusCode::OK);

    let (status, body) = call(&app, Some(&endpoint.token), "repo_overview", "[1, 2]").await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["code"], "bad_request");
    let (status, body) = call(&app, Some(&endpoint.token), "repo_overview", "{oops").await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["code"], "bad_request");
}

#[tokio::test]
async fn artifact_tool_maps_errors_and_writes_into_the_session_staging_area() {
    let (dir, state, feature_repo_id) = app().await;
    let app = cg_server::api::router(state.clone());
    let endpoint = tools::endpoint(&state, &feature_repo_id, "f");
    let token = endpoint.token.as_str();

    let (status, written) = call(
        &app,
        Some(token),
        "write_artifact",
        &json!({"path": "overview.md", "content": "# x\n\nbody\n"}).to_string(),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{written}");
    assert_eq!(written["path"], "overview.md");
    let staged = dir
        .path()
        .join("feature-data/staging")
        .join(&feature_repo_id)
        .join(&endpoint.session)
        .join("docs/f/overview.md");
    assert_eq!(std::fs::read_to_string(&staged).unwrap(), "# x\n\nbody\n");

    let (status, body) = call(
        &app,
        Some(token),
        "write_artifact",
        r#"{"path":"../x.md","content":"x"}"#,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(body["code"], "forbidden");

    let (status, body) = call(&app, Some(token), "no_such_tool", "{}").await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["code"], "bad_request");

    let too_long = json!({"path": "big.md", "content": "line\n".repeat(401)}).to_string();
    let (status, body) = call(&app, Some(token), "write_artifact", &too_long).await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(body["code"], "too_large");
    assert!(body["hint"].as_str().unwrap().contains("split_markdown"));

    assert_eq!(
        tools::status_for("invalid_tree"),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    assert_eq!(
        tools::status_for("invalid_report"),
        StatusCode::BAD_REQUEST,
        "a report that violates its schema is a validation error"
    );
    assert_eq!(
        tools::status_for("internal"),
        StatusCode::INTERNAL_SERVER_ERROR
    );

    // a token for a repo nobody registered -> 404, not a tool failure
    let orphan = tools::endpoint(&state, &"0".repeat(64), "f");
    let (status, body) = call(&app, Some(&orphan.token), "repo_overview", "{}").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["code"], "not_found");

    let revoked = tools::revoke(&state, &endpoint);
    assert_eq!(
        revoked,
        tools::Revoked {
            production: true,
            review: true
        }
    );
    let again = tools::revoke(&state, &endpoint); // idempotent
    assert_eq!(
        again,
        tools::Revoked {
            production: false,
            review: false
        }
    );
    assert_eq!(
        state.tool_tokens.len(),
        2,
        "only the orphan run's tokens remain"
    );
    let (status, body) = call(&app, Some(token), "repo_overview", "{}").await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(body["code"], "unauthorized");
}

#[tokio::test]
async fn ephemeral_gateway_serves_only_the_tool_routes() {
    let (_dir, state, feature_repo_id) = app().await;
    let gateway = tools::serve_ephemeral(state.clone()).await.unwrap();
    assert!(gateway.base_url.starts_with("http://127.0.0.1:"));
    assert_ne!(gateway.state.cfg.port, 0);

    // the rewritten port is what the agent is told to call
    let endpoint = tools::endpoint(&gateway.state, &feature_repo_id, "f");
    assert_eq!(endpoint.base_url, gateway.base_url);
    // the ephemeral gateway hands out both roles from the same call
    assert_eq!(gateway.state.tool_tokens.len(), 2);
    assert!(endpoint.review_token.is_some());

    let (status, body) = http_get(&gateway.base_url, "/api/tools/manifest").await;
    assert_eq!(status, 200);
    assert_eq!(body["role"], "production");
    assert_eq!(tool_names(&body), PRODUCTION_TOOLS);
    let (status, _) = http_get(&gateway.base_url, "/api/health").await;
    assert_eq!(
        status, 404,
        "ephemeral gateway must not expose the daemon API"
    );

    gateway.shutdown().await;
}

/// Minimal HTTP/1.1 GET (Content-Length responses only) so the test needs no
/// HTTP client dependency.
async fn http_get(base_url: &str, path: &str) -> (u16, Value) {
    let addr = base_url.trim_start_matches("http://");
    let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
    let request = format!("GET {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n");
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).await.unwrap();
    let text = String::from_utf8_lossy(&raw);
    let (head, body) = text.split_once("\r\n\r\n").unwrap_or((&text, ""));
    let status = head
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    (status, serde_json::from_str(body).unwrap_or(Value::Null))
}

#[tokio::test]
async fn endpoint_mints_both_roles_for_one_session() {
    let (_dir, state, feature_repo_id) = app().await;
    let endpoint = tools::endpoint(&state, &feature_repo_id, "f");
    let review_token = endpoint.review_token.clone().expect("review token");
    assert_ne!(endpoint.token, review_token, "roles must not share a token");

    let production = state.tool_tokens.resolve(&endpoint.token).unwrap();
    let review = state.tool_tokens.resolve(&review_token).unwrap();
    assert_eq!(production.role, ToolRole::Production);
    assert_eq!(review.role, ToolRole::Review);
    // same session (staging directory), same scope otherwise
    for scope in [&production, &review] {
        assert_eq!(scope.repo_id, feature_repo_id);
        assert_eq!(scope.feature, "f");
        assert_eq!(scope.session, endpoint.session);
    }
    assert_eq!(state.tool_tokens.len(), 2);
}

#[tokio::test]
async fn both_tokens_authenticate_and_each_sees_only_its_role() {
    let (_dir, state, feature_repo_id) = app().await;
    let app = cg_server::api::router(state.clone());
    let endpoint = tools::endpoint(&state, &feature_repo_id, "f");
    let review_token = endpoint.review_token.as_deref().unwrap();

    // shared read-only tool: both roles are authenticated (not 401/403)
    for token in [&endpoint.token, review_token] {
        let (status, overview) = call(&app, Some(token), "repo_overview", "{}").await;
        assert_eq!(status, StatusCode::OK, "{overview}");
        assert_eq!(overview["repo"], "demo");
    }

    // role boundary through HTTP: production-only and review-only tools are
    // forbidden for the other token (dispatch checks the scope's role)
    let (status, body) = call(&app, Some(review_token), "write_artifact", "{}").await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(body["code"], "forbidden");
    let (status, body) = call(&app, Some(&endpoint.token), "write_review_report", "{}").await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(body["code"], "forbidden");
    let (status, body) = call(&app, Some(&endpoint.token), "read_ast_baseline", "{}").await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(body["code"], "forbidden");

    // a report that violates its schema is a validation error, not a 500
    let (status, body) = call(
        &app,
        Some(review_token),
        "write_review_report",
        r#"{"report":{}}"#,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["code"], "invalid_report");
}

#[tokio::test]
async fn revoke_removes_both_tokens_and_survives_a_partial_state() {
    let (_dir, state, feature_repo_id) = app().await;
    let app = cg_server::api::router(state.clone());
    let endpoint = tools::endpoint(&state, &feature_repo_id, "f");
    let review_token = endpoint.review_token.clone().unwrap();

    // the review token was already dropped (e.g. revoked elsewhere): the
    // production token must still be cleaned up and nothing panics
    assert!(state.tool_tokens.revoke(&review_token));
    let revoked = tools::revoke(&state, &endpoint);
    assert_eq!(
        revoked,
        tools::Revoked {
            production: true,
            review: false
        }
    );
    assert!(state.tool_tokens.is_empty());

    // an endpoint without a review token only revokes what it has
    let single = cg_analyzer::understanding::ToolEndpoint {
        base_url: String::new(),
        session: String::new(),
        token: state
            .tool_tokens
            .issue(cg_analyzer::understanding::tools::ToolScope {
                repo_id: feature_repo_id.clone(),
                feature: "f".into(),
                session: "s".into(),
                role: ToolRole::Production,
            }),
        review_token: None,
    };
    assert_eq!(
        tools::revoke(&state, &single),
        tools::Revoked {
            production: true,
            review: false
        }
    );
    assert!(state.tool_tokens.is_empty());

    // after a full revoke neither token opens the gateway any more
    let endpoint = tools::endpoint(&state, &feature_repo_id, "f");
    let review_token = endpoint.review_token.clone().unwrap();
    tools::revoke(&state, &endpoint);
    for token in [&endpoint.token, &review_token] {
        let (status, body) = call(&app, Some(token), "repo_overview", "{}").await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        assert_eq!(body["code"], "unauthorized");
    }
}
