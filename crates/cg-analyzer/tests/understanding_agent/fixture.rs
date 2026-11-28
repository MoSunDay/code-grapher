//! Shared scaffolding of the agent-mode scenarios: the temp checkout + DB
//! fixture, the tool-gateway material of the simulated agent, and the
//! `generate` call with its progress sink.

use cg_analyzer::opencode::OpencodeClient;
use cg_analyzer::understanding::tools::{self, graph, ToolScope};
use cg_analyzer::understanding::{self, validate, DocConfig, DocProgress, Mode, ToolEndpoint};
use cg_core::{ParsedSymbol, Repo, SymbolKind};
use libsql::Connection;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::mock::sim::{Behavior, SimEnv};
use crate::mock::{Control, Mock};

/// MR / branch name used by every scenario.
pub const FEATURE: &str = "代理理解";
/// Session id bound into the token; it also names the staging directory.
pub const SESSION: &str = "sess-1";
pub const TOKEN: &str = "tok-agent-test";
/// cg-server URL placed in the task prompts; the simulated agent calls the
/// tools in process, so nothing listens here.
pub const GATEWAY: &str = "http://127.0.0.1:7800";
/// Closing line of the simulated agent in [`Behavior::BlockAll`].
pub const BLOCK_REASON: &str = "模拟 agent 被配置为拒绝所有任务";

pub type Events = Arc<Mutex<Vec<DocProgress>>>;

/// Temp repo checkout, local DB with two indexed symbols, empty feature root.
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
        cg_db::symbols::replace_file_symbols(
            &db,
            repo.id,
            file_id,
            &[
                symbol(SymbolKind::Struct, "Config", 1),
                symbol(SymbolKind::Function, "run", 2),
            ],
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

/// Mock control plane whose simulated agent behaves per `behavior`.
pub async fn spawn(fx: &Fixture, behavior: Behavior) -> (Mock, OpencodeClient) {
    let mock = crate::mock::spawn_mock(Control::new(fx.sim_env(), behavior)).await;
    let client = OpencodeClient::new(mock.base_url(), None);
    (mock, client)
}

pub fn endpoint() -> ToolEndpoint {
    ToolEndpoint {
        base_url: GATEWAY.to_string(),
        session: SESSION.to_string(),
        token: TOKEN.to_string(),
    }
}

pub fn config() -> DocConfig {
    DocConfig {
        feature_name: FEATURE.to_string(),
        timeout: Duration::from_secs(10),
        mode: Mode::Agent,
    }
}

/// Agent-mode `generate` with the gateway endpoint, progress into `events`.
pub async fn run(
    fx: &Fixture,
    client: &OpencodeClient,
    events: &Events,
) -> anyhow::Result<understanding::DocResult> {
    let sink = events.clone();
    understanding::generate(
        &fx.db,
        &fx.repo,
        &fx.feature_root,
        client,
        &config(),
        Some(&endpoint()),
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
