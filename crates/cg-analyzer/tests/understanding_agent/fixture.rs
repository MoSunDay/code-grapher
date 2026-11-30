//! Shared scaffolding of the agent-mode scenarios: the temp checkout + DB
//! fixture, the tool-gateway material of the simulated agents, and the
//! `generate` call with its progress sink.

use cg_analyzer::opencode::OpencodeClient;
use cg_analyzer::understanding::tools::{self, graph, ToolRole, ToolScope};
use cg_analyzer::understanding::{self, validate, DocConfig, DocProgress, Mode, ToolEndpoint};
use cg_core::{EdgeKind, EdgeSource, NewEdge, ParsedSymbol, Repo, SymbolKind};
use libsql::Connection;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::mock::review_sim::ReviewBehavior;
use crate::mock::sim::{Behavior, SimEnv};
use crate::mock::{Control, Mock};

/// MR / branch name used by every scenario.
pub const FEATURE: &str = "代理理解";
/// Session id bound into both tokens; it also names the staging directory.
pub const SESSION: &str = "sess-1";
/// Production-role token of the simulated document agent.
pub const TOKEN: &str = "tok-agent-test";
/// Review-role token of the same session (carried by the review prompts only).
pub const REVIEW_TOKEN: &str = "tok-review-test";
/// Closing line of the simulated reviewer in [`ReviewBehavior::Blocked`].
pub use crate::mock::review_sim::REVIEW_BLOCK_REASON;
/// cg-server URL placed in the task prompts; the simulated agent calls the
/// tools in process, so nothing listens here.
pub const GATEWAY: &str = "http://127.0.0.1:7800";
/// Closing line of the simulated agent in [`Behavior::BlockAll`].
pub const BLOCK_REASON: &str = "模拟 agent 被配置为拒绝所有任务";

pub type Events = Arc<Mutex<Vec<DocProgress>>>;

/// Temp repo checkout, local DB with three symbols (`Config`, `run`,
/// `helper`) and one AST edge `run -> Config` (unresolved, line 2), empty
/// feature root.
pub struct Fixture {
    /// Kept for its `Drop`: the checkout, DB and feature root live inside.
    #[allow(dead_code)]
    dir: tempfile::TempDir,
    pub db: Connection,
    pub repo: Repo,
    pub feature_root: PathBuf,
}

impl Fixture {
    pub async fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("repo");
        std::fs::create_dir_all(src.join("src")).unwrap();
        std::fs::write(
            src.join("README.md"),
            "# demo\n\nA demo repository used by the agent-mode understanding test.\n",
        )
        .unwrap();
        std::fs::write(
            src.join("src/lib.rs"),
            "pub struct Config;\npub fn run() {}\n",
        )
        .unwrap();
        let db = cg_db::open_local(&dir.path().join("test.db"))
            .await
            .unwrap();
        cg_db::migrate(&db).await.unwrap();
        let repo = cg_db::repos::upsert(
            &db,
            src.to_str().unwrap(),
            "demo",
            Some("github.com/demo/repo"),
        )
        .await
        .unwrap();
        let file_id = cg_db::files::upsert(&db, repo.id, "src/lib.rs", Some("rust"), "h1", 1, 2)
            .await
            .unwrap();
        let symbol = |kind, name: &str, line| ParsedSymbol {
            kind,
            name: name.into(),
            qual_path: name.into(),
            start_line: line,
            end_line: line,
            parent_qual: None,
            is_pub: true,
        };
        let ids = cg_db::symbols::replace_file_symbols(
            &db,
            repo.id,
            file_id,
            &[
                symbol(SymbolKind::Struct, "Config", 1),
                symbol(SymbolKind::Function, "run", 2),
                symbol(SymbolKind::Function, "helper", 2),
            ],
        )
        .await
        .unwrap();
        // Parser-made edge: the review must leave it exactly as it is.
        cg_db::edges::insert(
            &db,
            repo.id,
            &[NewEdge {
                caller_id: ids["run"],
                callee_name: "Config".into(),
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
        let feature_root = dir.path().join("feature");
        std::fs::create_dir_all(&feature_root).unwrap();
        Self {
            dir,
            db,
            repo,
            feature_root,
        }
    }

    pub fn repo_id(&self) -> String {
        cg_db::repos::feature_repo_id_of(&self.repo).expect("git url identity")
    }

    /// `<feature_root>/staging/<feature_repo_id>/<session>`.
    pub fn staging(&self) -> PathBuf {
        tools::staging_dir(&self.feature_root, &self.repo_id(), SESSION).unwrap()
    }

    /// Owned tool-gateway material of the simulated agent.
    pub fn sim_env(&self) -> Arc<SimEnv> {
        Arc::new(SimEnv {
            conn: self.db.clone(),
            repo: self.repo.clone(),
            repo_root: PathBuf::from(&self.repo.path),
            feature_root: self.feature_root.clone(),
            feature: FEATURE.to_string(),
            staging: self.staging(),
            scope: ToolScope {
                repo_id: self.repo_id(),
                feature: FEATURE.to_string(),
                session: SESSION.to_string(),
                role: ToolRole::Production,
            },
        })
    }

    /// Paths on the `mr/<FEATURE>` branch.
    pub fn tree(&self) -> Vec<String> {
        cg_feature::ops::tree(&self.feature_root, &self.repo_id(), Some(FEATURE))
            .unwrap()
            .into_iter()
            .map(|f| f.path)
            .collect()
    }

    /// Content of `docs/<FEATURE>/<rel>` on the draft branch.
    pub fn blob(&self, rel: &str) -> String {
        cg_feature::ops::blob(
            &self.feature_root,
            &self.repo_id(),
            Some(FEATURE),
            &doc_path(rel),
        )
        .unwrap()
        .content
    }
}

/// Mock control plane whose simulated document agent behaves per `behavior`
/// and whose simulated reviewer writes its report.
pub async fn spawn(fx: &Fixture, behavior: Behavior) -> (Mock, OpencodeClient) {
    spawn_with(fx, behavior, ReviewBehavior::Write).await
}

/// Mock control plane with explicit behaviours of both simulated agents.
pub async fn spawn_with(
    fx: &Fixture,
    behavior: Behavior,
    review: ReviewBehavior,
) -> (Mock, OpencodeClient) {
    let mut control = Control::new(fx.sim_env(), behavior);
    control.review_behavior = review;
    let mock = crate::mock::spawn_mock(control).await;
    let client = OpencodeClient::new(mock.base_url(), None);
    (mock, client)
}

/// Both session tokens: the production agent and the reviewer share the
/// session id (hence the staging directory) and differ in role only.
pub fn endpoint() -> ToolEndpoint {
    ToolEndpoint {
        base_url: GATEWAY.to_string(),
        session: SESSION.to_string(),
        token: TOKEN.to_string(),
        review_token: Some(REVIEW_TOKEN.to_string()),
    }
}

pub fn config() -> DocConfig {
    DocConfig {
        feature_name: FEATURE.to_string(),
        timeout: Duration::from_secs(10),
        mode: Mode::Agent,
        review_cap: cg_analyzer::understanding::review::DEFAULT_CAP,
    }
}

/// Agent-mode `generate` with the default config and endpoint.
pub async fn run(
    fx: &Fixture,
    client: &OpencodeClient,
    events: &Events,
) -> anyhow::Result<understanding::DocResult> {
    run_with(fx, client, events, &config(), &endpoint()).await
}

/// Agent-mode `generate` with an explicit config and endpoint, progress into
/// `events`.
pub async fn run_with(
    fx: &Fixture,
    client: &OpencodeClient,
    events: &Events,
    cfg: &DocConfig,
    endpoint: &ToolEndpoint,
) -> anyhow::Result<understanding::DocResult> {
    let sink = events.clone();
    understanding::generate(
        &fx.db,
        &fx.repo,
        &fx.feature_root,
        client,
        cfg,
        Some(endpoint),
        move |p| sink.lock().unwrap_or_else(|e| e.into_inner()).push(p),
    )
    .await
}

pub fn events() -> Events {
    Arc::default()
}

pub fn doc_path(rel: &str) -> String {
    format!("docs/{FEATURE}/{rel}")
}

/// Call edges of the fixture repo, newest last.
pub async fn edges(fx: &Fixture) -> Vec<cg_core::EdgeRow> {
    let mut rows = cg_db::edges::list_repo(&fx.db, fx.repo.id, 100)
        .await
        .unwrap();
    rows.sort_by_key(|e| e.id);
    rows
}

/// The one indexed module (`src`): `(chain.json path, module document path)`
/// exactly as `list_modules` suggests them.
pub async fn module_paths(fx: &Fixture) -> (String, String) {
    let listed = graph::list_modules(&fx.db, fx.repo.id, graph::MAX_MODULES)
        .await
        .unwrap();
    let module = &listed["modules"][0];
    assert_eq!(module["name"], "src");
    let suggested = module["suggested_path"].as_str().unwrap();
    let chain_dir = suggested.strip_suffix(".md").unwrap();
    (
        format!("{chain_dir}/chain.json"),
        format!("{chain_dir}/index.md"),
    )
}

pub fn assert_required_docs(paths: &[String]) {
    for rel in validate::REQUIRED_DOCS {
        assert!(
            paths.contains(&doc_path(rel)),
            "{rel} missing from {paths:?}"
        );
    }
}
