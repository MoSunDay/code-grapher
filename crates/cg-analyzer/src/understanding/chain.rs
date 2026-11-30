//! Deterministic per-module call-chain data (`chain.json`).
//!
//! The chain artifact is never authored by the LLM: `cg-analyzer` builds it
//! from indexed facts so regeneration is byte-stable and reviewable.

use crate::understanding::layout;
use cg_core::{EdgeKind, EdgeRow, EdgeSource, FileRow, SymbolKind, SymbolRow};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// Artifact schema identifier (see `docs/schemas/chain.json`).
pub const SCHEMA: &str = "code-grapher/understanding/chain/1";
/// Maximum number of flows kept in one chain.
pub const MAX_FLOWS: usize = 50;
/// Maximum number of entry points kept in one chain.
pub const MAX_ENTRIES: usize = 10;
/// Maximum number of distinct external callees kept in one chain.
pub const MAX_EXTERNAL: usize = 20;
/// Maximum number of layers (first path segment below the module root).
pub const MAX_LAYERS: usize = 8;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ChainStats {
    pub files: i64,
    pub loc: i64,
    pub symbols: i64,
    pub edges: i64,
    pub entry_points: i64,
    pub external_calls: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ChainNode {
    pub name: String,
    pub qual_path: String,
    pub file: String,
    pub line: i64,
    pub kind: String,
}

/// One aggregated call flow: caller -> callee of one edge kind.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ChainFlow {
    pub from: String,
    pub to: String,
    pub kind: String,
    /// Number of edges aggregated into this flow.
    pub count: i64,
    /// Edges per `EdgeSource` (`ast` | `llm` | `review`); the values sum
    /// to `count`. Tells a reviewer which part of the flow is machine-made.
    pub sources: BTreeMap<String, i64>,
}

/// `flows` accumulator: edge count plus the share of each `EdgeSource`.
type FlowCounts = (i64, BTreeMap<String, i64>);

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ChainLayer {
    pub name: String,
    pub files: i64,
    pub loc: i64,
    pub symbols: i64,
}

/// The whole `chain.json` document for one module.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct ModuleChain {
    pub schema: String,
    pub module: String,
    pub stats: ChainStats,
    pub layers: Vec<ChainLayer>,
    pub entry_points: Vec<ChainNode>,
    pub flows: Vec<ChainFlow>,
    pub external: Vec<String>,
    pub truncated: bool,
}

/// Bounded summary returned to the agent instead of the full JSON.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct ChainSummary {
    pub path: String,
    pub stats: ChainStats,
    pub truncated: bool,
}

/// Input facts for one module; keeps the builder pure (no DB access here).
#[derive(Debug, Clone, Default)]
pub struct ModuleFacts {
    pub module: String,
    pub files: Vec<FileRow>,
    pub symbols: Vec<SymbolRow>,
    pub edges: Vec<EdgeRow>,
}

/// Indexed facts of a whole repository, loaded once and shared by every
/// module build (`tools::graph::repo_facts` is the loader).
#[derive(Debug, Clone, Default)]
pub struct RepoFacts {
    pub files: Vec<FileRow>,
    pub symbols: Vec<SymbolRow>,
    pub edges: Vec<EdgeRow>,
}

/// Select the facts of one module from the repository facts (pure).
///
/// Files belong to the module by `layout::module_of(path)`; symbols by the
/// module of their file; edges by having a caller among those symbols.
pub fn module_facts(module: &str, facts: &RepoFacts) -> ModuleFacts {
    let files: Vec<FileRow> = facts
        .files
        .iter()
        .filter(|f| layout::module_of(&f.path) == module)
        .cloned()
        .collect();
    let symbols: Vec<SymbolRow> = facts
        .symbols
        .iter()
        .filter(|s| {
            s.file_path
                .as_deref()
                .map(|p| layout::module_of(p) == module)
                .unwrap_or(false)
        })
        .cloned()
        .collect();
    let ids: BTreeSet<i64> = symbols.iter().map(|s| s.id).collect();
    let edges: Vec<EdgeRow> = facts
        .edges
        .iter()
        .filter(|e| ids.contains(&e.caller_id))
        .cloned()
        .collect();
    ModuleFacts {
        module: module.to_string(),
        files,
        symbols,
        edges,
    }
}

/// True for edges the AST parser cannot produce on its own: a dynamic edge
/// kind (method dispatch, callback, fn pointer, macro) or any edge asserted
/// by the LLM / review instead of the parser.
pub fn is_dynamic(edge: &EdgeRow) -> bool {
    edge.kind != EdgeKind::DirectFn || edge.source != EdgeSource::Ast
}

/// Build the deterministic chain document for `facts`.
pub fn build(facts: &ModuleFacts) -> ModuleChain {
    let mut in_module: BTreeSet<i64> = BTreeSet::new();
    for s in &facts.symbols {
        in_module.insert(s.id);
    }

    let layers = layers(facts);
    let entry_points = entries(facts);
    let external_names = external_callees(facts, &in_module);
    let flows = flows(facts);

    let truncated = facts.symbols.len() > entry_points.len()
        || facts.edges.len() > flows.len()
        || external_names.len() > MAX_EXTERNAL
        || layers.len() > MAX_LAYERS;

    ModuleChain {
        schema: SCHEMA.to_string(),
        module: facts.module.clone(),
        stats: ChainStats {
            files: facts.files.len() as i64,
            loc: facts.files.iter().map(|f| f.loc).sum(),
            symbols: facts.symbols.len() as i64,
            edges: facts.edges.len() as i64,
            entry_points: entry_points.len() as i64,
            external_calls: external_names.len() as i64,
        },
        layers,
        entry_points,
        flows,
        external: external_names.into_iter().take(MAX_EXTERNAL).collect(),
        truncated,
    }
}

/// Serialise a chain exactly as it is stored (`chain.json`).
pub fn to_json(chain: &ModuleChain) -> serde_json::Result<String> {
    serde_json::to_string_pretty(chain)
}

/// Path of the chain artifact inside the feature docs tree.
pub fn artifact_path(module: &str) -> String {
    format!("{module}/chain.json")
}

/// Bounded view handed back to the agent.
pub fn summary(path: &str, chain: &ModuleChain) -> ChainSummary {
    ChainSummary {
        path: path.to_string(),
        stats: chain.stats.clone(),
        truncated: chain.truncated,
    }
}

fn layers(facts: &ModuleFacts) -> Vec<ChainLayer> {
    let prefix = format!("{}/", facts.module.trim_end_matches('/'));
    let mut by_layer: BTreeMap<String, (i64, i64, i64)> = BTreeMap::new();
    let mut symbols_per_file: BTreeMap<i64, i64> = BTreeMap::new();
    for s in &facts.symbols {
        *symbols_per_file.entry(s.file_id).or_insert(0) += 1;
    }
    for f in &facts.files {
        let rel = f.path.strip_prefix(&prefix).unwrap_or(&f.path);
        let name = rel.split('/').next().unwrap_or(rel).to_string();
        let entry = by_layer.entry(name).or_insert((0, 0, 0));
        entry.0 += 1;
        entry.1 += f.loc;
        entry.2 += symbols_per_file.get(&f.id).copied().unwrap_or(0);
    }
    by_layer
        .into_iter()
        .take(MAX_LAYERS)
        .map(|(name, (files, loc, symbols))| ChainLayer {
            name,
            files,
            loc,
            symbols,
        })
        .collect()
}

fn is_entry_point(s: &SymbolRow) -> bool {
    if !matches!(s.kind, SymbolKind::Function | SymbolKind::Method) {
        return false;
    }
    s.is_pub || matches!(s.name.as_str(), "main" | "new" | "default" | "run")
}

fn entries(facts: &ModuleFacts) -> Vec<ChainNode> {
    let mut rows: Vec<&SymbolRow> = facts.symbols.iter().filter(|s| is_entry_point(s)).collect();
    rows.sort_by(|a, b| {
        a.file_path
            .cmp(&b.file_path)
            .then(a.start_line.cmp(&b.start_line))
            .then(a.qual_path.cmp(&b.qual_path))
    });
    rows.into_iter()
        .take(MAX_ENTRIES)
        .map(|s| ChainNode {
            name: s.name.clone(),
            qual_path: s.qual_path.clone(),
            file: s.file_path.clone().unwrap_or_default(),
            line: s.start_line,
            kind: s.kind.as_str().to_string(),
        })
        .collect()
}

fn external_callees(facts: &ModuleFacts, in_module: &BTreeSet<i64>) -> BTreeSet<String> {
    facts
        .edges
        .iter()
        .filter(|e| in_module.contains(&e.caller_id))
        .filter(|e| {
            e.callee_id
                .map(|id| !in_module.contains(&id))
                .unwrap_or(true)
        })
        .map(|e| e.callee_name.clone())
        .collect()
}

fn flows(facts: &ModuleFacts) -> Vec<ChainFlow> {
    let callers: BTreeMap<i64, &SymbolRow> = facts.symbols.iter().map(|s| (s.id, s)).collect();
    let callees: BTreeMap<i64, &SymbolRow> = facts.symbols.iter().map(|s| (s.id, s)).collect();
    // (from, to, kind) -> (edge count, count per source)
    let mut counts: BTreeMap<(String, String, String), FlowCounts> = BTreeMap::new();
    for e in &facts.edges {
        let Some(caller) = callers.get(&e.caller_id) else {
            continue;
        };
        let to = match e.callee_id.and_then(|id| callees.get(&id)) {
            Some(callee) => callee.qual_path.clone(),
            None => format!("(external) {}", e.callee_name),
        };
        let entry = counts
            .entry((caller.qual_path.clone(), to, e.kind.as_str().to_string()))
            .or_insert_with(|| (0, BTreeMap::new()));
        entry.0 += 1;
        *entry.1.entry(e.source.as_str().to_string()).or_insert(0) += 1;
    }
    let mut rows: Vec<ChainFlow> = counts
        .into_iter()
        .map(|((from, to, kind), (count, sources))| ChainFlow {
            from,
            to,
            kind,
            count,
            sources,
        })
        .collect();
    rows.sort_by(|a, b| {
        b.count
            .cmp(&a.count)
            .then_with(|| a.from.cmp(&b.from))
            .then_with(|| a.to.cmp(&b.to))
    });
    rows.truncate(MAX_FLOWS);
    rows
}

#[cfg(test)]
#[path = "chain_tests.rs"]
mod tests;
