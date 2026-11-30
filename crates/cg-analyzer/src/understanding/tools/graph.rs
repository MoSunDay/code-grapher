//! Read-only graph tools: bounded facts from the code-graph DB and the local
//! checkout. Every response is capped so it fits a small context window.

use crate::understanding::chain::RepoFacts;
use crate::understanding::layout;
use anyhow::{Context, Result};
use cg_core::{FileRow, Repo, SymbolKind};
use cg_db::{edges, files, symbols};
use libsql::Connection;
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
use std::path::Path;

/// Maximum modules returned by `list_modules`.
pub const MAX_MODULES: usize = 50;
/// Maximum symbols returned by `list_symbols`.
pub const MAX_SYMBOLS: usize = 100;
/// Maximum edges returned by `call_chains`.
pub const MAX_EDGES: usize = 50;
/// Default bytes returned by `read_file`.
pub const DEFAULT_FILE_BYTES: usize = 4 * 1024;
/// Maximum bytes returned by `read_file`.
pub const MAX_FILE_BYTES: usize = 32 * 1024;
/// Upper bound on symbols / edges loaded for chain and baseline builds
/// (files are always loaded in full: the module list needs every path).
pub const MAX_FACT_ROWS: i64 = 5000;

#[derive(Debug, Clone, Serialize)]
pub struct ModuleInfo {
    pub name: String,
    pub files: i64,
    pub loc: i64,
    pub symbols: i64,
    pub suggested_path: String,
}

/// `repo_overview`: bounded repository digest.
pub async fn repo_overview(conn: &Connection, repo: &Repo) -> Result<Value> {
    let file_rows = files::list(conn, repo.id).await?;
    let (symbol_total, _) = symbols::list(
        conn,
        repo.id,
        &symbols::SymbolFilter {
            kind: None,
            q: None,
            file_id: None,
            limit: 1,
            offset: 0,
        },
    )
    .await?;
    // Bounded count: the same cap call_chains uses, so numbers stay comparable.
    let edge_rows = edges::list_repo(conn, repo.id, 5000).await?;
    let loc_total: i64 = file_rows.iter().map(|f| f.loc).sum();
    let mut languages: BTreeMap<String, i64> = BTreeMap::new();
    for f in &file_rows {
        *languages
            .entry(f.lang.clone().unwrap_or_else(|| "unknown".into()))
            .or_insert(0) += 1;
    }
    let mut langs: Vec<(String, i64)> = languages.into_iter().collect();
    langs.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    let mut top: Vec<&cg_core::FileRow> = file_rows.iter().collect();
    top.sort_by(|a, b| b.loc.cmp(&a.loc).then(a.path.cmp(&b.path)));
    Ok(json!({
        "repo": repo.name,
        "file_count": file_rows.len(),
        "loc_total": loc_total,
        "symbol_total": symbol_total,
        "edge_total": edge_rows.len(), // bounded to 5000
        "edge_cap": 5000,
        "languages": langs.into_iter().take(8).collect::<Vec<_>>(),
        "top_files": top.iter().take(10).map(|f| json!({
            "path": f.path, "loc": f.loc, "symbols": f.symbol_count,
        })).collect::<Vec<_>>(),
        "limits": { "modules": MAX_MODULES, "symbols": MAX_SYMBOLS, "edges": MAX_EDGES },
    }))
}

/// Load every fact the pure builders (`chain::build`, `baseline::build`)
/// need for one repository: files in full, symbols and edges bounded by
/// [`MAX_FACT_ROWS`]. The only DB touchpoint of the chain / baseline path.
pub async fn repo_facts(conn: &Connection, repo_id: i64) -> Result<RepoFacts> {
    let files = files::list(conn, repo_id).await?;
    let (_, symbols) = symbols::list(
        conn,
        repo_id,
        &symbols::SymbolFilter {
            kind: None,
            q: None,
            file_id: None,
            limit: MAX_FACT_ROWS,
            offset: 0,
        },
    )
    .await?;
    let edges = edges::list_repo(conn, repo_id, MAX_FACT_ROWS).await?;
    Ok(RepoFacts {
        files,
        symbols,
        edges,
    })
}

/// Modules derived from indexed paths, sorted by LOC desc then name (pure).
/// `list_modules` and the AST baseline share this selection so both rank
/// modules identically.
pub fn module_infos(file_rows: &[FileRow]) -> Vec<ModuleInfo> {
    let mut by_module: BTreeMap<String, (i64, i64)> = BTreeMap::new();
    let mut symbols_per_file: HashMap<i64, i64> = HashMap::new();
    for f in file_rows {
        let entry = by_module
            .entry(layout::module_of(&f.path))
            .or_insert((0, 0));
        entry.0 += 1;
        entry.1 += f.loc;
        symbols_per_file.insert(f.id, f.symbol_count);
    }
    let names: Vec<String> = by_module.keys().cloned().collect();
    let paths = layout::suggest_paths(&names, "modules");
    let mut modules: Vec<ModuleInfo> = by_module
        .iter()
        .map(|(name, (count, loc))| ModuleInfo {
            name: name.clone(),
            files: *count,
            loc: *loc,
            symbols: file_rows
                .iter()
                .filter(|f| layout::module_of(&f.path) == *name)
                .map(|f| symbols_per_file.get(&f.id).copied().unwrap_or(0))
                .sum(),
            suggested_path: paths
                .iter()
                .find(|(n, _)| n == name)
                .map(|(_, p)| p.clone())
                .unwrap_or_default(),
        })
        .collect();
    modules.sort_by(|a, b| b.loc.cmp(&a.loc).then(a.name.cmp(&b.name)));
    modules
}

/// `list_modules`: modules derived from indexed file paths.
pub async fn list_modules(conn: &Connection, repo_id: i64, max: usize) -> Result<Value> {
    let cap = max.clamp(1, MAX_MODULES);
    let file_rows = files::list(conn, repo_id).await?;
    let mut modules = module_infos(&file_rows);
    let total = modules.len();
    modules.truncate(cap);
    Ok(json!({
        "total": total,
        "returned": modules.len(),
        "truncated": total > modules.len(),
        "modules": modules,
    }))
}

/// `list_symbols`: filter symbols by module / file / kind / keyword.
pub async fn list_symbols(
    conn: &Connection,
    repo_id: i64,
    module: Option<&str>,
    file: Option<&str>,
    kind: Option<&str>,
    q: Option<&str>,
    limit: usize,
) -> Result<Value> {
    let cap = limit.clamp(1, MAX_SYMBOLS) as i64;
    let kind = match kind {
        None => None,
        Some("") => None,
        Some(k) => Some(SymbolKind::parse(k).context("unknown symbol kind")?),
    };
    let (_total, rows) = symbols::list(
        conn,
        repo_id,
        &symbols::SymbolFilter {
            kind,
            q: q.filter(|s| !s.is_empty()),
            file_id: None,
            limit: i64::MAX,
            offset: 0,
        },
    )
    .await?;
    let mut selected: Vec<&cg_core::SymbolRow> = rows
        .iter()
        .filter(|s| {
            module
                .map(|m| {
                    s.file_path
                        .as_deref()
                        .map(|p| layout::module_of(p) == m)
                        .unwrap_or(false)
                })
                .unwrap_or(true)
        })
        .filter(|s| {
            file.map(|f| s.file_path.as_deref() == Some(f))
                .unwrap_or(true)
        })
        .collect();
    selected.sort_by(|a, b| a.qual_path.cmp(&b.qual_path));
    let total = selected.len();
    selected.truncate(cap as usize);
    Ok(json!({
        "total": total,
        "returned": selected.len(),
        "truncated": total > selected.len(),
        "symbols": selected.iter().map(|s| json!({
            "kind": s.kind.as_str(),
            "name": s.name,
            "qual_path": s.qual_path,
            "file": s.file_path,
            "line": s.start_line,
            "is_pub": s.is_pub,
        })).collect::<Vec<_>>(),
    }))
}

/// `call_chains`: edges of one module (or one symbol, by qual_path).
pub async fn call_chains(
    conn: &Connection,
    repo_id: i64,
    module: Option<&str>,
    symbol: Option<&str>,
    limit: usize,
) -> Result<Value> {
    let cap = limit.clamp(1, MAX_EDGES);
    let edge_rows = edges::list_repo(conn, repo_id, 5000).await?;
    let (_, rows) = symbols::list(
        conn,
        repo_id,
        &symbols::SymbolFilter {
            kind: None,
            q: None,
            file_id: None,
            limit: 5000,
            offset: 0,
        },
    )
    .await?;
    let by_id: HashMap<i64, &cg_core::SymbolRow> = rows.iter().map(|s| (s.id, s)).collect();
    let in_scope = |id: i64| -> bool {
        by_id.get(&id).is_some_and(|s| {
            let file = s.file_path.as_deref().unwrap_or("");
            match (symbol, module) {
                (Some(sym), _) => s.qual_path == sym || s.name == sym,
                (None, Some(m)) => layout::module_of(file) == m,
                (None, None) => true,
            }
        })
    };
    let mut out: Vec<Value> = edge_rows
        .iter()
        .filter(|e| in_scope(e.caller_id))
        .take(cap)
        .map(|e| {
            let caller = by_id.get(&e.caller_id);
            json!({
                "from": caller.map(|s| s.qual_path.as_str()).unwrap_or(""),
                "from_file": caller.and_then(|s| s.file_path.as_deref()).unwrap_or(""),
                "to": e.callee_id.and_then(|id| by_id.get(&id)).map(|s| s.qual_path.as_str())
                    .unwrap_or(&e.callee_name),
                "kind": e.kind.as_str(),
                "source": e.source.as_str(),
            })
        })
        .collect();
    let total = out.len();
    out.truncate(cap);
    Ok(json!({
        "total": total,
        "returned": out.len(),
        "truncated": total > out.len(),
        "edges": out,
    }))
}

/// `read_file`: bounded head of an indexed file inside the checkout.
pub async fn read_file(
    conn: &Connection,
    repo_root: &Path,
    repo_id: i64,
    rel: &str,
    max_bytes: usize,
) -> Result<Value> {
    let cap = max_bytes.clamp(256, MAX_FILE_BYTES);
    let row = files::get_by_path(conn, repo_id, rel)
        .await?
        .context("file is not indexed")?;
    let root = repo_root
        .canonicalize()
        .with_context(|| format!("cannot access checkout {}", repo_root.display()))?;
    let target = root.join(rel).canonicalize().context("file not found")?;
    if !target.starts_with(&root) {
        anyhow::bail!("path escapes the repository root");
    }
    let head = crate::understanding::digest::read_head(&target, cap).await?;
    let truncated = std::fs::metadata(&target)
        .map(|m| m.len() as usize)
        .unwrap_or(0)
        > cap;
    Ok(json!({
        "path": rel,
        "lang": row.lang,
        "loc": row.loc,
        "bytes": head.len(),
        "truncated": truncated,
        "content": head,
    }))
}
