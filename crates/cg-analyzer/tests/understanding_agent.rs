//! Agent-mode understanding pipeline against a hand-rolled mock of the
//! opencoder control plane whose "agent" answers every task prompt through
//! the real tool gateway: registration (with a stale-baseline retry), one
//! session per document, per-document fallback, finalize semantics and the
//! staging-area lifecycle.

#[path = "understanding_agent/fixture.rs"]
mod fixture;
#[path = "understanding_agent/mod.rs"]
mod mock;

use cg_analyzer::opencode::OpencodeClient;
use cg_analyzer::understanding::{self, agent, tasks, validate, Mode};
use fixture::{
    assert_required_docs, config, doc_path, events, module_paths, run, spawn, BLOCK_REASON,
    FEATURE, GATEWAY, TOKEN,
};
use mock::sim::Behavior;
use mock::{Control, Files, AGENT, SKILL};
use serde_json::Value;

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

    // Finalize semantics: the agent mirrored the complete tree itself on the
    // last task, so the orchestrator's own re-finalize is a byte-identical
    // NOOP — and `DocResult` reports only that one (`noop`, no commit), even
    // though this run created the draft.
    mock.with(|c| {
        assert_eq!(c.finalizes.len(), 1, "agent finalizes exactly once");
        let agent_run = c.finalizes[0].as_ref().expect("agent finalize accepted");
        assert_eq!(agent_run["outcome"], "draft");
        assert!(agent_run["commit"].as_str().is_some_and(|s| !s.is_empty()));
    });
    assert_eq!(result.outcome, "noop");
    assert!(result.commit.is_none());
    assert_eq!(result.mode, Mode::Agent);
    assert_eq!(result.agent.as_deref(), Some("cg-repo-understanding"));
    assert!(result.warnings.is_empty(), "{:?}", result.warnings);
    assert_eq!(result.files, result.generated.len());

    // Registration: created once, every category uploaded once and skills
    // twice (409 on the stale baseline -> reload -> retry), one GET per PUT.
    let bundle = agent::bundle();
    let plain = |files: &[agent::ResourceFile]| -> Files {
        files
            .iter()
            .map(|f| (f.path.clone(), f.content.clone()))
            .collect()
    };
    mock.with(|c| {
        assert_eq!(c.creates, 1);
        assert_eq!(c.puts_for("prompts"), 1);
        assert_eq!(c.puts_for("skills"), 2);
        assert_eq!(c.puts_for("tools"), 1);
        assert_eq!(c.puts.len(), 4);
        assert_eq!(c.gets, 4);
        assert!(c.conflict_once.is_none(), "conflict injected once");
        let resources = c.agents.get(AGENT).expect("agent registered");
        assert_eq!(resources.prompts, plain(&bundle.prompts));
        assert_eq!(resources.skills, plain(&bundle.skills));
        assert_eq!(resources.tools, plain(&bundle.tools));
    });

    // Six sessions on the custom agent with the skill, each prompted once
    // and deleted.
    mock.with(|c| {
        assert_eq!(c.sessions.len(), 6);
        assert!(c.sessions.iter().all(|s| s.agent.as_deref() == Some(AGENT)));
        assert!(c.sessions.iter().all(|s| s.skill.as_deref() == Some(SKILL)));
        assert!(
            c.sessions.iter().all(|s| s.kind.is_none()),
            "no lane override"
        );
        assert_eq!(c.deletes, 6);
        assert_eq!(c.prompts.len(), 6);
        for (task, (session, prompt)) in tasks::TASKS.iter().zip(c.sessions.iter().zip(&c.prompts))
        {
            assert_eq!(session.title, format!("doc:{}", task.path));
            assert!(prompt.contains(&format!("TASK: {}\nPATH: {}\n", task.id, task.path)));
            assert!(prompt.contains(&format!("FEATURE: {FEATURE}\n")));
            assert!(prompt.contains(&format!("TOOLS: {GATEWAY}/api/tools\n")));
        }
        assert!(c.prompts[0].contains(&format!("TOKEN: {TOKEN}\n")));
        assert!(c.prompts[2].contains("## 模块清单\n- src → modules/src/index.md\n"));
    });

    // Documents: six required docs, the module page, its chain, the root index.
    assert_required_docs(&result.generated);
    assert!(result.generated.contains(&doc_path(&module_page)));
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

    // Progress: register, prepare, one per document, write; `done` never
    // decreases and ends at `total`.
    let events = events.lock().unwrap_or_else(|e| e.into_inner());
    let stages: Vec<&str> = events.iter().map(|e| e.stage).collect();
    assert_eq!(
        stages,
        [
            "register", "prepare", "generate", "generate", "generate", "generate", "generate",
            "generate", "write"
        ]
    );
    assert!(
        events.windows(2).all(|w| w[0].done <= w[1].done),
        "{events:?}"
    );
    let last = events.last().unwrap();
    assert_eq!((last.done, last.total), (9, 9));
}

#[tokio::test]
async fn second_run_registers_nothing_and_is_noop() {
    let fx = fixture::Fixture::new().await;
    let (mock, client) = spawn(&fx, Behavior::Write).await;
    let first = run(&fx, &client, &events()).await.unwrap();
    assert!(first.warnings.is_empty(), "{:?}", first.warnings);
    let before = mock.with(|c| (c.puts.len(), c.creates, c.gets));
    assert_eq!(before, (3, 1, 3), "first run: one PUT per category");

    let again = run(&fx, &client, &events()).await.unwrap();
    assert_eq!(again.outcome, "noop");
    assert!(again.commit.is_none());
    assert!(again.warnings.is_empty());
    assert_eq!(again.generated, first.generated);
    mock.with(|c| {
        // Every run still reads the three categories to see they are unchanged.
        assert_eq!(
            (c.puts.len(), c.creates, c.gets),
            (before.0, before.1, before.2 + 3)
        );
        assert_eq!(c.sessions.len(), 12);
        assert_eq!(c.deletes, 12);
        assert_eq!(c.finalizes.len(), 2);
        assert_eq!(
            c.finalizes[1].as_ref().unwrap()["outcome"],
            "noop",
            "agent-side finalize is a NOOP the second time"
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
        assert_eq!(c.sessions.len(), 6);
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
        assert_eq!(c.sessions.len(), 6);
        assert_eq!(c.deletes, 6);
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
