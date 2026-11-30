use super::*;
use cg_core::{EdgeKind, EdgeSource, ParsedSymbol, SymbolKind};

fn symbol(qual: &str) -> ParsedSymbol {
    ParsedSymbol {
        kind: SymbolKind::Function,
        name: qual.rsplit("::").next().unwrap_or(qual).to_string(),
        qual_path: qual.to_string(),
        start_line: 1,
        end_line: 2,
        parent_qual: None,
        is_pub: true,
    }
}

/// repo with two modules; `a` has an AST edge and an LLM callback edge.
async fn fixture() -> (tempfile::TempDir, Connection, Repo) {
    let dir = tempfile::tempdir().unwrap();
    let conn = cg_db::open_local(&dir.path().join("t.db")).await.unwrap();
    cg_db::migrate(&conn).await.unwrap();
    let repo = cg_db::repos::upsert(&conn, "/tmp/x", "demo", Some("github.com/demo/repo"))
        .await
        .unwrap();
    let a = cg_db::files::upsert(
        &conn,
        repo.id,
        "crates/a/src/lib.rs",
        Some("rust"),
        "h",
        1,
        30,
    )
    .await
    .unwrap();
    let b = cg_db::files::upsert(
        &conn,
        repo.id,
        "crates/b/src/lib.rs",
        Some("rust"),
        "h",
        1,
        10,
    )
    .await
    .unwrap();
    let mut a_ids = cg_db::symbols::replace_file_symbols(
        &conn,
        repo.id,
        a,
        &[symbol("a::run"), symbol("a::step")],
    )
    .await
    .unwrap();
    cg_db::symbols::replace_file_symbols(&conn, repo.id, b, &[symbol("b::serve")])
        .await
        .unwrap();
    let run = a_ids.remove("a::run").unwrap();
    assert!(a_ids.remove("a::step").is_some());
    // callees are inserted by name and resolved like the indexer does
    let edge = |caller: i64, name: &str, kind, source| cg_core::NewEdge {
        caller_id: caller,
        callee_name: name.to_string(),
        kind,
        source,
        confidence: if source == EdgeSource::Ast { 1.0 } else { 0.8 },
        evidence: None,
        task_id: None,
        line: Some(7),
    };
    cg_db::edges::insert(
        &conn,
        repo.id,
        &[
            edge(run, "step", EdgeKind::DirectFn, EdgeSource::Ast),
            edge(run, "serve", EdgeKind::Callback, EdgeSource::Llm),
            edge(run, "lost", EdgeKind::DirectFn, EdgeSource::Ast),
        ],
    )
    .await
    .unwrap();
    cg_db::edges::resolve_by_name(&conn, repo.id).await.unwrap();
    (dir, conn, repo)
}

#[tokio::test]
async fn build_is_deterministic_and_extracts_dynamic_edges() {
    let (_dir, conn, repo) = fixture().await;
    let doc = build(&conn, &repo).await.unwrap();
    assert_eq!(doc.schema, SCHEMA);
    assert_eq!(doc.stats.modules_total, 2);
    assert_eq!(doc.stats.modules, 2);
    assert_eq!(doc.stats.files, 2);
    assert_eq!(doc.stats.loc, 40);
    assert_eq!(doc.stats.edges, 3);
    // ranked like list_modules: the larger module first
    let names: Vec<&str> = doc.modules.iter().map(|m| m.module.as_str()).collect();
    assert_eq!(names, ["crates/a", "crates/b"]);
    let a = &doc.modules[0];
    assert_eq!(a.edges, 3);
    assert_eq!(a.dynamic_edge_total, 1);
    assert_eq!(a.dynamic_edges.len(), 1);
    let e = &a.dynamic_edges[0];
    assert_eq!(e.kind, "callback");
    assert_eq!(e.source, "llm");
    assert_eq!(e.to, "b::serve");
    assert_eq!(e.line, Some(7));
    assert!(a
        .flows
        .iter()
        .all(|f| f.sources.values().sum::<i64>() == f.count));
    assert_eq!(doc.fingerprint.split(':').count(), 5);
    assert_eq!(
        build(&conn, &repo).await.unwrap(),
        doc,
        "same index, same baseline"
    );

    let row = to_new_ast_baseline(&doc, 4).unwrap();
    assert_eq!(row.index_run_id, 4);
    assert_eq!(row.module_count, 2);
    assert_eq!(row.edge_count, 3);
    let back: AstBaseline = serde_json::from_str(&row.baseline_json).unwrap();
    assert_eq!(back, doc);
}

#[tokio::test]
async fn fingerprint_tracks_edges_and_files() {
    let (_dir, conn, repo) = fixture().await;
    let before = fingerprint(&conn, repo.id).await.unwrap();
    let again = fingerprint(&conn, repo.id).await.unwrap();
    assert_eq!(before, again);
    let fid = cg_db::files::list(&conn, repo.id).await.unwrap()[0].id;
    cg_db::symbols::replace_file_symbols(&conn, repo.id, fid, &[symbol("a::extra")])
        .await
        .unwrap();
    cg_db::files::upsert(
        &conn,
        repo.id,
        "crates/a/src/lib.rs",
        Some("rust"),
        "h2",
        2,
        31,
    )
    .await
    .unwrap();
    assert_ne!(fingerprint(&conn, repo.id).await.unwrap(), before);
}
