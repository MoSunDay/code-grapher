//! Bounded repository digest: facts from the code graph DB plus small file
//! excerpts from the local checkout. Rendering lives in `render.rs`.

use anyhow::Result;
use cg_core::{Repo, SymbolKind, SymbolRow};
use cg_db::symbols::SymbolFilter;
use cg_db::{edges, files, symbols};
use libsql::Connection;
use serde::Serialize;
use std::collections::{BTreeMap, HashMap};
use std::path::Path;

/// Caps keeping every prompt inside the local model's window. Budget (ollama
/// `qwen3:32b`, `num_ctx 6144`): ~0.9k tokens of agent system prompt + 3k
/// reserved for the reply leave ~2k tokens (~5k chars) per document digest.
/// Ollama truncates over-long prompts from the *front* (system prompt and
/// rules vanish -> mixed-language / PAD garbage), hence per-doc sections.
pub mod caps {
    pub const SYMBOLS: i64 = 3000;
    pub const KEY_SYMBOLS: usize = 60;
    pub const ENTRY_POINTS: usize = 24;
    pub const TOP_FILES: usize = 20;
    pub const MODULES: usize = 24;
    pub const EDGES: i64 = 60;
    pub const README_CHARS: usize = 2000;
    pub const MANIFEST_CHARS: usize = 1000;
    pub const SAMPLE_FILES: usize = 2;
    pub const SAMPLE_CHARS: usize = 1500;
}

#[derive(Debug, Clone, Serialize)]
pub struct FileBrief {
    pub path: String,
    pub loc: i64,
    pub lang: Option<String>,
    pub symbols: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct ModuleBrief {
    pub name: String,
    pub files: i64,
    pub loc: i64,
    pub sample: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SymbolBrief {
    pub kind: String,
    pub name: String,
    pub qual_path: String,
    pub file: String,
    pub line: i64,
    pub is_pub: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct RepoDigest {
    pub repo_name: String,
    pub git_url: Option<String>,
    pub file_count: i64,
    pub loc_total: i64,
    pub symbol_total: i64,
    pub edge_total: i64,
    pub languages: Vec<(String, i64)>,
    pub symbol_kinds: Vec<(String, i64)>,
    pub modules: Vec<ModuleBrief>,
    pub key_symbols: Vec<SymbolBrief>,
    pub entry_points: Vec<SymbolBrief>,
    pub top_files: Vec<FileBrief>,
    /// (caller qual_path, callee name, edge kind)
    pub call_edges: Vec<(String, String, String)>,
    pub readme: String,
    pub manifest: String,
    pub samples: Vec<(String, String)>,
}

/// Gather every digest fact for one repository.
pub async fn build(conn: &Connection, repo: &Repo) -> Result<RepoDigest> {
    let file_rows = files::list(conn, repo.id).await?;
    let (symbol_total, sym_rows) = symbols::list(
        conn,
        repo.id,
        &SymbolFilter {
            kind: None,
            q: None,
            file_id: None,
            limit: caps::SYMBOLS,
            offset: 0,
        },
    )
    .await?;
    let edge_rows = edges::list_repo(conn, repo.id, caps::EDGES).await?;

    let loc_total = file_rows.iter().map(|f| f.loc).sum();
    let mut languages: BTreeMap<String, i64> = BTreeMap::new();
    for f in &file_rows {
        let lang = f.lang.clone().unwrap_or_else(|| "unknown".into());
        *languages.entry(lang).or_insert(0) += 1;
    }
    let mut symbol_kinds: BTreeMap<String, i64> = BTreeMap::new();
    for s in &sym_rows {
        *symbol_kinds.entry(s.kind.as_str().to_string()).or_insert(0) += 1;
    }

    let by_id: HashMap<i64, &cg_core::SymbolRow> = sym_rows.iter().map(|s| (s.id, s)).collect();
    let call_edges = edge_rows
        .iter()
        .take(caps::EDGES as usize)
        .filter_map(|e| {
            let caller = by_id.get(&e.caller_id)?;
            Some((
                caller.qual_path.clone(),
                e.callee_name.clone(),
                e.kind.as_str().to_string(),
            ))
        })
        .collect();

    let is_key = |s: &&SymbolRow| {
        s.is_pub
            && matches!(
                s.kind,
                SymbolKind::Struct
                    | SymbolKind::Enum
                    | SymbolKind::Trait
                    | SymbolKind::Function
                    | SymbolKind::Method
            )
    };
    let key_symbols = briefs(sym_rows.iter().filter(is_key), caps::KEY_SYMBOLS);
    let entry_symbols = briefs(
        sym_rows.iter().filter(|s| is_entry_point(s.name.as_str())),
        caps::ENTRY_POINTS,
    );

    let top_files = top_files(&file_rows);
    let modules = modules(&file_rows);
    let root = Path::new(&repo.path);
    let readme = read_first(
        root,
        &["README.md", "readme.md", "README", "docs/README.md"],
        caps::README_CHARS,
    )
    .await;
    let manifest = read_first(
        root,
        &[
            "Cargo.toml",
            "package.json",
            "pyproject.toml",
            "go.mod",
            "pom.xml",
        ],
        caps::MANIFEST_CHARS,
    )
    .await;
    let samples = read_samples(root, &file_rows).await;

    Ok(RepoDigest {
        repo_name: repo.name.clone(),
        git_url: repo.git_url.clone(),
        file_count: file_rows.len() as i64,
        loc_total,
        symbol_total,
        edge_total: edge_rows.len() as i64,
        languages: sorted_counts(languages),
        symbol_kinds: sorted_counts(symbol_kinds),
        modules,
        key_symbols,
        entry_points: entry_symbols,
        top_files,
        call_edges,
        readme,
        manifest,
        samples,
    })
}

fn briefs<'a>(rows: impl Iterator<Item = &'a cg_core::SymbolRow>, cap: usize) -> Vec<SymbolBrief> {
    rows.filter_map(|s| {
        let file = s.file_path.clone()?;
        Some(SymbolBrief {
            kind: s.kind.as_str().to_string(),
            name: s.name.clone(),
            qual_path: s.qual_path.clone(),
            file,
            line: s.start_line,
            is_pub: s.is_pub,
        })
    })
    .take(cap)
    .collect()
}

fn is_entry_point(name: &str) -> bool {
    matches!(
        name,
        "main" | "run" | "serve" | "start" | "spawn" | "dispatch" | "handler" | "handle"
    )
}

fn top_files(rows: &[cg_core::FileRow]) -> Vec<FileBrief> {
    let mut rows: Vec<&cg_core::FileRow> = rows.iter().collect();
    rows.sort_by(|a, b| b.loc.cmp(&a.loc).then(a.path.cmp(&b.path)));
    rows.into_iter()
        .take(caps::TOP_FILES)
        .map(|f| FileBrief {
            path: f.path.clone(),
            loc: f.loc,
            lang: f.lang.clone(),
            symbols: f.symbol_count,
        })
        .collect()
}

fn module_of(path: &str) -> String {
    let parts: Vec<&str> = path.split('/').collect();
    match parts.as_slice() {
        ["crates", b, ..] => format!("crates/{b}"),
        ["web", b @ ("src" | "public"), ..] => format!("web/{b}"),
        [a, ..] => (*a).to_string(),
        _ => "(root)".to_string(),
    }
}

fn modules(rows: &[cg_core::FileRow]) -> Vec<ModuleBrief> {
    let mut acc: BTreeMap<String, (i64, i64, Vec<String>)> = BTreeMap::new();
    for f in rows {
        let entry = acc.entry(module_of(&f.path)).or_insert((0, 0, Vec::new()));
        entry.0 += 1;
        entry.1 += f.loc;
        if entry.2.len() < 3 {
            entry.2.push(f.path.clone());
        }
    }
    let mut out: Vec<ModuleBrief> = acc
        .into_iter()
        .map(|(name, (files, loc, sample))| ModuleBrief {
            name,
            files,
            loc,
            sample,
        })
        .collect();
    out.sort_by(|a, b| b.loc.cmp(&a.loc).then(a.name.cmp(&b.name)));
    out.truncate(caps::MODULES);
    out
}

fn sorted_counts(map: BTreeMap<String, i64>) -> Vec<(String, i64)> {
    let mut v: Vec<(String, i64)> = map.into_iter().collect();
    v.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    v
}

async fn read_first(root: &Path, candidates: &[&str], max_chars: usize) -> String {
    for rel in candidates {
        let path = root.join(rel);
        if let Ok(text) = read_head(&path, max_chars * 4).await {
            if !text.trim().is_empty() {
                return take_chars(&text, max_chars);
            }
        }
    }
    String::new()
}

async fn read_samples(root: &Path, rows: &[cg_core::FileRow]) -> Vec<(String, String)> {
    let mut sorted: Vec<&cg_core::FileRow> = rows.iter().collect();
    sorted.sort_by(|a, b| b.symbol_count.cmp(&a.symbol_count).then(b.loc.cmp(&a.loc)));
    let mut out = Vec::new();
    for f in sorted {
        if out.len() >= caps::SAMPLE_FILES {
            break;
        }
        let Ok(text) = read_head(&root.join(&f.path), caps::SAMPLE_CHARS * 4).await else {
            continue;
        };
        if text.trim().is_empty() {
            continue;
        }
        out.push((f.path.clone(), take_chars(&text, caps::SAMPLE_CHARS)));
    }
    out
}

/// Read at most `max_bytes` from the head of a UTF-8 text file.
pub async fn read_head(path: &Path, max_bytes: usize) -> std::io::Result<String> {
    use tokio::io::AsyncReadExt;
    let mut file = tokio::fs::File::open(path).await?;
    let mut buf = vec![0u8; max_bytes];
    let mut filled = 0usize;
    while filled < buf.len() {
        let n = file.read(&mut buf[filled..]).await?;
        if n == 0 {
            break;
        }
        filled += n;
    }
    buf.truncate(filled);
    Ok(String::from_utf8_lossy(&buf).to_string())
}

/// Keep the first `max` characters, appending an ellipsis when truncated.
pub fn take_chars(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let mut out: String = text.chars().take(max).collect();
    out.push('…');
    out
}
