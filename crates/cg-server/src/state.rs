//! Shared server state.

use libsql::Connection;
use std::collections::HashSet;
use std::sync::Mutex;
use tokio::sync::broadcast;

#[derive(Debug, Clone)]
pub struct ServerConfig {
    /// Local fallback database file (used unless TURSO_DATABASE_URL is set).
    pub db_path: std::path::PathBuf,
    pub port: u16,
    pub watch: bool,
    pub analyzer: bool,
    /// Built SPA directory served at `/` (web/dist); empty disables static hosting.
    pub web_dist: Option<std::path::PathBuf>,
    /// Git-backed feature review root (`<root>/<repo_id>/` = one git document repo).
    pub feature_root: std::path::PathBuf,
    /// Root directory for repositories cloned from URL registration.
    pub clones_root: std::path::PathBuf,
}

impl Default for ServerConfig {
    fn default() -> Self {
        ServerConfig {
            db_path: std::path::PathBuf::from("./code-grapher.db"),
            port: 7800,
            watch: true,
            analyzer: true,
            web_dist: default_web_dist(),
            feature_root: default_feature_root(),
            clones_root: default_clones_root(),
        }
    }
}

/// `CG_WEB_DIST` override, else `web/dist` if it exists, else None.
pub fn default_web_dist() -> Option<std::path::PathBuf> {
    if let Ok(p) = std::env::var("CG_WEB_DIST") {
        let pb = std::path::PathBuf::from(p);
        return if pb.is_dir() { Some(pb) } else { None };
    }
    let d = std::path::PathBuf::from("web/dist");
    d.is_dir().then_some(d)
}

/// Feature review storage root; env override or platform data home, with a
/// local fallback for environments lacking HOME.
pub fn default_feature_root() -> std::path::PathBuf {
    cg_feature::resolve_feature_root(None)
        .unwrap_or_else(|_| std::path::PathBuf::from("./feature-data"))
}

/// Clones root for URL-registered repos; `CG_REPOS_DIR` override, else `./repos`.
pub fn default_clones_root() -> std::path::PathBuf {
    std::env::var("CG_REPOS_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|_| "./repos".into())
}

/// Snapshot of one feature repo's understanding job (running or last run).
#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct DocStatus {
    pub running: bool,
    pub stage: String,
    pub doc: String,
    pub done: usize,
    pub total: usize,
    pub message: String,
    pub last_outcome: Option<String>,
    pub last_error: Option<String>,
    pub updated_at: Option<i64>,
}

#[derive(Clone)]
pub struct AppState {
    pub db: Connection,
    pub events: broadcast::Sender<String>,
    /// Repos currently being indexed. Shared by API and watcher so runs are serial per repo.
    pub indexing: std::sync::Arc<Mutex<HashSet<i64>>>,
    /// Repos currently being cloned from a registered URL.
    pub cloning: std::sync::Arc<Mutex<HashSet<i64>>>,
    /// Per-repo watcher stop flags; setting one to `true` makes that watcher
    /// thread exit and close its event channel.
    pub watcher_stops: std::sync::Arc<
        Mutex<std::collections::HashMap<i64, std::sync::Arc<std::sync::atomic::AtomicBool>>>,
    >,
    pub cfg: ServerConfig,
    /// Runtime-adjustable analyzer concurrency (0 = paused).
    pub analyze_concurrency: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    /// Repo-understanding jobs keyed by feature repo_id (single-flight).
    pub docs: std::sync::Arc<Mutex<std::collections::HashMap<String, DocStatus>>>,
    /// Last generated content fingerprint per DB repo id (periodic refresh).
    pub doc_fingerprints: std::sync::Arc<Mutex<std::collections::HashMap<i64, String>>>,
    /// Session tokens accepted by the tool gateway (`POST /api/tools/{name}`);
    /// two per running understanding job (production + review role of one
    /// session), both revoked when the job ends.
    pub tool_tokens: cg_analyzer::understanding::tools::TokenStore,
}

impl AppState {
    pub fn new(db: Connection, cfg: ServerConfig) -> Self {
        let (events, _) = broadcast::channel(512);
        AppState {
            db,
            events,
            indexing: std::sync::Arc::new(Mutex::new(HashSet::new())),
            cloning: std::sync::Arc::new(Mutex::new(HashSet::new())),
            watcher_stops: std::sync::Arc::new(Mutex::new(std::collections::HashMap::new())),
            cfg,
            analyze_concurrency: std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(
                cg_analyzer::AnalyzerConfig::from_env().concurrency,
            )),
            docs: std::sync::Arc::new(Mutex::new(std::collections::HashMap::new())),
            doc_fingerprints: std::sync::Arc::new(Mutex::new(std::collections::HashMap::new())),
            tool_tokens: cg_analyzer::understanding::tools::TokenStore::new(),
        }
    }

    /// Fire-and-forget event to all WS subscribers.
    pub fn emit(&self, value: &serde_json::Value) {
        let _ = self.events.send(value.to_string());
    }
}

pub fn event(kind: &str, fields: &[(&str, serde_json::Value)]) -> String {
    let mut map = serde_json::Map::new();
    map.insert("type".into(), serde_json::Value::String(kind.into()));
    for (k, v) in fields {
        map.insert((*k).into(), v.clone());
    }
    serde_json::Value::Object(map).to_string()
}
