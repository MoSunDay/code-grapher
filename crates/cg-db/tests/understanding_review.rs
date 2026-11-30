//! Understanding-pipeline persistence: AST baseline, repo review, dynamic
//! facts and review-sourced edges carrying a call-site line.

use cg_core::{
    fact_source, AstBaseline, EdgeKind, EdgeSource, NewAstBaseline, NewDynamicFact, NewEdge,
    NewReview, ParsedSymbol, ReviewRow, SymbolKind,
};
use cg_db::{baseline, edges, files, repos, reviews, symbols};

async fn fresh_db() -> libsql::Connection {
    // `keep()` the tempdir: the connection outlives the scope and must be able
    // to create journal files after this function returns.
    let dir = tempfile::tempdir().unwrap().keep();
    let conn = cg_db::open_local(&dir.join("test.db")).await.unwrap();
    cg_db::migrate(&conn).await.unwrap();
    conn
}

async fn repo(conn: &libsql::Connection, path: &str) -> cg_core::Repo {
    repos::upsert(conn, path, path.trim_start_matches('/'), None)
        .await
        .unwrap()
}

fn new_baseline(repo_id: i64, run: i64, fingerprint: &str) -> NewAstBaseline {
    NewAstBaseline {
        repo_id,
        index_run_id: run,
        fingerprint: fingerprint.into(),
        baseline_json: serde_json::json!({
            "revision": run,
            "modules": [{ "name": "crates/cg-db/src", "symbols": 3, "edges": 1 }],
        })
        .to_string(),
        module_count: 1,
        symbol_count: 3,
        edge_count: 1,
    }
}

fn fact(kind: &str, subject: &str, object: &str, line: i64) -> NewDynamicFact {
    NewDynamicFact {
        kind: kind.into(),
        subject: subject.into(),
        object: object.into(),
        detail: Some(format!("call at line {line}")),
        confidence: 0.75,
        evidence: Some(format!("crates/cg-core/src/model.rs:{line}")),
        module: Some("crates/cg-core/src".into()),
    }
}

async fn seed_symbols(conn: &libsql::Connection, repo_id: i64) -> i64 {
    let fid = files::upsert(conn, repo_id, "src/lib.rs", Some("rust"), "h", 1, 10)
        .await
        .unwrap();
    let ids = symbols::replace_file_symbols(
        conn,
        repo_id,
        fid,
        &[ParsedSymbol {
            kind: SymbolKind::Function,
            name: "run".into(),
            qual_path: "run".into(),
            start_line: 1,
            end_line: 9,
            parent_qual: None,
            is_pub: true,
        }],
    )
    .await
    .unwrap();
    ids["run"]
}

#[tokio::test]
async fn baseline_upsert_is_idempotent() {
    let conn = fresh_db().await;
    let repo = repo(&conn, "/tmp/baseline").await;

    assert!(baseline::ast_baseline(&conn, repo.id)
        .await
        .unwrap()
        .is_none());

    let first: AstBaseline =
        baseline::upsert_ast_baseline(&conn, &new_baseline(repo.id, 11, "aaa"))
            .await
            .unwrap();
    assert_eq!((first.repo_id, first.index_run_id), (repo.id, 11));
    assert_eq!(first.fingerprint, "aaa");
    assert_eq!(
        (first.module_count, first.symbol_count, first.edge_count),
        (1, 3, 1)
    );
    assert!(!first.built_at.is_empty());
    let doc: serde_json::Value = serde_json::from_str(&first.baseline_json).unwrap();
    assert_eq!(doc["revision"], serde_json::json!(11));

    let second = baseline::upsert_ast_baseline(&conn, &new_baseline(repo.id, 12, "bbb"))
        .await
        .unwrap();
    assert_eq!(second.id, first.id, "one baseline row per repository");
    assert_eq!(second.fingerprint, "bbb");
    let stored = baseline::ast_baseline(&conn, repo.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(stored, second);
    let rows = cg_db::count(
        &conn,
        "SELECT COUNT(*) FROM repo_ast_baselines WHERE repo_id = ?1",
        vec![repo.id.into()],
    )
    .await
    .unwrap();
    assert_eq!(rows, 1);

    baseline::delete_ast_baseline(&conn, repo.id).await.unwrap();
    assert!(baseline::ast_baseline(&conn, repo.id)
        .await
        .unwrap()
        .is_none());
}

#[tokio::test]
async fn review_upsert_keeps_one_row_per_repo() {
    let conn = fresh_db().await;
    let repo = repo(&conn, "/tmp/review").await;
    let input = |session: &str, confirmed: i64| NewReview {
        repo_id: repo.id,
        session: session.into(),
        modules_reviewed: 2,
        confirmed,
        incorrect: 1,
        unverified: 3,
        dynamic_facts: 4,
        edges_added: 5,
        report_json: serde_json::json!({
            "session": session,
            "modules": [{ "name": "a", "verdict": "confirmed" }],
        })
        .to_string(),
    };

    assert!(reviews::review(&conn, repo.id).await.unwrap().is_none());
    let first = reviews::upsert_review(&conn, &input("sess-1", 7))
        .await
        .unwrap();
    let second = reviews::upsert_review(&conn, &input("sess-2", 9))
        .await
        .unwrap();
    assert_eq!(first.id, second.id, "review is keyed by repo_id");
    assert_eq!(second.session, "sess-2");
    assert_eq!((second.confirmed, second.edges_added), (9, 5));

    let stored: ReviewRow = reviews::review(&conn, repo.id).await.unwrap().unwrap();
    assert_eq!(stored, second);
    let doc: serde_json::Value = serde_json::from_str(&stored.report_json).unwrap();
    assert_eq!(doc["session"], serde_json::json!("sess-2"));
    let rows = cg_db::count(
        &conn,
        "SELECT COUNT(*) FROM repo_reviews WHERE repo_id = ?1",
        vec![repo.id.into()],
    )
    .await
    .unwrap();
    assert_eq!(rows, 1);
}

#[tokio::test]
async fn dynamic_facts_replace_whole_source_atomically() {
    let conn = fresh_db().await;
    let repo = repo(&conn, "/tmp/facts").await;
    let facts = vec![
        fact("dynamic_call", "a::run", "b::handle", 3),
        fact("dynamic_call", "a::run", "c::handle", 8),
    ];

    assert!(
        reviews::list_dynamic_facts(&conn, repo.id, fact_source::REVIEW)
            .await
            .unwrap()
            .is_empty()
    );

    let n = reviews::replace_dynamic_facts(&conn, repo.id, fact_source::REVIEW, &facts)
        .await
        .unwrap();
    assert_eq!(n, 2);
    let first = reviews::list_dynamic_facts(&conn, repo.id, fact_source::REVIEW)
        .await
        .unwrap();
    assert_eq!(first.len(), 2);
    assert_eq!(first[0].source, fact_source::REVIEW);
    assert_eq!(first[0].subject, "a::run");
    assert_eq!(first[0].confidence, 0.75);
    assert_eq!(first[0].module.as_deref(), Some("crates/cg-core/src"));
    assert_eq!(
        first[0].evidence.as_deref(),
        Some("crates/cg-core/src/model.rs:3")
    );

    // re-running the same replacement does not accumulate rows
    reviews::replace_dynamic_facts(&conn, repo.id, fact_source::REVIEW, &facts)
        .await
        .unwrap();
    let again = reviews::list_dynamic_facts(&conn, repo.id, fact_source::REVIEW)
        .await
        .unwrap();
    assert_eq!(again.len(), 2, "replacement is idempotent");

    // other sources are isolated, shrinking/emptying clears the source
    reviews::replace_dynamic_facts(
        &conn,
        repo.id,
        fact_source::AGENT,
        &[fact("dynamic_call", "x", "y", 1)],
    )
    .await
    .unwrap();
    reviews::replace_dynamic_facts(&conn, repo.id, fact_source::REVIEW, &[facts[0].clone()])
        .await
        .unwrap();
    let shrunk = reviews::list_dynamic_facts(&conn, repo.id, fact_source::REVIEW)
        .await
        .unwrap();
    assert_eq!(shrunk.len(), 1);
    assert_eq!(
        reviews::list_dynamic_facts(&conn, repo.id, fact_source::AGENT)
            .await
            .unwrap()
            .len(),
        1
    );
    reviews::replace_dynamic_facts(&conn, repo.id, fact_source::REVIEW, &[])
        .await
        .unwrap();
    assert!(
        reviews::list_dynamic_facts(&conn, repo.id, fact_source::REVIEW)
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn review_edge_keeps_line_and_source() {
    let conn = fresh_db().await;
    let repo = repo(&conn, "/tmp/edges").await;
    let caller_id = seed_symbols(&conn, repo.id).await;

    edges::insert(
        &conn,
        repo.id,
        &[NewEdge {
            caller_id,
            callee_name: "dispatch".into(),
            kind: EdgeKind::DynamicMethod,
            source: EdgeSource::Review,
            confidence: 0.9,
            evidence: Some("src/lib.rs:4".into()),
            task_id: None,
            line: Some(4),
        }],
    )
    .await
    .unwrap();

    let stored = edges::list_repo(&conn, repo.id, 10).await.unwrap();
    assert_eq!(stored.len(), 1);
    assert_eq!(stored[0].source, EdgeSource::Review);
    assert_eq!(stored[0].line, Some(4));
    assert_eq!(stored[0].confidence, 0.9);

    // upserting the same edge without a line keeps the known line
    edges::insert(
        &conn,
        repo.id,
        &[NewEdge {
            caller_id,
            callee_name: "dispatch".into(),
            kind: EdgeKind::DynamicMethod,
            source: EdgeSource::Review,
            confidence: 1.0,
            evidence: Some("src/lib.rs:4".into()),
            task_id: None,
            line: None,
        }],
    )
    .await
    .unwrap();
    let updated = edges::list_repo(&conn, repo.id, 10).await.unwrap();
    assert_eq!(updated.len(), 1, "upsert stays idempotent");
    assert_eq!((updated[0].line, updated[0].confidence), (Some(4), 1.0));
    assert_eq!(
        edges::for_caller(&conn, caller_id).await.unwrap()[0].line,
        Some(4)
    );
}

#[tokio::test]
async fn repo_delete_cascades_understanding_rows() {
    let conn = fresh_db().await;
    let repo = repo(&conn, "/tmp/cascade").await;
    let caller_id = seed_symbols(&conn, repo.id).await;
    baseline::upsert_ast_baseline(&conn, &new_baseline(repo.id, 1, "f"))
        .await
        .unwrap();
    reviews::upsert_review(
        &conn,
        &NewReview {
            repo_id: repo.id,
            session: "s".into(),
            modules_reviewed: 1,
            confirmed: 1,
            incorrect: 0,
            unverified: 0,
            dynamic_facts: 1,
            edges_added: 1,
            report_json: "{}".into(),
        },
    )
    .await
    .unwrap();
    reviews::replace_dynamic_facts(
        &conn,
        repo.id,
        fact_source::REVIEW,
        &[fact("dynamic_call", "a", "b", 1)],
    )
    .await
    .unwrap();
    edges::insert(
        &conn,
        repo.id,
        &[NewEdge {
            caller_id,
            callee_name: "x".into(),
            kind: EdgeKind::DirectFn,
            source: EdgeSource::Review,
            confidence: 1.0,
            evidence: None,
            task_id: None,
            line: Some(2),
        }],
    )
    .await
    .unwrap();

    repos::delete(&conn, repo.id).await.unwrap();
    for table in [
        "repo_ast_baselines",
        "repo_reviews",
        "repo_dynamic_facts",
        "call_edges",
    ] {
        let n = cg_db::count(&conn, &format!("SELECT COUNT(*) FROM {table}"), vec![])
            .await
            .unwrap();
        assert_eq!(n, 0, "repo delete cascades {table}");
    }
}

#[tokio::test]
async fn migration_adds_line_column_and_indexes() {
    let conn = fresh_db().await;
    let cols = cg_db::count(
        &conn,
        "SELECT COUNT(*) FROM pragma_table_info('call_edges') WHERE name = 'line'",
        vec![],
    )
    .await
    .unwrap();
    assert_eq!(cols, 1);
    let idx = cg_db::count(
        &conn,
        "SELECT COUNT(*) FROM sqlite_master WHERE type = 'index' AND name IN
            ('idx_dynamic_facts_repo_source', 'idx_edges_repo_source')",
        vec![],
    )
    .await
    .unwrap();
    assert_eq!(idx, 2);
}
