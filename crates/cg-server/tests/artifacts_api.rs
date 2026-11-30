//! Understanding-artifact API contract: AST baseline, review and dynamic
//! facts under `/api/features/{repo_id}/…` (repo resolution, 404s, shapes).

use axum::body::Body;
use axum::http::{Request, StatusCode};
use cg_core::{NewAstBaseline, NewDynamicFact, NewReview};
use cg_server::state::{AppState, ServerConfig};
use tower::ServiceExt;

const GIT_URL: &str = "github.com/demo/artifacts";

/// `(temp dir, router, feature repo_id, DB connection)` — one registered
/// repo (`demo`) with a feature identity; tests seed rows through the
/// connection the router shares.
type App = (tempfile::TempDir, axum::Router, String, libsql::Connection);

async fn app() -> App {
    let dir = tempfile::tempdir().unwrap();
    let db = cg_db::open_local(&dir.path().join("test.db"))
        .await
        .unwrap();
    cg_db::migrate(&db).await.unwrap();
    let repo_dir = dir.path().join("repo");
    std::fs::create_dir_all(&repo_dir).unwrap();
    let repo = cg_db::repos::upsert(&db, repo_dir.to_str().unwrap(), "demo", Some(GIT_URL))
        .await
        .unwrap();
    let cfg = ServerConfig {
        feature_root: dir.path().join("feature-data"),
        ..ServerConfig::default()
    };
    let state = AppState::new(db.clone(), cfg);
    let feature_repo_id = cg_db::repos::feature_repo_id_of(&repo).unwrap();
    (dir, cg_server::api::router(state), feature_repo_id, db)
}

/// Primary key of the only registered repo.
async fn only_repo_pk(db: &libsql::Connection) -> i64 {
    cg_db::repos::list(db).await.unwrap().remove(0).repo.id
}

async fn get(app: &axum::Router, uri: &str) -> (StatusCode, serde_json::Value) {
    let response = app
        .clone()
        .oneshot(Request::get(uri).body(Body::empty()).unwrap())
        .await
        .unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    (status, serde_json::from_slice(&bytes).unwrap())
}

fn baseline(repo_id: i64) -> NewAstBaseline {
    NewAstBaseline {
        repo_id,
        index_run_id: 7,
        fingerprint: "abc123".into(),
        baseline_json: r#"{"schema":"code-grapher/understanding/baseline/1","modules":[]}"#.into(),
        module_count: 3,
        symbol_count: 12,
        edge_count: 40,
    }
}

fn review(repo_id: i64) -> NewReview {
    NewReview {
        repo_id,
        session: "s1".into(),
        modules_reviewed: 3,
        confirmed: 5,
        incorrect: 1,
        unverified: 2,
        dynamic_facts: 2,
        edges_added: 1,
        report_json: r#"{"summary":"mostly confirmed"}"#.into(),
    }
}

fn fact(kind: &str, subject: &str) -> NewDynamicFact {
    NewDynamicFact {
        kind: kind.into(),
        subject: subject.into(),
        object: "router::mount".into(),
        detail: Some("boxed handler".into()),
        confidence: 0.75,
        evidence: Some("crates/cg-server/src/main.rs:42".into()),
        module: Some("cg-server/src".into()),
    }
}

#[tokio::test]
async fn baseline_and_review_are_404_until_a_run_persisted_them() {
    let (_dir, app, repo_id, db) = app().await;
    let pk = only_repo_pk(&db).await;

    let base = format!("/api/features/{repo_id}");
    let (status, body) = get(&app, &format!("{base}/ast-baseline")).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert!(body["error"].as_str().unwrap().contains("no ast baseline"));
    let (status, body) = get(&app, &format!("{base}/review")).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert!(body["error"].as_str().unwrap().contains("no review"));

    cg_db::baseline::upsert_ast_baseline(&db, &baseline(pk))
        .await
        .unwrap();
    cg_db::reviews::upsert_review(&db, &review(pk))
        .await
        .unwrap();

    let (status, body) = get(&app, &format!("{base}/ast-baseline")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["repo_id"], repo_id);
    let stored = &body["baseline"];
    assert_eq!(stored["repo_id"], pk);
    assert_eq!(stored["index_run_id"], 7);
    assert_eq!(stored["fingerprint"], "abc123");
    assert_eq!(stored["module_count"], 3);
    assert_eq!(stored["edge_count"], 40);
    // the document is returned exactly as stored: a serialized JSON string
    assert_eq!(
        stored["baseline_json"],
        r#"{"schema":"code-grapher/understanding/baseline/1","modules":[]}"#
    );
    assert!(stored["built_at"].as_str().is_some_and(|s| !s.is_empty()));

    let (status, body) = get(&app, &format!("{base}/review")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["repo_id"], repo_id);
    let stored = &body["review"];
    assert_eq!(stored["session"], "s1");
    assert_eq!(stored["modules_reviewed"], 3);
    assert_eq!(
        (stored["confirmed"].as_i64(), stored["incorrect"].as_i64()),
        (Some(5), Some(1))
    );
    assert_eq!(stored["edges_added"], 1);
    assert_eq!(stored["report_json"], r#"{"summary":"mostly confirmed"}"#);
    assert!(stored["created_at"].as_str().is_some_and(|s| !s.is_empty()));
}

#[tokio::test]
async fn dynamic_facts_validate_the_source_and_return_the_array() {
    let (_dir, app, repo_id, db) = app().await;
    let pk = only_repo_pk(&db).await;
    // the AST baseline persists its own dynamic edges as facts of source `ast`
    cg_db::reviews::replace_dynamic_facts(
        &db,
        pk,
        cg_core::understanding::fact_source::AST,
        &[fact("dynamic_method", "web::app::render")],
    )
    .await
    .unwrap();
    cg_db::reviews::replace_dynamic_facts(
        &db,
        pk,
        cg_core::understanding::fact_source::REVIEW,
        &[fact("dynamic_call", "server::boot")],
    )
    .await
    .unwrap();
    cg_db::reviews::replace_dynamic_facts(
        &db,
        pk,
        cg_core::understanding::fact_source::AGENT,
        &[fact("dynamic_call", "a::x"), fact("trait_call", "b::y")],
    )
    .await
    .unwrap();

    let base = format!("/api/features/{repo_id}/dynamic-facts");

    // source is required, must be known; normalized (trim + case)
    for (query, fragment) in [
        ("", "source' is required"),
        ("?source=", "source' is required"),
        ("?source=nope", "unknown source"),
        ("?source=baseline", "unknown source"),
    ] {
        let (status, body) = get(&app, &format!("{base}{query}")).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{query}");
        assert!(
            body["error"].as_str().unwrap().contains(fragment),
            "{query}: {body}"
        );
    }

    // the error lists every accepted source, `ast` included
    let (_, body) = get(&app, &format!("{base}?source=nope")).await;
    let error = body["error"].as_str().unwrap();
    for listed in ["ast", "review", "agent", "llm"] {
        assert!(error.contains(listed), "{error} must list {listed}");
    }

    // AST baseline edges are retrievable like any other source
    let (status, ast) = get(&app, &format!("{base}?source=ast")).await;
    assert_eq!(status, StatusCode::OK);
    let ast = ast.as_array().expect("the body is the facts array");
    assert_eq!(ast.len(), 1);
    assert_eq!(ast[0]["source"], "ast");
    assert_eq!(ast[0]["kind"], "dynamic_method");
    assert_eq!(ast[0]["subject"], "web::app::render");
    assert!(ast[0]["id"].as_i64().unwrap() > 0);

    let (status, facts) = get(&app, &format!("{base}?source=review")).await;
    assert_eq!(status, StatusCode::OK);
    let facts = facts.as_array().expect("the body is the facts array");
    assert_eq!(facts.len(), 1);
    assert_eq!(facts[0]["source"], "review");
    assert_eq!(facts[0]["subject"], "server::boot");
    assert_eq!(facts[0]["object"], "router::mount");
    assert_eq!(facts[0]["confidence"], 0.75);
    assert_eq!(facts[0]["evidence"], "crates/cg-server/src/main.rs:42");
    assert!(facts[0]["id"].as_i64().unwrap() > 0);

    // normalization: uppercase + surrounding blanks select the same source
    let (_, ast) = get(&app, &format!("{base}?source=%20AST%20")).await;
    assert_eq!(ast.as_array().unwrap().len(), 1);
    let (_, agent) = get(&app, &format!("{base}?source=%20AGENT%20")).await;
    let agent = agent.as_array().unwrap();
    assert_eq!(agent.len(), 2);
    assert_eq!(agent[0]["subject"], "a::x");
    assert_eq!(agent[1]["subject"], "b::y");

    // a source with no facts yet is an empty array, not a 404
    let (status, facts) = get(&app, &format!("{base}?source=llm")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(facts, serde_json::json!([]));
}

#[tokio::test]
async fn unknown_or_malformed_repo_ids_match_the_feature_conventions() {
    let (_dir, app, ..) = app().await;
    for path in ["ast-baseline", "review", "dynamic-facts?source=review"] {
        let (status, body) = get(&app, &format!("/api/features/{}/{}", "0".repeat(64), path)).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{path}");
        assert_eq!(body["error"], "repo not found for feature id");

        let (status, body) = get(&app, &format!("/api/features/not-an-id/{path}")).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{path}");
        assert!(body["error"]
            .as_str()
            .unwrap()
            .contains("repo_id must be 64 lowercase hex characters"));
    }
}
