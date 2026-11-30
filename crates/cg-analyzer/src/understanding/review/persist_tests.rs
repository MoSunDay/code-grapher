//! Unit tests of `persist.rs`: fact mapping, edge planning, and the
//! insert + callee binding against an in-memory database.

use super::*;
use crate::understanding::baseline::{BaselineLimits, BaselineModule, BaselineStats};
use crate::understanding::review::report;
use cg_core::SymbolKind;

fn report(module: &str, edges: serde_json::Value) -> ModuleReport {
    let value = json!({
        "schema": "code-grapher/understanding/review-report/1",
        "module": module,
        "verdict": "confirmed",
        "dynamic_facts": [{
            "kind": "callback", "subject": "run", "object": "visit",
            "detail": "boxed", "confidence": 0.9, "evidence": "src/lib.rs:2"
        }],
        "edges": edges,
        "missing": []
    });
    // The path must be the one derived from the module (`review/<slug>.json`)
    let path = crate::understanding::tools::report::report_path(module).unwrap();
    report::parse(&path, &value.to_string()).unwrap()
}

fn symbol(id: i64, qual_path: &str) -> SymbolRow {
    SymbolRow {
        id,
        repo_id: 1,
        file_id: 1,
        kind: SymbolKind::Function,
        name: qual_path.rsplit("::").next().unwrap().to_string(),
        qual_path: qual_path.to_string(),
        start_line: 1,
        end_line: 1,
        parent_id: None,
        is_pub: true,
        file_path: None,
    }
}

fn edge(from: &str, to: &str, file: Option<&str>, line: Option<i64>) -> BaselineEdge {
    BaselineEdge {
        from: from.into(),
        from_file: file.map(str::to_string),
        to: to.into(),
        callee_name: to.strip_prefix("(external) ").unwrap_or(to).to_string(),
        kind: "callback".into(),
        source: "llm".into(),
        line,
        confidence: 0.8,
    }
}

fn baseline_doc(edges: Vec<BaselineEdge>) -> AstBaseline {
    let stats = BaselineStats {
        modules_total: 1,
        modules: 1,
        files: 1,
        loc: 2,
        symbols: 2,
        edges: 1,
        dynamic_edges: edges.len() as i64,
    };
    AstBaseline {
        schema: "code-grapher/understanding/ast-baseline/1".into(),
        repo_id: 7,
        repo: "demo".into(),
        fingerprint: "fp".into(),
        stats: stats.clone(),
        limits: BaselineLimits {
            modules: 50,
            flows: 50,
            dynamic_edges: 200,
            fact_rows: 5000,
        },
        modules: vec![BaselineModule {
            module: "src".into(),
            files: 1,
            loc: 2,
            symbols: 2,
            edges: 1,
            entry_points: 0,
            external_calls: 1,
            layers: vec![],
            flows: vec![],
            external: vec![],
            truncated: false,
            dynamic_edge_total: edges.len() as i64,
            dynamic_edges: edges,
        }],
        truncated: false,
    }
}

#[test]
fn baseline_facts_follow_the_dynamic_edges() {
    let doc = baseline_doc(vec![
        edge("run", "(external) visit", Some("src/lib.rs"), Some(7)),
        edge("run", "helper", Some("src/lib.rs"), None),
        edge("run", "late", None, None),
    ]);
    let facts = baseline_facts(&doc);
    let rows: Vec<(&str, &str, Option<&str>, &str)> = facts
        .iter()
        .map(|f| {
            (
                f.subject.as_str(),
                f.object.as_str(),
                f.evidence.as_deref(),
                f.detail.as_deref().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        rows,
        [
            (
                "run",
                "(external) visit",
                Some("src/lib.rs:7"),
                "callee_name=visit; source=llm"
            ),
            (
                "run",
                "helper",
                Some("src/lib.rs"),
                "callee_name=helper; source=llm"
            ),
            ("run", "late", None, "callee_name=late; source=llm"),
        ]
    );
    assert!(facts
        .iter()
        .all(|f| f.module.as_deref() == Some("src") && f.confidence == 0.8));
    assert!(facts[0].kind == "callback");
    assert!(baseline_facts(&baseline_doc(vec![])).is_empty());
}

#[test]
fn plan_edges_keeps_only_evidenced_edges_with_known_callers() {
    let index = SymbolIndex::of(&[symbol(1, "run"), symbol(2, "helper")]);
    assert_eq!(index.get("run"), Some(1));
    assert_eq!(index.get("helper"), Some(2));
    assert_eq!(index.get("ghost"), None);
    assert_eq!(index.len(), 2);
    let r = report(
        "src",
        json!([
            { "from": "run", "to": "helper", "kind": "direct_fn", "confidence": 0.9,
              "evidence": "src/lib.rs:2", "line": 2 },
            { "from": "run", "to": "ghost", "kind": "direct_fn", "confidence": 0.5 },
            { "from": "nobody", "to": "helper", "kind": "callback", "confidence": 0.5,
              "evidence": "src/lib.rs:3" },
            { "from": "run", "to": " Config ", "kind": "fn_ptr", "confidence": 0.5, "evidence": " " }
        ]),
    );
    let (planned, skipped) = plan_edges(std::slice::from_ref(&r), &index);
    assert_eq!(planned.len(), 1);
    assert_eq!(
        (planned[0].caller_id, planned[0].edge.callee_name.as_str()),
        (1, "helper")
    );
    let e = new_edge(&planned[0]);
    assert_eq!(
        (e.kind, e.source, e.line.as_ref(), e.task_id.is_none()),
        (EdgeKind::DirectFn, EdgeSource::Review, None, true)
    );
    assert_eq!(e.evidence.as_deref(), Some("src/lib.rs:2 (run)"));
    assert_eq!(
        skipped,
        vec![SkippedEdges {
            path: "review/src.json".into(),
            without_evidence: 2,
            unknown_caller: 1,
        }]
    );
    assert_eq!(skipped[0].total(), 3);
    assert_eq!(
        skipped_note(&skipped[0]),
        "review/src.json: 3 completion edge(s) not added (2 without evidence, 1 with an unknown caller)"
    );
    // A fully usable report produces no skipped entry.
    let clean = report(
        "src",
        json!([{ "from": "run", "to": "helper", "kind": "direct_fn", "confidence": 0.9,
                 "evidence": "src/lib.rs:2" }]),
    );
    assert_eq!(plan_edges(&[clean], &index).1, Vec::new());
    assert!(plan_edges(&[], &index).0.is_empty());
    let facts = facts(std::slice::from_ref(&r));
    assert_eq!(facts.len(), 1);
    assert_eq!(
        (facts[0].module.as_deref(), facts[0].kind.as_str()),
        (Some("src"), "callback")
    );
    assert_eq!(facts[0].detail.as_deref(), Some("boxed"));
}

#[tokio::test]
async fn apply_edges_inserts_and_binds_without_touching_ast_rows() {
    let dir = tempfile::tempdir().unwrap();
    let db = cg_db::open_local(&dir.path().join("t.db")).await.unwrap();
    cg_db::migrate(&db).await.unwrap();
    let repo = cg_db::repos::upsert(&db, "/demo", "demo", Some("github.com/demo/repo"))
        .await
        .unwrap();
    let file = cg_db::files::upsert(&db, repo.id, "src/lib.rs", Some("rust"), "h", 1, 2)
        .await
        .unwrap();
    let sym = |name: &str| cg_core::ParsedSymbol {
        kind: SymbolKind::Function,
        name: name.into(),
        qual_path: name.into(),
        start_line: 1,
        end_line: 1,
        parent_qual: None,
        is_pub: true,
    };
    let ids =
        cg_db::symbols::replace_file_symbols(&db, repo.id, file, &[sym("run"), sym("helper")])
            .await
            .unwrap();
    cg_db::edges::insert(
        &db,
        repo.id,
        &[NewEdge {
            caller_id: ids["run"],
            callee_name: "helper".into(),
            kind: EdgeKind::DirectFn,
            source: EdgeSource::Ast,
            confidence: 1.0,
            evidence: None,
            task_id: None,
            line: Some(2),
        }],
    )
    .await
    .unwrap();

    let r = report(
        "src",
        json!([{ "from": "run", "to": "helper", "kind": "direct_fn", "confidence": 0.9,
                 "evidence": "src/lib.rs:2", "line": 2 }]),
    );
    let index = SymbolIndex::of(
        &cg_db::symbols::list_functions(&db, repo.id, 10, 0)
            .await
            .unwrap(),
    );
    let (planned, _) = plan_edges(&[r], &index);
    assert_eq!(apply_edges(&db, repo.id, &planned).await.unwrap(), (1, 1));
    // Idempotent: the same plan again upserts the row and binds nothing new.
    assert_eq!(apply_edges(&db, repo.id, &planned).await.unwrap(), (1, 0));
    assert_eq!(apply_edges(&db, repo.id, &[]).await.unwrap(), (0, 0));

    let edges = cg_db::edges::list_repo(&db, repo.id, 10).await.unwrap();
    assert_eq!(
        edges.len(),
        2,
        "one AST row, one review row (same callee name)"
    );
    let review = edges
        .iter()
        .find(|e| e.source == EdgeSource::Review)
        .unwrap();
    assert_eq!(
        (
            review.callee_id,
            review.line.as_ref(),
            review.callee_name.as_str()
        ),
        (Some(ids["helper"]), None, "helper")
    );
    // The AST row shares caller + callee name + kind and keeps its binding.
    let ast = edges.iter().find(|e| e.source == EdgeSource::Ast).unwrap();
    assert_eq!((ast.callee_id, ast.line), (None, Some(2)));
}
