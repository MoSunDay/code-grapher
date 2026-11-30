//! Cross-role tests of the review namespace: the production tools may never
//! write `review/` or `review.json`, normalized or not, while the review role
//! keeps `write_review_report` as the only agent path to `review/<slug>.json`.

use super::super::report::sample_report;
use super::super::{dispatch, ToolContext, ToolError, ToolRequest, ToolRole, ToolScope};
use super::{is_review_path, DOCS_DIR};
use cg_core::Repo;
use serde_json::{json, Value};
use std::path::Path;

const FEATURE: &str = "f";

/// A session on a temp checkout: a registered repo, nothing staged.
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

#[test]
fn review_namespace_is_the_top_level_directory_only() {
    for rel in [
        "review",
        "review/",
        "review.json",
        "review.json/forge.json",
        "review/a.json",
        "review/index.md",
        "review/deep/x.md",
    ] {
        assert!(is_review_path(rel), "{rel} must be reserved");
    }
    for rel in [
        "review.md",
        "reviewer/x.json",
        "modules/review/index.md",
        "modules/a/review.json",
        "overview.md",
    ] {
        assert!(!is_review_path(rel), "{rel} must stay writable");
    }
}

#[tokio::test]
async fn production_tools_cannot_write_the_review_namespace() {
    let (_dir, conn, repo, staging) = env().await;
    let report = json!({ "path": "review/forged.json", "content": "{}" });
    for path in [
        "review/forged.json",
        "review.json",
        "review",
        "review.json/forge.json",
        " review/forged.json ",
        "docs/f/review/forged.json",
        "docs/f/review.json",
        "review/index.md",
        "review/../review/forged.json",
    ] {
        let mut args = report.clone();
        args["path"] = json!(path);
        let e = call(
            ToolRole::Production,
            &conn,
            &repo,
            &staging,
            "write_artifact",
            args,
        )
        .await
        .unwrap_err();
        assert_eq!(e.code, "forbidden", "{path}: {e}");
        assert!(e.error.contains("review namespace"), "{path}: {e}");
    }
    // every production writer takes an agent-supplied path: all are guarded
    for (name, args) in [
        (
            "split_markdown",
            json!({ "path": "review/forged.md", "content": "# forged\n\nbody\n" }),
        ),
        (
            "split_markdown",
            json!({ "path": "docs/f/review/forged.md", "content": "# forged\n\nbody\n" }),
        ),
        ("ensure_index_md", json!({ "dir": "review" })),
        ("ensure_index_md", json!({ "dir": "docs/f/review" })),
        (
            "ensure_module_chain",
            json!({ "module": "crates/x", "path": "review" }),
        ),
        (
            "ensure_module_chain",
            json!({ "module": "crates/x", "path": "docs/f/review" }),
        ),
    ] {
        let e = call(
            ToolRole::Production,
            &conn,
            &repo,
            &staging,
            name,
            args.clone(),
        )
        .await
        .unwrap_err();
        assert_eq!(e.code, "forbidden", "{name} {args}: {e}");
    }
    assert!(
        !staging.join(DOCS_DIR).exists(),
        "a rejected write must not stage anything"
    );
}

#[tokio::test]
async fn nested_review_names_stay_writable() {
    let (_dir, conn, repo, staging) = env().await;
    let out = call(
        ToolRole::Production,
        &conn,
        &repo,
        &staging,
        "write_artifact",
        json!({ "path": "modules/demo/review.md", "content": "# review\n\nbody\n" }),
    )
    .await
    .unwrap();
    assert_eq!(out["path"], "modules/demo/review.md");
    assert!(staging
        .join(DOCS_DIR)
        .join(FEATURE)
        .join("modules/demo/review.md")
        .is_file());
    assert!(!staging.join(DOCS_DIR).join(FEATURE).join("review").exists());
}

#[tokio::test]
async fn the_review_role_keeps_the_only_report_writer() {
    let (_dir, conn, repo, staging) = env().await;
    let out = call(
        ToolRole::Review,
        &conn,
        &repo,
        &staging,
        "write_review_report",
        json!({ "report": sample_report() }),
    )
    .await
    .unwrap();
    assert_eq!(out["path"], "review/crates-cg--core.json");
    // the reviewer has no access to the production writers at all
    let e = call(
        ToolRole::Review,
        &conn,
        &repo,
        &staging,
        "write_artifact",
        json!({ "path": "review/forged.json", "content": "{}" }),
    )
    .await
    .unwrap_err();
    assert_eq!(e.code, "forbidden");
    // and its own writer accepts only review/<slug>.json
    for bad in ["review.json", "review/index.md", "modules/a/index.md"] {
        let e = call(
            ToolRole::Review,
            &conn,
            &repo,
            &staging,
            "write_review_report",
            json!({ "report": sample_report(), "path": bad }),
        )
        .await
        .unwrap_err();
        assert_eq!(e.code, "invalid_report", "{bad}: {e}");
    }
    assert_eq!(
        std::fs::read_dir(staging.join(DOCS_DIR).join(FEATURE).join("review"))
            .unwrap()
            .count(),
        1,
        "only the report tool wrote into review/"
    );
}
