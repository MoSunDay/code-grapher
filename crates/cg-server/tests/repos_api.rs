//! Repo API contract: deletion conflicts (stop watcher on delete) and Git URL
//! identity (origin detection on path registration, PATCH validation/dedup).

use axum::body::Body;
use axum::http::{Request, StatusCode};
use cg_server::index_jobs::{claim, release};
use cg_server::state::{AppState, ServerConfig};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tower::ServiceExt;

#[tokio::test]
async fn delete_conflicts_during_indexing_and_stops_watcher() {
    let repo_dir = tempfile::tempdir().unwrap();
    let data_dir = tempfile::tempdir().unwrap();
    let db = cg_db::open_local(&data_dir.path().join("test.db"))
        .await
        .unwrap();
    cg_db::migrate(&db).await.unwrap();
    let cfg = ServerConfig {
        feature_root: data_dir.path().to_path_buf(),
        ..ServerConfig::default()
    };
    let state = AppState::new(db.clone(), cfg);
    let repo = cg_db::repos::upsert(&db, repo_dir.path().to_str().unwrap(), "rm", None)
        .await
        .unwrap();
    let app = cg_server::api::router(state.clone());

    let stop = Arc::new(AtomicBool::new(false));
    state
        .watcher_stops
        .lock()
        .unwrap()
        .insert(repo.id, Arc::clone(&stop));

    assert!(claim(&state, repo.id));
    let conflict = delete(&app, repo.id).await;
    assert_eq!(
        conflict,
        StatusCode::CONFLICT,
        "indexing repo must not delete"
    );
    assert!(cg_db::repos::get(&db, repo.id).await.unwrap().is_some());
    release(&state, repo.id);

    cg_db::repos::set_status(&db, repo.id, cg_core::repo_status::CLONING, None)
        .await
        .unwrap();
    let conflict = delete(&app, repo.id).await;
    assert_eq!(
        conflict,
        StatusCode::CONFLICT,
        "cloning repo must not delete"
    );
    cg_db::repos::set_status(&db, repo.id, cg_core::repo_status::READY, None)
        .await
        .unwrap();

    let ok = delete(&app, repo.id).await;
    assert_eq!(ok, StatusCode::OK);
    assert!(cg_db::repos::get(&db, repo.id).await.unwrap().is_none());
    assert!(stop.load(Ordering::SeqCst), "delete must stop the watcher");
    assert!(
        !state.watcher_stops.lock().unwrap().contains_key(&repo.id),
        "delete must forget the watcher stop flag"
    );
}

async fn delete(app: &axum::Router, id: i64) -> StatusCode {
    app.clone()
        .oneshot(
            Request::delete(format!("/api/repos/{id}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap()
        .status()
}

// ---------------------------------------------------------------------------
// Git URL identity: path registration detects origin; PATCH backfills it.
// ---------------------------------------------------------------------------

fn git_ok(dir: &std::path::Path, args: &[&str]) {
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .expect("git binary");
    assert!(
        out.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// Fresh temp repository whose `origin` remote points at `url`.
fn git_repo_with_origin(url: &str) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    git_ok(dir.path(), &["init", "--quiet"]);
    git_ok(dir.path(), &["remote", "add", "origin", url]);
    dir
}

/// Router over a fresh migrated DB; returns the tempdir backing the DB file and
/// the connection for direct row assertions.
async fn test_app() -> (tempfile::TempDir, libsql::Connection, axum::Router) {
    let data_dir = tempfile::tempdir().unwrap();
    let db = cg_db::open_local(&data_dir.path().join("test.db"))
        .await
        .unwrap();
    cg_db::migrate(&db).await.unwrap();
    let cfg = ServerConfig {
        feature_root: data_dir.path().to_path_buf(),
        ..ServerConfig::default()
    };
    (
        data_dir,
        db.clone(),
        cg_server::api::router(AppState::new(db, cfg)),
    )
}

async fn json_response(response: axum::response::Response) -> serde_json::Value {
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null)
}

fn json_request(method: &str, uri: String, body: serde_json::Value) -> Request<Body> {
    Request::builder()
        .method(method)
        .uri(uri)
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .unwrap()
}

async fn post_repo(app: &axum::Router, body: serde_json::Value) -> (StatusCode, serde_json::Value) {
    let response = app
        .clone()
        .oneshot(json_request("POST", "/api/repos".into(), body))
        .await
        .unwrap();
    let status = response.status();
    (status, json_response(response).await)
}

async fn patch(
    app: &axum::Router,
    id: i64,
    body: serde_json::Value,
) -> (StatusCode, serde_json::Value) {
    let response = app
        .clone()
        .oneshot(json_request("PATCH", format!("/api/repos/{id}"), body))
        .await
        .unwrap();
    let status = response.status();
    (status, json_response(response).await)
}

fn is_sha256_hex(v: &serde_json::Value) -> bool {
    v.as_str().is_some_and(|s| {
        s.len() == 64
            && s.chars()
                .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
    })
}

#[tokio::test]
async fn register_by_path_detects_origin_git_url() {
    let (_data_dir, db, app) = test_app().await;
    let checkout = git_repo_with_origin("git@github.com:org/repo.git");
    let (status, body) = post_repo(
        &app,
        serde_json::json!({ "path": checkout.path().to_str().unwrap(), "name": "local" }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["repo"]["git_url"], "github.com/org/repo");
    assert!(is_sha256_hex(&body["feature_repo_id"]), "{body}");
    let id = body["repo"]["id"].as_i64().unwrap();
    let row = cg_db::repos::get(&db, id).await.unwrap().unwrap();
    assert_eq!(row.git_url.as_deref(), Some("github.com/org/repo"));
}

#[tokio::test]
async fn patch_git_url_validates_dedups_and_detects() {
    let (_data_dir, db, app) = test_app().await;
    let dir_a = tempfile::tempdir().unwrap();
    let dir_b = tempfile::tempdir().unwrap();
    let a = cg_db::repos::upsert(&db, dir_a.path().to_str().unwrap(), "a", None)
        .await
        .unwrap();
    let b = cg_db::repos::upsert(
        &db,
        dir_b.path().to_str().unwrap(),
        "b",
        Some("github.com/org/other"),
    )
    .await
    .unwrap();

    // explicit url: validated, canonicalized, persisted
    let (status, body) = patch(
        &app,
        a.id,
        serde_json::json!({ "git_url": "https://github.com/Org/Repo.git" }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["repo"]["git_url"], "github.com/Org/Repo");
    assert_eq!(body["detected"], false);
    assert!(is_sha256_hex(&body["feature_repo_id"]), "{body}");
    let row = cg_db::repos::get(&db, a.id).await.unwrap().unwrap();
    assert_eq!(row.git_url.as_deref(), Some("github.com/Org/Repo"));

    // invalid -> 400, unchanged
    let (status, body) = patch(&app, a.id, serde_json::json!({ "git_url": "not a url!" })).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");

    // owned by another repo -> 409 carrying that repo, unchanged
    let (status, body) = patch(
        &app,
        a.id,
        serde_json::json!({ "git_url": "github.com/org/other" }),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["repo"]["id"], b.id);
    let row = cg_db::repos::get(&db, a.id).await.unwrap().unwrap();
    assert_eq!(row.git_url.as_deref(), Some("github.com/Org/Repo"));

    // neither git_url nor auto_detect -> 400
    let (status, body) = patch(&app, a.id, serde_json::json!({})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");

    // auto_detect on a plain (non-git) directory -> 400
    let (status, body) = patch(&app, a.id, serde_json::json!({ "auto_detect": true })).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");

    // unknown repo -> 404
    let (status, body) = patch(
        &app,
        999_999,
        serde_json::json!({ "git_url": "github.com/x/y" }),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");

    // blank git_url clears the identity
    let (status, body) = patch(&app, a.id, serde_json::json!({ "git_url": "" })).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body["repo"]["git_url"].is_null(), "{body}");
    assert!(body["feature_repo_id"].is_null(), "{body}");
    assert!(cg_db::repos::get(&db, a.id)
        .await
        .unwrap()
        .unwrap()
        .git_url
        .is_none());

    // explicit JSON null also clears (distinct from an absent key, which is 400)
    let (status, _) = patch(
        &app,
        a.id,
        serde_json::json!({ "git_url": "github.com/org/refill" }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, body) = patch(&app, a.id, serde_json::json!({ "git_url": null })).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body["repo"]["git_url"].is_null(), "{body}");
}

#[tokio::test]
async fn patch_auto_detect_reads_origin() {
    let (_data_dir, db, app) = test_app().await;
    let checkout = git_repo_with_origin("https://github.com/org/auto.git");
    let c = cg_db::repos::upsert(&db, checkout.path().to_str().unwrap(), "c", None)
        .await
        .unwrap();
    let (status, body) = patch(&app, c.id, serde_json::json!({ "auto_detect": true })).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["detected"], true);
    assert_eq!(body["repo"]["git_url"], "github.com/org/auto");
}
