//! The review stage of an agent-mode run: the `cg-repo-review` session and
//! its token, what the `complete` stage persists (dynamic facts, completion
//! edge, review documents, `repo_reviews` row, regenerated `chain.json`),
//! the placeholder of a failed review, the mandatory review token and the
//! cap-0 run that skips the stage altogether.

use crate::fixture::{
    self, config, edges, events, run, run_with, spawn_with, REVIEW_BLOCK_REASON, REVIEW_TOKEN,
    TOKEN,
};
use crate::mock::review_sim::ReviewBehavior;
use crate::mock::sim::Behavior;
use crate::mock::{AGENT, AGENT_REVIEW, SKILL_REVIEW};
use cg_analyzer::understanding::ToolEndpoint;
use cg_core::{EdgeKind, EdgeSource};
use serde_json::{json, Value};

/// Report of the one reviewed module (`src`).
const REPORT: &str = "review/src.json";
const FACT: &str = "review";
const REVIEW_SCHEMA: &str = "code-grapher/understanding/review/1";

async fn review_row(fx: &fixture::Fixture) -> cg_core::ReviewRow {
    cg_db::reviews::review(&fx.db, fx.repo.id)
        .await
        .unwrap()
        .expect("one repo_reviews row")
}

async fn review_facts(fx: &fixture::Fixture) -> Vec<cg_core::DynamicFactRow> {
    cg_db::reviews::list_dynamic_facts(&fx.db, fx.repo.id, FACT)
        .await
        .unwrap()
}

fn json_of(text: &str) -> Value {
    serde_json::from_str(text).unwrap()
}

#[tokio::test]
async fn review_session_persists_facts_edges_documents_and_row() {
    let fx = fixture::Fixture::new().await;
    let (mock, client) = spawn_with(&fx, Behavior::Write, ReviewBehavior::Write).await;
    let result = run(&fx, &client, &events()).await.unwrap();
    assert_eq!(result.reviewed, 1);
    assert!(
        result.review_warnings.is_empty(),
        "{:?}",
        result.review_warnings
    );

    // One review session on the reviewer agent — titled after the module,
    // its skill attached — prompted once with the review token and only
    // with it; the document sessions saw the production token only.
    mock.with(|c| {
        let reviews = c.sessions_of(AGENT_REVIEW);
        assert_eq!(reviews.len(), 1);
        assert_eq!(
            (reviews[0].id.as_str(), reviews[0].title.as_str()),
            ("s7", "review:src")
        );
        assert_eq!(reviews[0].skill.as_deref(), Some(SKILL_REVIEW));
        assert_eq!(reviews[0].token.as_deref(), Some(REVIEW_TOKEN));
        let prompt = &c.prompts[6];
        assert!(prompt.contains(&format!("TOKEN: {REVIEW_TOKEN}\n")));
        assert!(
            !prompt.contains(TOKEN),
            "the production token never reaches the reviewer"
        );
        assert!(prompt.contains("TASK: review\nPATH: review/src.json\n"));
        assert!(prompt.contains("MODULE: src\n"));
        assert!(prompt.contains(&format!("FEATURE: {}\n", fixture::FEATURE)));
        assert!(
            prompt.contains("## 待评审文档\n- modules/src/index.md\n- modules/src/chain.json\n")
        );
        assert!(prompt.contains("## 基线摘要\n"));
        let docs = c.sessions_of(AGENT);
        assert_eq!(docs.len(), 6);
        assert!(docs.iter().all(|s| s.token.as_deref() == Some(TOKEN)));
    });

    // Review documents on the draft: the report itself, the index table and
    // the byte-stable summary (no timestamps, no session ids).
    let report = json_of(&fx.blob(REPORT));
    assert_eq!(
        report["schema"],
        "code-grapher/understanding/review-report/1"
    );
    assert_eq!(report["verdict"], "confirmed");
    let index = fx.blob("review/index.md");
    // The relation column counts the report's `verdicts[]` (c/i/u): the
    // simulated reviewer writes none, so 0/0/0.
    assert!(
        index.contains("| `src` | [src.json](src.json) | confirmed | 0/0/0 | 1 | 1 | — |"),
        "{index}"
    );
    assert!(
        index.contains("| 模块 | 报告 | 结论 | 关系 (c/i/u) | 动态事实 | 补全边 | 缺失 |"),
        "{index}"
    );
    assert!(
        index.contains(
            "共 1 个模块：confirmed 1 · incorrect 0 · unverified 0；\
关系结论 confirmed 0 · incorrect 0 · unverified 0。动态事实 1 · 补全边 1。"
        ),
        "{index}"
    );
    assert!(
        !index.lines().any(|l| l.starts_with("- [")),
        "a table, no object rows"
    );
    let summary = json_of(&fx.blob("review.json"));
    assert_eq!(summary["schema"], REVIEW_SCHEMA);
    assert_eq!(
        summary["counts"],
        json!({
            "modules": 1, "confirmed": 1, "incorrect": 0, "unverified": 0,
            "relations": {"confirmed": 0, "incorrect": 0, "unverified": 0},
            "dynamic_facts": 1, "edges": 1
        })
    );
    assert_eq!(
        summary["modules"][0]["relations"],
        json!({"confirmed": 0, "incorrect": 0, "unverified": 0})
    );
    assert_eq!(summary["modules"][0]["module"], "src");
    assert_eq!(summary["modules"][0]["report"], REPORT);

    // Graph: the dynamic fact (source `review`) and the completion edge,
    // bound to the unique function `helper`; the parser edge is untouched.
    let facts = review_facts(&fx).await;
    assert_eq!(facts.len(), 1);
    assert_eq!(
        (
            facts[0].kind.as_str(),
            facts[0].subject.as_str(),
            facts[0].object.as_str()
        ),
        ("callback", "run", "helper")
    );
    assert_eq!(facts[0].evidence.as_deref(), Some("src/lib.rs:2"));
    assert_eq!(facts[0].module.as_deref(), Some("src"));
    let rows = edges(&fx).await;
    assert_eq!(rows.len(), 2, "{rows:?}");
    let (parser, completion) = (&rows[0], &rows[1]);
    assert_eq!(
        (parser.source, parser.callee_name.as_str(), parser.callee_id),
        (EdgeSource::Ast, "Config", None)
    );
    assert_eq!(
        (
            completion.source,
            completion.kind,
            completion.callee_name.as_str()
        ),
        (EdgeSource::Review, EdgeKind::DirectFn, "helper")
    );
    assert!(
        completion.callee_id.is_some(),
        "callee bound by the targeted update"
    );
    assert_eq!(completion.evidence.as_deref(), Some("src/lib.rs:2 (run)"));
    assert_eq!(completion.line, None);

    // The `ast` stage persisted the snapshot before anything was reviewed
    // (no index run recorded yet -> 0; the fixture edge is a plain AST
    // direct_fn, so the baseline has no dynamic fact).
    let baseline = cg_db::baseline::ast_baseline(&fx.db, fx.repo.id)
        .await
        .unwrap()
        .expect("baseline row");
    assert_eq!((baseline.module_count, baseline.index_run_id), (1, 0));
    assert!(
        cg_db::reviews::list_dynamic_facts(&fx.db, fx.repo.id, "ast")
            .await
            .unwrap()
            .is_empty()
    );

    // `chain.json` regenerated: the review edge shows up in `flows`.
    let chain = json_of(&fx.blob("modules/src/chain.json"));
    let flow = chain["flows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["from"] == "run" && f["to"] == "helper")
        .expect("review edge in the module chain");
    assert_eq!(flow["sources"], json!({ "review": 1 }));

    // The single `repo_reviews` row names the session per module.
    let row = review_row(&fx).await;
    assert_eq!(
        (
            row.modules_reviewed,
            row.confirmed,
            row.incorrect,
            row.unverified
        ),
        (1, 1, 0, 0)
    );
    assert_eq!((row.dynamic_facts, row.edges_added), (1, 1));
    assert_eq!(row.session, "src=s7");
    assert_eq!(row.report_json, fx.blob("review.json"));
}

#[tokio::test]
async fn second_run_replaces_the_facts_and_upserts_the_edges() {
    let fx = fixture::Fixture::new().await;
    let (_mock, client) = spawn_with(&fx, Behavior::Write, ReviewBehavior::Write).await;
    run(&fx, &client, &events()).await.unwrap();
    let (first_facts, first_edges) = (review_facts(&fx).await, edges(&fx).await);
    let (first_json, first_row) = (fx.blob("review.json"), review_row(&fx).await);

    let again = run(&fx, &client, &events()).await.unwrap();
    assert_eq!(again.reviewed, 1);
    let facts = review_facts(&fx).await;
    assert_eq!(facts.len(), 1);
    assert_ne!(
        facts[0].id, first_facts[0].id,
        "facts are replaced wholesale"
    );
    assert_eq!(
        (
            facts[0].kind.clone(),
            facts[0].subject.clone(),
            facts[0].evidence.clone()
        ),
        (
            first_facts[0].kind.clone(),
            first_facts[0].subject.clone(),
            first_facts[0].evidence.clone()
        )
    );
    let rows = edges(&fx).await;
    assert_eq!(
        rows.len(),
        2,
        "upsert on caller + callee name + kind + source"
    );
    assert_eq!(rows[1].id, first_edges[1].id);
    assert!(rows[1].callee_id.is_some(), "binding kept");
    assert_eq!(fx.blob("review.json"), first_json, "byte-stable summary");
    let row = review_row(&fx).await;
    assert_eq!(row.id, first_row.id, "one row per repository");
    assert_eq!(row.session, "src=s14", "the sessions of the latest run");
}

#[tokio::test]
async fn failed_reviews_leave_an_unverified_placeholder() {
    let cases = [
        (
            ReviewBehavior::Blocked,
            format!("blocked: {REVIEW_BLOCK_REASON}"),
        ),
        (
            ReviewBehavior::Missing,
            format!("reported DONE but {REPORT} is not staged"),
        ),
    ];
    for (behavior, reason) in cases {
        let fx = fixture::Fixture::new().await;
        let (mock, client) = spawn_with(&fx, Behavior::Write, behavior).await;
        let result = run(&fx, &client, &events()).await.unwrap();
        assert_eq!(result.outcome, "draft");
        assert_eq!(result.reviewed, 1, "the placeholder counts as a report");
        assert_eq!(result.review_warnings, vec![format!("{REPORT}: {reason}")]);
        assert!(result.warnings.is_empty(), "documents are not affected");

        let report = json_of(&fx.blob(REPORT));
        assert_eq!(report["verdict"], "unverified");
        assert_eq!(report["missing"], json!([reason]));
        assert!(report["dynamic_facts"].as_array().unwrap().is_empty());
        assert!(report["edges"].as_array().unwrap().is_empty());
        let index = fx.blob("review/index.md");
        assert!(
            index.contains("| `src` | [src.json](src.json) | unverified | 0/0/0 | 0 | 0 | 1："),
            "{index}"
        );
        assert!(
            index.contains(
                "共 1 个模块：confirmed 0 · incorrect 0 · unverified 1；\
关系结论 confirmed 0 · incorrect 0 · unverified 0。动态事实 0 · 补全边 0。"
            ),
            "{index}"
        );
        let summary = json_of(&fx.blob("review.json"));
        assert_eq!(summary["counts"]["unverified"], 1);
        let row = review_row(&fx).await;
        assert_eq!(
            (row.unverified, row.dynamic_facts, row.edges_added),
            (1, 0, 0)
        );
        assert!(review_facts(&fx).await.is_empty());
        assert_eq!(edges(&fx).await.len(), 1, "nothing but the parser edge");
        let chain = json_of(&fx.blob("modules/src/chain.json"));
        assert!(chain["flows"]
            .as_array()
            .unwrap()
            .iter()
            .all(|f| f["sources"]["review"].is_null()));
        mock.with(|c| assert_eq!(c.sessions_of(AGENT_REVIEW).len(), 1));
    }
}

#[tokio::test]
async fn missing_review_token_is_rejected_before_any_session() {
    let fx = fixture::Fixture::new().await;
    let (mock, client) = spawn_with(&fx, Behavior::Write, ReviewBehavior::Write).await;
    for token in [None, Some("   ".to_string())] {
        let endpoint = ToolEndpoint {
            base_url: fixture::GATEWAY.to_string(),
            session: fixture::SESSION.to_string(),
            token: TOKEN.to_string(),
            review_token: token,
        };
        let events = events();
        let err = run_with(&fx, &client, &events, &config(), &endpoint)
            .await
            .unwrap_err();
        assert!(err.to_string().contains("review token"), "{err:#}");
        assert!(
            events.lock().unwrap_or_else(|e| e.into_inner()).is_empty(),
            "rejected before the first progress event"
        );
    }
    mock.with(|c| {
        assert!(c.agents.is_empty() && c.sessions.is_empty() && c.puts.is_empty());
    });
    assert!(
        cg_db::baseline::ast_baseline(&fx.db, fx.repo.id)
            .await
            .unwrap()
            .is_none(),
        "the ast stage never ran"
    );
    assert!(!fx.staging().exists());
}

#[tokio::test]
async fn cap_zero_skips_the_review_sessions() {
    let fx = fixture::Fixture::new().await;
    let (mock, client) = spawn_with(&fx, Behavior::Write, ReviewBehavior::Write).await;
    let mut cfg = config();
    cfg.review_cap = 0;
    let events = events();
    let result = run_with(&fx, &client, &events, &cfg, &fixture::endpoint())
        .await
        .unwrap();
    assert_eq!(result.reviewed, 0);
    assert!(result.review_warnings.is_empty());
    let tree = fx.tree();
    assert!(tree.iter().all(|p| !p.contains("/review")), "{tree:?}");
    assert!(cg_db::reviews::review(&fx.db, fx.repo.id)
        .await
        .unwrap()
        .is_none());
    assert!(review_facts(&fx).await.is_empty());
    // The `ast` stage still runs: the baseline is persisted regardless.
    assert!(cg_db::baseline::ast_baseline(&fx.db, fx.repo.id)
        .await
        .unwrap()
        .is_some());
    mock.with(|c| {
        assert_eq!(c.sessions_of(AGENT_REVIEW).len(), 0);
        assert_eq!((c.sessions.len(), c.deletes), (6, 6));
    });
    // Without review documents the document agent's own finalize already
    // mirrored the whole tree: the orchestrator's finalize is a NOOP again.
    assert_eq!(result.outcome, "noop");
    assert!(result.commit.is_none());
    let events = events.lock().unwrap_or_else(|e| e.into_inner());
    crate::assert_progress(&events, 0);
}
