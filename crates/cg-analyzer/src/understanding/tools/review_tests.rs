use super::super::artifact::DOCS_DIR;
use super::super::report::{sample_report, REPORT_SCHEMA};
use super::super::{dispatch, ToolRequest, ToolRole, ToolScope};
use super::*;
use cg_core::Repo;
use serde_json::json;
use std::path::Path;

const FEATURE: &str = "f";

/// A session on a temp checkout: a registered repo, nothing indexed,
/// nothing staged.
async fn env() -> (
    tempfile::TempDir,
    libsql::Connection,
    Repo,
    std::path::PathBuf,
) {
    let dir = tempfile::tempdir().unwrap();
    let conn = cg_db::open_local(&dir.path().join("t.db")).await.unwrap();
    cg_db::migrate(&conn).await.unwrap();
    let checkout = dir.path().join("repo");
    std::fs::create_dir_all(&checkout).unwrap();
    let repo = cg_db::repos::upsert(
        &conn,
        checkout.to_str().unwrap(),
        "demo",
        Some("github.com/demo/repo"),
    )
    .await
    .unwrap();
    let staging = dir.path().join("staging");
    std::fs::create_dir_all(&staging).unwrap();
    (dir, conn, repo, staging)
}

async fn call(
    role: ToolRole,
    conn: &libsql::Connection,
    repo: &Repo,
    staging: &Path,
    name: &str,
    args: Value,
) -> Result<Value, ToolError> {
    let scope = ToolScope {
        repo_id: "github.com/demo/repo".into(),
        feature: FEATURE.into(),
        session: "s".into(),
        role,
    };
    let ctx = ToolContext {
        conn,
        repo,
        repo_root: Path::new(&repo.path),
        feature_root: staging,
        feature: FEATURE,
        staging,
        scope: &scope,
    };
    dispatch(
        &ctx,
        &ToolRequest {
            name: name.to_string(),
            args,
        },
    )
    .await
}

#[tokio::test]
async fn cross_role_calls_are_forbidden_before_any_tool_runs() {
    let (_dir, conn, repo, staging) = env().await;
    let e = call(
        ToolRole::Production,
        &conn,
        &repo,
        &staging,
        "write_review_report",
        json!({}),
    )
    .await
    .unwrap_err();
    assert_eq!(e.code, "forbidden");
    assert!(e.error.contains("write_review_report") && e.error.contains("production"));
    let e = call(
        ToolRole::Production,
        &conn,
        &repo,
        &staging,
        "read_artifact",
        json!({ "path": "x" }),
    )
    .await
    .unwrap_err();
    assert_eq!(e.code, "forbidden");
    let e = call(
        ToolRole::Review,
        &conn,
        &repo,
        &staging,
        "write_artifact",
        json!({ "path": "a.md", "content": "x" }),
    )
    .await
    .unwrap_err();
    assert_eq!(e.code, "forbidden");
    assert!(e.error.contains("write_artifact") && e.error.contains("review"));
    let e = call(
        ToolRole::Review,
        &conn,
        &repo,
        &staging,
        "finalize_artifacts",
        json!({}),
    )
    .await
    .unwrap_err();
    assert_eq!(e.code, "forbidden");
    // nothing was staged by the rejected writers
    assert!(!staging.join(DOCS_DIR).exists());
    // unknown tools stay a bad_request for both roles
    for role in [ToolRole::Production, ToolRole::Review] {
        let e = call(role, &conn, &repo, &staging, "nope", json!({}))
            .await
            .unwrap_err();
        assert_eq!(e.code, "bad_request");
    }
}

#[tokio::test]
async fn review_role_writes_only_review_reports_and_reads_them_back() {
    let (_dir, conn, repo, staging) = env().await;
    let e = call(
        ToolRole::Review,
        &conn,
        &repo,
        &staging,
        "write_review_report",
        json!({
            "report": sample_report(), "path": "overview.md"
        }),
    )
    .await
    .unwrap_err();
    assert_eq!(e.code, "invalid_report");
    let out = call(
        ToolRole::Review,
        &conn,
        &repo,
        &staging,
        "write_review_report",
        json!({
            "report": sample_report()
        }),
    )
    .await
    .unwrap();
    assert_eq!(out["path"], "review/crates-cg--core.json");
    assert_eq!(out["verdict"], "confirmed");
    assert_eq!(out["dynamic_facts"], 1);
    let file = staging
        .join(DOCS_DIR)
        .join(FEATURE)
        .join("review/crates-cg--core.json");
    let doc: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    assert_eq!(doc["schema"], REPORT_SCHEMA);
    assert_eq!(doc["edges"][0]["kind"], "fn_ptr");
    assert!(doc["edges"][0].get("evidence").is_none());

    // read_artifact is confined to the staging area
    let read = call(
        ToolRole::Review,
        &conn,
        &repo,
        &staging,
        "read_artifact",
        json!({ "path": "review/crates-cg--core.json" }),
    )
    .await
    .unwrap();
    assert_eq!(read["path"], "review/crates-cg--core.json");
    assert_eq!(read["truncated"], false);
    assert_eq!(
        read["bytes"],
        std::fs::metadata(&file).unwrap().len() as u64
    );
    let read = call(
        ToolRole::Review,
        &conn,
        &repo,
        &staging,
        "read_artifact",
        json!({ "path": "docs/f/review/crates-cg--core.json", "max_bytes": 300 }),
    )
    .await
    .unwrap();
    assert_eq!(read["truncated"], true);
    assert_eq!(read["bytes"], 300);
    let e = call(
        ToolRole::Review,
        &conn,
        &repo,
        &staging,
        "read_artifact",
        json!({ "path": "../../../etc/passwd" }),
    )
    .await
    .unwrap_err();
    assert_eq!(e.code, "forbidden");
    let e = call(
        ToolRole::Review,
        &conn,
        &repo,
        &staging,
        "read_artifact",
        json!({ "path": "docs/other/x.md" }),
    )
    .await
    .unwrap_err();
    assert_eq!(e.code, "forbidden");
    let e = call(
        ToolRole::Review,
        &conn,
        &repo,
        &staging,
        "read_artifact",
        json!({ "path": "review/missing.json" }),
    )
    .await
    .unwrap_err();
    assert_eq!(e.code, "not_found");

    // no baseline persisted yet -> not_found
    let e = call(
        ToolRole::Review,
        &conn,
        &repo,
        &staging,
        "read_ast_baseline",
        json!({}),
    )
    .await
    .unwrap_err();
    assert_eq!(e.code, "not_found");
}

#[tokio::test]
async fn read_ast_baseline_serves_the_persisted_document() {
    let (_dir, conn, repo, staging) = env().await;
    let doc = baseline::build(&conn, &repo).await.unwrap();
    let row = cg_db::baseline::upsert_ast_baseline(
        &conn,
        &baseline::to_new_ast_baseline(&doc, 3).unwrap(),
    )
    .await
    .unwrap();
    let out = call(
        ToolRole::Review,
        &conn,
        &repo,
        &staging,
        "read_ast_baseline",
        json!({}),
    )
    .await
    .unwrap();
    assert_eq!(out["fingerprint"], row.fingerprint);
    assert_eq!(out["index_run_id"], 3);
    assert_eq!(out["schema"], baseline::SCHEMA);
    assert_eq!(out["modules"], json!([]));
    assert_eq!(out["truncated"], false);
    let e = call(
        ToolRole::Review,
        &conn,
        &repo,
        &staging,
        "read_ast_baseline",
        json!({ "module": "crates/x" }),
    )
    .await
    .unwrap_err();
    assert_eq!(e.code, "not_found");
    assert!(e.error.contains("crates/x"));
}
