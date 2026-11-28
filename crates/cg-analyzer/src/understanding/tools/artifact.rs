//! Artifact tools: deterministic chain/index generation, staged writes and
//! the final validation + mirror into the feature draft.

use super::{required_str, str_arg, ToolContext, ToolError};
use crate::understanding::chain::{self, ModuleFacts};
use crate::understanding::layout::{self, Artifact, IndexEntry};
use crate::understanding::validate;
use anyhow::{Context, Result};
use cg_db::{edges, files, symbols};
use serde_json::{json, Value};
use std::path::{Component, Path, PathBuf};

/// Largest accepted artifact (bytes), matching the feature blob limit.
pub const MAX_ARTIFACT_BYTES: usize = 256 * 1024;
/// Directory that holds the documents inside a feature.
pub const DOCS_DIR: &str = "docs";

/// Absolute path of one artifact inside the session staging area.
pub fn resolve_artifact_path(
    staging: &Path,
    feature: &str,
    rel: &str,
) -> Result<PathBuf, ToolError> {
    let rel = normalize_rel(feature, rel)?;
    let mut full = staging.to_path_buf();
    full.push(DOCS_DIR);
    full.push(feature);
    for part in rel.split('/') {
        if part.is_empty() || part == "." || part == ".." {
            return Err(ToolError::forbidden(format!(
                "unsafe path component in {rel:?}"
            )));
        }
        full.push(part);
    }
    if !full.starts_with(staging) {
        return Err(ToolError::forbidden("path escapes the staging area"));
    }
    Ok(full)
}

/// Strip an optional `docs/<feature>/` prefix and reject foreign namespaces.
fn normalize_rel(feature: &str, rel: &str) -> Result<String, ToolError> {
    let rel = rel.trim();
    if rel.is_empty() {
        return Err(ToolError::bad_request("path is required"));
    }
    let prefix = format!("{DOCS_DIR}/{feature}/");
    let rel = rel.strip_prefix(&prefix).unwrap_or(rel);
    if rel.starts_with(DOCS_DIR) {
        return Err(ToolError::forbidden(
            "path must stay inside docs/<feature>/",
        ));
    }
    if rel.starts_with('/') || rel.contains('\\') {
        return Err(ToolError::forbidden("absolute paths are not allowed"));
    }
    Ok(rel.to_string())
}

/// List every staged file as `(docs/<feature>/<rel>, content)`.
pub fn read_staging(staging: &Path, feature: &str) -> Result<Vec<(String, String)>> {
    let root = staging.join(DOCS_DIR).join(feature);
    let mut out = Vec::new();
    collect(&root, &root, &mut out)?;
    out.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(out)
}

fn collect(root: &Path, dir: &Path, out: &mut Vec<(String, String)>) -> Result<()> {
    let mut entries: Vec<PathBuf> = std::fs::read_dir(dir)
        .with_context(|| format!("read staging dir {}", dir.display()))?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .collect();
    entries.sort();
    for path in entries {
        if path.is_dir() {
            collect(root, &path, out)?;
            continue;
        }
        let rel = path
            .strip_prefix(root)
            .with_context(|| format!("strip {}", path.display()))?
            .to_string_lossy()
            .replace('\\', "/");
        let content =
            std::fs::read_to_string(&path).with_context(|| format!("read {}", path.display()))?;
        let feature = feature_of(root);
        out.push((format!("{DOCS_DIR}/{feature}/{rel}"), content));
    }
    Ok(())
}

fn feature_of(root: &Path) -> String {
    root.file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_default()
}

async fn write(
    staging: &Path,
    feature: &str,
    rel: &str,
    content: &str,
) -> Result<String, ToolError> {
    if content.len() > MAX_ARTIFACT_BYTES {
        return Err(ToolError::too_large(format!(
            "artifact is {} bytes > {MAX_ARTIFACT_BYTES}",
            content.len()
        )));
    }
    let path = resolve_artifact_path(staging, feature, rel)?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(internal)?;
    }
    std::fs::write(&path, content).map_err(internal)?;
    Ok(rel.to_string())
}

/// `ensure_module_chain`: build and write `modules/.../chain.json`.
pub async fn ensure_module_chain(ctx: &ToolContext<'_>, args: &Value) -> Result<Value, ToolError> {
    let module = required_str(args, "module")?;
    let facts = module_facts(ctx.conn, ctx.repo.id, &module)
        .await
        .map_err(internal)?;
    if facts.files.is_empty() {
        return Err(ToolError::not_found(format!("unknown module {module:?}")));
    }
    let chain = chain::build(&facts);
    let base = str_arg(args, "path")?.unwrap_or_else(|| format!("modules/{module}"));
    let rel = format!("{base}/chain.json");
    let json = chain::to_json(&chain).map_err(internal)?;
    write(ctx.staging, ctx.feature, &rel, &json).await?;
    Ok(json!({
        "ok": true,
        "path": rel,
        "stats": chain.stats,
        "truncated": chain.truncated,
    }))
}

/// `ensure_index_md`: create a directory index when missing.
pub async fn ensure_index_md(ctx: &ToolContext<'_>, args: &Value) -> Result<Value, ToolError> {
    let dir = str_arg(args, "dir")?.unwrap_or_default();
    let dir = dir.trim_end_matches('/').to_string();
    if dir.starts_with('/') || dir.split('/').any(|p| p == "..") {
        return Err(ToolError::forbidden("unsafe directory"));
    }
    let rel = if dir.is_empty() {
        layout::INDEX_FILE.to_string()
    } else {
        format!("{dir}/{}", layout::INDEX_FILE)
    };
    let path = resolve_artifact_path(ctx.staging, ctx.feature, &rel)?;
    if path.exists() {
        return Ok(json!({ "ok": true, "created": false, "path": rel }));
    }
    let entries = match args.get("entries").and_then(Value::as_array) {
        Some(rows) => rows
            .iter()
            .filter_map(|r| {
                Some(IndexEntry {
                    title: r.get("title")?.as_str()?.to_string(),
                    href: r.get("href")?.as_str()?.to_string(),
                    summary: r
                        .get("summary")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string(),
                })
            })
            .collect::<Vec<_>>(),
        None => auto_entries(&path, &dir),
    };
    let content = layout::render_index_md(&dir, &entries);
    write(ctx.staging, ctx.feature, &rel, &content).await?;
    Ok(json!({ "ok": true, "created": true, "path": rel, "objects": entries.len() }))
}

fn auto_entries(index_path: &Path, _dir: &str) -> Vec<IndexEntry> {
    let parent = index_path.parent().unwrap_or(Path::new("."));
    let mut entries: Vec<IndexEntry> = std::fs::read_dir(parent)
        .map(|rd| {
            rd.filter_map(|e| e.ok())
                .filter(|e| e.path() != index_path)
                .map(|e| {
                    let name = e.file_name().to_string_lossy().to_string();
                    IndexEntry {
                        title: name.clone(),
                        href: name,
                        summary: String::new(),
                    }
                })
                .collect()
        })
        .unwrap_or_default();
    entries.sort_by(|a, b| a.title.cmp(&b.title));
    entries
}

/// `write_artifact`: write one document into the staging area.
pub async fn write_artifact(ctx: &ToolContext<'_>, args: &Value) -> Result<Value, ToolError> {
    let path = required_str(args, "path")?;
    let content = required_str(args, "content")?;
    let lines = layout::count_lines(&content);
    if path.ends_with(".md") && lines > layout::MAX_LINES {
        return Err(ToolError::new(
            "too_large",
            format!("document has {lines} lines > {}", layout::MAX_LINES),
            "call split_markdown to cut it at the 400-line limit",
        ));
    }
    let rel = write(ctx.staging, ctx.feature, &path, &content).await?;
    Ok(json!({ "ok": true, "path": rel, "lines": lines }))
}

/// `split_markdown`: split at the 400-line rule and write every part.
pub async fn split_markdown(ctx: &ToolContext<'_>, args: &Value) -> Result<Value, ToolError> {
    let path = required_str(args, "path")?;
    let content = required_str(args, "content")?;
    let result = layout::split_markdown(&path, &content);
    let mut written = Vec::new();
    for part in &result.parts {
        written.push(write(ctx.staging, ctx.feature, &part.path, &part.content).await?);
    }
    Ok(json!({
        "ok": true,
        "split": result.split,
        "parts": written,
        "max_lines": layout::MAX_LINES,
    }))
}

/// Create every missing `index.md` (auto entries) so the tree is navigable.
pub async fn ensure_missing_indexes(
    staging: &Path,
    feature: &str,
) -> Result<Vec<String>, ToolError> {
    let prefix = format!("{DOCS_DIR}/{feature}/");
    let files = read_staging(staging, feature).map_err(internal)?;
    let paths: Vec<String> = files
        .iter()
        .filter_map(|(p, _)| p.strip_prefix(&prefix).map(str::to_string))
        .collect();
    let mut created = Vec::new();
    for dir in layout::directories(&paths) {
        let rel = if dir.is_empty() {
            layout::INDEX_FILE.to_string()
        } else {
            format!("{dir}/{}", layout::INDEX_FILE)
        };
        if paths.contains(&rel) {
            continue;
        }
        let path = resolve_artifact_path(staging, feature, &rel)?;
        let entries = auto_entries(&path, &dir);
        let content = layout::render_index_md(&dir, &entries);
        write(staging, feature, &rel, &content).await?;
        created.push(format!("{prefix}{rel}"));
    }
    Ok(created)
}

/// `finalize_artifacts`: validate the staged tree and mirror it onto the draft.
pub async fn finalize_artifacts(ctx: &ToolContext<'_>) -> Result<Value, ToolError> {
    let files = read_staging(ctx.staging, ctx.feature).map_err(internal)?;
    if files.is_empty() {
        return Err(ToolError::bad_request("no artifacts were written"));
    }
    validate::validate_tree(ctx.feature, &files).map_err(|violations| {
        let message = violations
            .iter()
            .map(|v| format!("{}: {}", v.path, v.message))
            .collect::<Vec<_>>()
            .join("; ");
        ToolError::new(
            "invalid_tree",
            message,
            "fix the listed artifacts and finalize again",
        )
    })?;
    let repo_id = cg_db::repos::feature_repo_id_of(ctx.repo)
        .context("repo has no usable git_url identity")
        .map_err(internal)?;
    let name = ctx.feature.to_string();
    let drafts: Vec<cg_feature::ops::DraftFile> = files
        .iter()
        .map(|(p, c)| cg_feature::ops::DraftFile {
            path: p.clone(),
            content: c.clone(),
        })
        .collect();
    let root = ctx.feature_root.to_path_buf();
    let expected = name.clone();
    let outcome = tokio::task::spawn_blocking(move || {
        cg_feature::ops::draft(&root, &repo_id, &name, &drafts, Some(&expected))
    })
    .await
    .map_err(internal)?
    .map_err(internal)?;
    let (outcome, commit) = match outcome {
        cg_feature::ops::DraftOutcome::Updated { commit } => ("draft", Some(commit)),
        cg_feature::ops::DraftOutcome::Noop => ("noop", None),
    };
    Ok(json!({
        "ok": true,
        "outcome": outcome,
        "commit": commit,
        "files": files.len(),
        "feature": ctx.feature,
    }))
}

async fn module_facts(
    conn: &libsql::Connection,
    repo_id: i64,
    module: &str,
) -> Result<ModuleFacts> {
    let file_rows = files::list(conn, repo_id).await?;
    let files: Vec<cg_core::FileRow> = file_rows
        .iter()
        .filter(|f| layout::module_of(&f.path) == module)
        .cloned()
        .collect();
    let (_, symbol_rows) = symbols::list(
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
    let symbols: Vec<cg_core::SymbolRow> = symbol_rows
        .iter()
        .filter(|s| {
            s.file_path
                .as_deref()
                .map(|p| layout::module_of(p) == module)
                .unwrap_or(false)
        })
        .cloned()
        .collect();
    let ids: std::collections::BTreeSet<i64> = symbols.iter().map(|s| s.id).collect();
    let edge_rows = edges::list_repo(conn, repo_id, 5000).await?;
    let edges: Vec<cg_core::EdgeRow> = edge_rows
        .iter()
        .filter(|e| ids.contains(&e.caller_id))
        .cloned()
        .collect();
    Ok(ModuleFacts {
        module: module.to_string(),
        files,
        symbols,
        edges,
    })
}

fn internal<E: Into<anyhow::Error>>(e: E) -> ToolError {
    let e = e.into();
    ToolError::new(
        "internal",
        format!("{e:#}"),
        "retry once, then report the failure",
    )
}

/// Reject path components that are not plain names (used by the HTTP layer).
pub fn plain_components(rel: &str) -> Result<(), ToolError> {
    let path = Path::new(rel);
    let bad = path
        .components()
        .any(|c| !matches!(c, Component::Normal(_)));
    if bad {
        return Err(ToolError::forbidden("path contains non-normal components"));
    }
    Ok(())
}

/// Convenience constructor used by tests and the HTTP layer.
pub fn artifact(path: &str, content: &str) -> Artifact {
    Artifact {
        path: path.to_string(),
        content: content.to_string(),
    }
}
