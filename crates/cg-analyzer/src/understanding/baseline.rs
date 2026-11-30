//! AST baseline: the deterministic snapshot of the indexed graph a review is
//! compared against (stored as `repo_ast_baselines.baseline_json`).
//!
//! Built from what the agent sees: the `list_modules` ranking (top 50 by
//! LOC) and `chain::build` per module, plus the dynamic call edges already in
//! the graph. Everything is pure over `tools::graph::repo_facts`; the only DB
//! access is the loader and the change fingerprint. Persisting the document
//! is left to the orchestration (`cg_db::baseline::upsert_ast_baseline`).

use crate::understanding::chain::{self, ChainFlow, ChainLayer, ModuleFacts, RepoFacts};
use crate::understanding::tools::graph;
use anyhow::Result;
use cg_core::{EdgeRow, NewAstBaseline, Repo, SymbolRow};
use libsql::Connection;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Schema identifier of the baseline document.
pub const SCHEMA: &str = "code-grapher/understanding/ast-baseline/1";
/// Modules kept in one baseline (same bound as `list_modules`).
pub const MAX_MODULES: usize = graph::MAX_MODULES;
/// Dynamic edges kept per module.
pub const MAX_DYNAMIC_EDGES: usize = 200;

/// Bounds applied while building; recorded so a reader can interpret
/// `truncated` flags without reading the code.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub struct BaselineLimits {
    pub modules: usize,
    pub flows: usize,
    pub dynamic_edges: usize,
    pub fact_rows: i64,
}

/// Whole-repository counts of the snapshot.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub struct BaselineStats {
    /// Modules found in the index (before the `MAX_MODULES` cut).
    pub modules_total: usize,
    /// Modules kept in the document.
    pub modules: usize,
    pub files: i64,
    pub loc: i64,
    pub symbols: i64,
    pub edges: i64,
    /// Dynamic edges across the kept modules (before the per-module cut).
    pub dynamic_edges: i64,
}

/// One dynamic (non-AST or non-direct) call edge, as stored in the graph.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub struct BaselineEdge {
    /// Caller qual path.
    pub from: String,
    pub from_file: Option<String>,
    /// Callee qual path, or `(external) <callee_name>` when unresolved.
    pub to: String,
    pub callee_name: String,
    pub kind: String,
    /// `ast` | `llm` | `review`.
    pub source: String,
    pub line: Option<i64>,
    pub confidence: f64,
}

/// Baseline of one module: its chain document plus the dynamic edges.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub struct BaselineModule {
    pub module: String,
    pub files: i64,
    pub loc: i64,
    pub symbols: i64,
    pub edges: i64,
    pub entry_points: i64,
    pub external_calls: i64,
    pub layers: Vec<ChainLayer>,
    pub flows: Vec<ChainFlow>,
    pub external: Vec<String>,
    pub truncated: bool,
    pub dynamic_edge_total: i64,
    pub dynamic_edges: Vec<BaselineEdge>,
}

/// The whole baseline document of one repository (byte-stable for the same
/// indexed content: no timestamps, every collection sorted).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub struct AstBaseline {
    pub schema: String,
    pub repo_id: i64,
    pub repo: String,
    /// `<files>:<symbols>:<mtime>:<edges>:<max_edge_id>` of the index.
    pub fingerprint: String,
    pub stats: BaselineStats,
    pub limits: BaselineLimits,
    pub modules: Vec<BaselineModule>,
    /// True when modules were cut by `MAX_MODULES`.
    pub truncated: bool,
}

/// Dynamic edges of one module (pure): `index` is the repository-wide fact
/// set used to resolve caller / callee qual paths (callees often live in
/// another module). Rows are sorted by (from, to, kind, source, line) and cut
/// at [`MAX_DYNAMIC_EDGES`]; returns the kept rows and the total found.
pub fn dynamic_edges(facts: &ModuleFacts, index: &RepoFacts) -> (Vec<BaselineEdge>, i64) {
    let by_id: BTreeMap<i64, &SymbolRow> = index.symbols.iter().map(|s| (s.id, s)).collect();
    let mut rows: Vec<BaselineEdge> = facts
        .edges
        .iter()
        .filter(|e| chain::is_dynamic(e))
        .filter_map(|e| Some(to_edge(e, by_id.get(&e.caller_id)?, &by_id)))
        .collect();
    rows.sort_by(|a, b| {
        a.from
            .cmp(&b.from)
            .then_with(|| a.to.cmp(&b.to))
            .then_with(|| a.kind.cmp(&b.kind))
            .then_with(|| a.source.cmp(&b.source))
            .then_with(|| a.line.cmp(&b.line))
    });
    let total = rows.len() as i64;
    rows.truncate(MAX_DYNAMIC_EDGES);
    (rows, total)
}

fn to_edge(e: &EdgeRow, caller: &SymbolRow, by_id: &BTreeMap<i64, &SymbolRow>) -> BaselineEdge {
    let to = match e.callee_id.and_then(|id| by_id.get(&id)) {
        Some(callee) => callee.qual_path.clone(),
        None => format!("(external) {}", e.callee_name),
    };
    BaselineEdge {
        from: caller.qual_path.clone(),
        from_file: caller.file_path.clone(),
        to,
        callee_name: e.callee_name.clone(),
        kind: e.kind.as_str().to_string(),
        source: e.source.as_str().to_string(),
        line: e.line,
        confidence: e.confidence,
    }
}

fn module_baseline(facts: &ModuleFacts, index: &RepoFacts) -> BaselineModule {
    let chain = chain::build(facts);
    let (dynamic_edges, dynamic_edge_total) = dynamic_edges(facts, index);
    BaselineModule {
        module: chain.module.clone(),
        files: chain.stats.files,
        loc: chain.stats.loc,
        symbols: chain.stats.symbols,
        edges: chain.stats.edges,
        entry_points: chain.stats.entry_points,
        external_calls: chain.stats.external_calls,
        layers: chain.layers,
        flows: chain.flows,
        external: chain.external,
        truncated: chain.truncated || dynamic_edge_total > dynamic_edges.len() as i64,
        dynamic_edge_total,
        dynamic_edges,
    }
}

/// Build the baseline document from loaded facts (pure).
pub fn build_from_facts(repo: &Repo, facts: &RepoFacts, fingerprint: &str) -> AstBaseline {
    let modules_total = graph::module_infos(&facts.files);
    let names: Vec<String> = modules_total
        .iter()
        .take(MAX_MODULES)
        .map(|m| m.name.clone())
        .collect();
    let truncated = modules_total.len() > names.len();
    let modules: Vec<BaselineModule> = names
        .iter()
        .map(|name| module_baseline(&chain::module_facts(name, facts), facts))
        .collect();
    let stats = BaselineStats {
        modules_total: modules_total.len(),
        modules: modules.len(),
        files: facts.files.len() as i64,
        loc: facts.files.iter().map(|f| f.loc).sum(),
        symbols: facts.symbols.len() as i64,
        edges: facts.edges.len() as i64,
        dynamic_edges: modules.iter().map(|m| m.dynamic_edge_total).sum(),
    };
    AstBaseline {
        schema: SCHEMA.to_string(),
        repo_id: repo.id,
        repo: repo.name.clone(),
        fingerprint: fingerprint.to_string(),
        stats,
        limits: BaselineLimits {
            modules: MAX_MODULES,
            flows: chain::MAX_FLOWS,
            dynamic_edges: MAX_DYNAMIC_EDGES,
            fact_rows: graph::MAX_FACT_ROWS,
        },
        modules,
        truncated,
    }
}

/// Change fingerprint of the indexed graph: `files::fingerprint` (files,
/// symbols, max mtime) plus edge count and newest edge id, so LLM / review
/// edges invalidate a baseline even when no file changed.
pub async fn fingerprint(conn: &Connection, repo_id: i64) -> Result<String> {
    let files = cg_db::files::fingerprint(conn, repo_id).await?;
    let mut rows = conn
        .query(
            "SELECT COUNT(*), COALESCE(MAX(id), 0) FROM call_edges WHERE repo_id = ?1",
            libsql::params![repo_id],
        )
        .await?;
    let (edges, max_id) = match rows.next().await? {
        Some(row) => (row.get::<i64>(0)?, row.get::<i64>(1)?),
        None => (0, 0),
    };
    Ok(format!("{files}:{edges}:{max_id}"))
}

/// Build the baseline of `repo` from the index (see [`build_from_facts`]).
pub async fn build(conn: &Connection, repo: &Repo) -> Result<AstBaseline> {
    let facts = graph::repo_facts(conn, repo.id).await?;
    let fingerprint = fingerprint(conn, repo.id).await?;
    Ok(build_from_facts(repo, &facts, &fingerprint))
}

/// Serialise a baseline exactly as it is stored (`baseline_json`).
pub fn to_json(doc: &AstBaseline) -> serde_json::Result<String> {
    serde_json::to_string_pretty(doc)
}

/// Row input for `cg_db::baseline::upsert_ast_baseline` (no DB access).
pub fn to_new_ast_baseline(doc: &AstBaseline, index_run_id: i64) -> Result<NewAstBaseline> {
    Ok(NewAstBaseline {
        repo_id: doc.repo_id,
        index_run_id,
        fingerprint: doc.fingerprint.clone(),
        baseline_json: to_json(doc)?,
        module_count: doc.stats.modules as i64,
        symbol_count: doc.stats.symbols,
        edge_count: doc.stats.edges,
    })
}

#[cfg(test)]
#[path = "baseline_tests.rs"]
mod tests;
