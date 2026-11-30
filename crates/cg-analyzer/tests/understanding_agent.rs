//! Agent-mode understanding pipeline against a hand-rolled mock of the
//! opencoder control plane whose "agents" answer every prompt through the
//! real tool gateway: registration of both agents (with a stale-baseline
//! retry), one session per document and per reviewed module, per-document
//! fallback, finalize semantics, stage progress and the staging-area
//! lifecycle. The review stage itself is covered in `review_tests.rs`.

#[path = "understanding_agent/fixture.rs"]
mod fixture;
#[path = "understanding_agent/mod.rs"]
mod mock;
#[path = "understanding_agent/review_tests.rs"]
mod review_tests;

use cg_analyzer::opencode::OpencodeClient;
use cg_analyzer::understanding::{self, agent, review, tasks, validate, DocProgress, Mode};
use fixture::{
    assert_required_docs, config, doc_path, events, module_paths, run, spawn, BLOCK_REASON,
    FEATURE, GATEWAY, TOKEN,
};
use mock::sim::Behavior;
use mock::{Control, Files, AGENT, AGENT_REVIEW, SKILL, SKILL_REVIEW};
use serde_json::Value;

/// `(stage, done)` of every progress event of a run reviewing `reviewed`
/// modules (0 drops the `review` and `complete` stages altogether).
fn expected_stages(reviewed: usize) -> Vec<(&'static str, usize)> {
    let mut stages = vec![("ast", 0), ("register", 1), ("prepare", 2)];
    for i in 0..tasks::TASKS.len() {
        stages.push(("generate", 3 + i));
    }
    for j in 0..reviewed {
        stages.push(("review", review::DONE_BEFORE_REVIEW + j));
    }
    if reviewed > 0 {
        stages.push(("complete", review::DONE_BEFORE_REVIEW + reviewed));
    }
    stages.push(("write", review::total(reviewed)));
    stages
}

/// Every event carries the run's total, `done` follows the stage order and
/// ends at `total`.
fn assert_progress(events: &[DocProgress], reviewed: usize) {
    let total = review::total(reviewed);
    let got: Vec<(&str, usize)> = events.iter().map(|e| (e.stage, e.done)).collect();
    assert_eq!(got, expected_stages(reviewed), "{events:?}");
    assert!(events.iter().all(|e| e.total == total), "{events:?}");
    assert_eq!(events.last().map(|e| e.done), Some(total));
}

/// Plain `(path, content)` rows of a bundle category.
fn plain(files: &[agent::ResourceFile]) -> Files {
    files
        .iter()
        .map(|f| (f.path.clone(), f.content.clone()))
        .collect()
}

#[tokio::test]
async fn agent_mode_registers_then_generates() {
    let fx = fixture::Fixture::new().await;
    let (chain_json, module_page) = module_paths(&fx).await;
    assert_eq!(
        (chain_json.as_str(), module_page.as_str()),
        ("modules/src/chain.json", "modules/src/index.md")
    );

    let mut control = Control::new(fx.sim_env(), Behavior::Write);
    control.conflict_once = Some("skills".into());
    let mock = mock::spawn_mock(control).await;
    let client = OpencodeClient::new(mock.base_url(), None);
    let events = events();
    let result = run(&fx, &client, &events).await.unwrap();

    // Finalize semantics: the document agent mirrored the complete document
    // tree itself on the last task, but the review documents are staged
    // afterwards, so the orchestrator's own finalize adds them in a second
    // commit — outcome `draft`, never `noop`, on the run that reviewed.
    mock.with(|c| {
        assert_eq!(
            c.finalizes.len(),
            1,
            "the agent finalizes exactly once, before the review"
        );
        let agent_run = c.finalizes[0].as_ref().expect("agent finalize accepted");
        assert_eq!(agent_run["outcome"], "draft");
        assert!(agent_run["commit"].as_str().is_some_and(|s| !s.is_empty()));
    });
    assert_eq!(result.outcome, "draft");
    assert!(result.commit.is_some());
    assert_eq!(result.mode, Mode::Agent);
    assert_eq!(result.agent.as_deref(), Some(AGENT));
    assert!(result.warnings.is_empty(), "{:?}", result.warnings);
    assert!(
        result.review_warnings.is_empty(),
        "{:?}",
        result.review_warnings
    );
    assert_eq!(result.reviewed, 1);
    assert_eq!(result.files, result.generated.len());

    // Registration: both agents created once, every category uploaded once
    // and the document agent's skills twice (409 on the stale baseline ->
    // reload -> retry), one GET per PUT.
    let bundle = agent::bundle();
    let reviewer = agent::bundle::of(&agent::review::spec());
    mock.with(|c| {
        assert_eq!(c.creates, 2);
        assert_eq!(c.puts_of(AGENT), 4);
        assert_eq!(c.puts_of(AGENT_REVIEW), 3);
        assert_eq!(c.puts_for("skills"), 3);
        assert_eq!(c.puts.len(), 7);
        assert_eq!(c.gets, 7);
        assert!(c.conflict_once.is_none(), "conflict injected once");
        let resources = c.agents.get(AGENT).expect("agent registered");
        assert_eq!(resources.prompts, plain(&bundle.prompts));
        assert_eq!(resources.skills, plain(&bundle.skills));
        assert_eq!(resources.tools, plain(&bundle.tools));
        let resources = c.agents.get(AGENT_REVIEW).expect("reviewer registered");
        assert_eq!(resources.prompts, plain(&reviewer.prompts));
        assert_eq!(resources.skills, plain(&reviewer.skills));
        assert_eq!(resources.tools, plain(&reviewer.tools));
    });

    // Six document sessions on the document agent with its skill, each
    // prompted once with the production token, then one review session on
    // the reviewer with the review token; all deleted.
    mock.with(|c| {
        let docs = c.sessions_of(AGENT);
        assert_eq!(docs.len(), 6);
        assert!(docs.iter().all(|s| s.skill.as_deref() == Some(SKILL)));
        assert!(docs.iter().all(|s| s.kind.is_none()), "no lane override");
        assert_eq!(c.deletes, 7);
        assert_eq!(c.prompts.len(), 7);
        for (task, (session, prompt)) in tasks::TASKS.iter().zip(docs.iter().zip(&c.prompts)) {
            assert_eq!(session.title, format!("doc:{}", task.path));
            assert_eq!(session.task.as_deref(), Some(task.id));
            assert_eq!(session.token.as_deref(), Some(TOKEN));
            assert!(prompt.contains(&format!("TASK: {}\nPATH: {}\n", task.id, task.path)));
            assert!(prompt.contains(&format!("FEATURE: {FEATURE}\n")));
            assert!(prompt.contains(&format!("TOOLS: {GATEWAY}/api/tools\n")));
        }
        assert!(c.prompts[2].contains("## 模块清单\n- src → modules/src/index.md\n"));
        let reviews = c.sessions_of(AGENT_REVIEW);
        assert_eq!(reviews.len(), 1);
        assert_eq!(reviews[0].title, "review:src");
        assert_eq!(reviews[0].skill.as_deref(), Some(SKILL_REVIEW));
        assert_eq!(reviews[0].task.as_deref(), Some("review"));
        assert_eq!(reviews[0].token.as_deref(), Some(fixture::REVIEW_TOKEN));
    });

    // Documents: six required docs, the module page, its chain, the root
    // index and the three review documents.
    assert_required_docs(&result.generated);
    assert!(result.generated.contains(&doc_path(&module_page)));
    for rel in ["review/src.json", "review/index.md", "review.json"] {
        assert!(
            result.generated.contains(&doc_path(rel)),
            "{rel}: {:?}",
            result.generated
        );
    }
    let tree = fx.tree();
    assert_required_docs(&tree);
    for rel in [&module_page, &chain_json, &"index.md".to_string()] {
        assert!(tree.contains(&doc_path(rel)), "{rel} missing: {tree:?}");
    }
    let chain: Value = serde_json::from_str(&fx.blob(&chain_json)).unwrap();
    assert_eq!(chain["schema"], "code-grapher/understanding/chain/1");
    assert!(fx.blob("overview.md").contains("模拟 agent"));
    assert!(!fx.blob("overview.md").contains("占位摘要"));
    assert!(!fx.staging().exists(), "staging removed after mirroring");

    // Progress: ast, register, prepare, one per document, review, complete,
    // write; `done` ends at `total`.
    let events = events.lock().unwrap_or_else(|e| e.into_inner());
    assert_progress(&events, 1);
}

#[tokio::test]
async fn second_run_registers_nothing_and_reviews_again() {
    let fx = fixture::Fixture::new().await;
    let (mock, client) = spawn(&fx, Behavior::Write).await;
    let first = run(&fx, &client, &events()).await.unwrap();
    assert!(first.warnings.is_empty() && first.review_warnings.is_empty());
    let before = mock.with(|c| (c.puts.len(), c.creates, c.gets));
    let chain_before = fx.blob("modules/src/chain.json");

    let again = run(&fx, &client, &events()).await.unwrap();
    // The document agent's finalize mirrors a tree without the review files
    // (they are staged later), so the draft changes on every run — unlike
    // the document-only pipeline, an agent-mode run with a review is never a
    // NOOP. Content stays byte-stable.
    assert_eq!(again.outcome, "draft");
    assert!(again.commit.is_some());
    assert!(
        again.review_warnings.is_empty(),
        "{:?}",
        again.review_warnings
    );
    assert_eq!(again.reviewed, 1);
    assert_eq!(again.generated, first.generated);
    assert_eq!(fx.blob("modules/src/chain.json"), chain_before);
    mock.with(|c| {
        // Every run still reads the three categories of both agents to see
        // they are unchanged; nothing is re-uploaded or re-created.
        assert_eq!(
            (c.puts.len(), c.creates, c.gets),
            (before.0, before.1, before.2 + 6)
        );
        assert_eq!(c.sessions.len(), 14);
        assert_eq!(c.deletes, 14);
        assert_eq!(c.finalizes.len(), 2);
        assert_eq!(
            c.finalizes[1].as_ref().unwrap()["outcome"],
            "draft",
            "the agent-side finalize drops the review files of the previous run"
        );
    });
}

#[tokio::test]
async fn partial_agent_output_falls_back_per_document() {
    let fx = fixture::Fixture::new().await;
    let (mock, client) = spawn(&fx, Behavior::Partial).await;
    let result = run(&fx, &client, &events()).await.unwrap();
    assert_eq!(result.outcome, "draft");
    assert!(result.commit.is_some());
    assert_eq!(result.warnings.len(), 2, "{:?}", result.warnings);
    let mentions = |doc: &str, detail: &str| {
        result
            .warnings
            .iter()
            .any(|w| w.starts_with(&format!("{doc}: agent fallback (")) && w.contains(detail))
    };
    assert!(mentions("symbols.md", "not staged"));
    assert!(mentions("glossary.md", "缺少领域信息"));
    // Fallback documents do not stop the review.
    assert_eq!(result.reviewed, 1);
    assert!(
        result.review_warnings.is_empty(),
        "{:?}",
        result.review_warnings
    );

    let tree = fx.tree();
    assert_required_docs(&tree);
    assert!(
        tree.contains(&doc_path("index.md")),
        "orchestrator filled the root index"
    );
    assert!(fx.blob("overview.md").contains("模拟 agent"));
    for rel in ["symbols.md", "glossary.md"] {
        assert!(fx.blob(rel).contains("占位摘要"), "{rel}");
    }
    mock.with(|c| {
        assert!(c.finalizes.is_empty(), "the partial agent never finalizes");
        assert_eq!(c.sessions_of(AGENT).len(), 6);
        assert_eq!(c.sessions_of(AGENT_REVIEW).len(), 1);
    });
}

#[tokio::test]
async fn all_blocked_still_produces_fallback_tree() {
    let fx = fixture::Fixture::new().await;
    let (mock, client) = spawn(&fx, Behavior::BlockAll).await;
    let result = run(&fx, &client, &events()).await.unwrap();
    assert_eq!(result.outcome, "draft");
    assert!(result.commit.is_some());
    assert_eq!(
        result.warnings.len(),
        tasks::TASKS.len(),
        "{:?}",
        result.warnings
    );
    for (task, warning) in tasks::TASKS.iter().zip(&result.warnings) {
        assert_eq!(
            warning,
            &format!("{}: agent fallback (blocked: {BLOCK_REASON})", task.path)
        );
    }
    let tree = fx.tree();
    assert_required_docs(&tree);
    for rel in validate::REQUIRED_DOCS {
        assert!(fx.blob(rel).contains("占位摘要"), "{rel}");
    }
    assert!(!fx.staging().exists());
    mock.with(|c| {
        assert_eq!(c.sessions.len(), 7);
        assert_eq!(c.deletes, 7);
    });
}

#[tokio::test]
async fn agent_mode_without_endpoint_is_rejected() {
    let fx = fixture::Fixture::new().await;
    let (mock, client) = spawn(&fx, Behavior::Write).await;
    let err = understanding::generate(
        &fx.db,
        &fx.repo,
        &fx.feature_root,
        &client,
        &config(),
        None,
        |_| {},
    )
    .await
    .unwrap_err();
    assert!(err.to_string().contains("tool gateway"), "{err:#}");
    mock.with(|c| {
        assert!(c.agents.is_empty() && c.sessions.is_empty() && c.puts.is_empty());
    });
    assert!(!fx.staging().exists());
}

#[tokio::test]
async fn staging_dir_is_removed_after_a_successful_run() {
    let fx = fixture::Fixture::new().await;
    let (_mock, client) = spawn(&fx, Behavior::Write).await;
    let staging = fx.staging();
    assert_eq!(
        staging,
        fx.feature_root
            .join("staging")
            .join(fx.repo_id())
            .join(fixture::SESSION)
    );
    assert!(!staging.exists(), "nothing before the run");
    let result = run(&fx, &client, &events()).await.unwrap();
    assert!(
        !result.generated.is_empty(),
        "documents were staged and mirrored"
    );
    assert!(!staging.exists(), "session staging removed after mirroring");
}
