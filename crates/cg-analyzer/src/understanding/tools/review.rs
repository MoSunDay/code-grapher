//! Review tools: read-only access to the persisted AST baseline and to the
//! files staged in the session, plus the only writer of the review role,
//! `write_review_report` (`review/<slug>.json`, schema and validation in
//! `report.rs`).

use super::artifact::{self, internal};
use super::report::validate_report;
use super::{required_str, str_arg, uint, ToolContext, ToolError};
use crate::understanding::baseline::{self, AstBaseline, BaselineModule};
use serde_json::{json, Map, Value};

/// Default bytes returned by `read_artifact` (cap: `MAX_ARTIFACT_BYTES`).
pub const DEFAULT_ARTIFACT_BYTES: usize = 16 * 1024;

/// `read_ast_baseline`: the persisted baseline; a module index unless
/// `module` is given or `detail` is true (then full module entries).
pub async fn read_ast_baseline(ctx: &ToolContext<'_>, args: &Value) -> Result<Value, ToolError> {
    let module = str_arg(args, "module")?.filter(|m| !m.trim().is_empty());
    let detail = args.get("detail").and_then(Value::as_bool).unwrap_or(false);
    let max = uint(args, "limit").unwrap_or(if detail { 5 } else { baseline::MAX_MODULES });
    let row = cg_db::baseline::ast_baseline(ctx.conn, ctx.repo.id)
        .await
        .map_err(internal)?
        .ok_or_else(|| {
            ToolError::not_found(
                "no AST baseline is persisted for this repository; the understanding run builds it",
            )
        })?;
    let doc: AstBaseline = serde_json::from_str(&row.baseline_json).map_err(|e| {
        ToolError::new(
            "internal",
            format!("baseline document does not parse: {e}"),
            "rebuild the baseline",
        )
    })?;
    let mut modules: Vec<&BaselineModule> = doc
        .modules
        .iter()
        .filter(|m| module.as_deref().map(|x| x == m.module).unwrap_or(true))
        .collect();
    if module.is_some() && modules.is_empty() {
        return Err(ToolError::not_found(format!(
            "module {:?} is not part of the baseline",
            module.unwrap_or_default()
        )));
    }
    let total = modules.len();
    modules.truncate(max.clamp(1, baseline::MAX_MODULES));
    let full = detail || module.is_some();
    let entries: Vec<Value> = modules
        .iter()
        .map(|m| {
            let v = serde_json::to_value(m).map_err(internal)?;
            if full {
                return Ok(v);
            }
            let mut brief = Map::new();
            for key in [
                "module",
                "files",
                "loc",
                "symbols",
                "edges",
                "entry_points",
                "dynamic_edge_total",
                "truncated",
            ] {
                brief.insert(key.to_string(), v[key].clone());
            }
            Ok(Value::Object(brief))
        })
        .collect::<Result<_, ToolError>>()?;
    Ok(json!({
        "ok": true,
        "schema": doc.schema,
        "repo": doc.repo,
        "repo_id": row.repo_id,
        "index_run_id": row.index_run_id,
        "fingerprint": row.fingerprint,
        "built_at": row.built_at,
        "counts": { "modules": row.module_count, "symbols": row.symbol_count, "edges": row.edge_count },
        "limits": doc.limits,
        "stats": doc.stats,
        "modules": entries,
        "total": total,
        "returned": modules.len(),
        "truncated": total > modules.len(),
    }))
}

/// `read_artifact`: bounded read of one file inside the session staging area.
pub async fn read_artifact(ctx: &ToolContext<'_>, args: &Value) -> Result<Value, ToolError> {
    let path = required_str(args, "path")?;
    let max = uint(args, "max_bytes")
        .unwrap_or(DEFAULT_ARTIFACT_BYTES)
        .clamp(256, artifact::MAX_ARTIFACT_BYTES);
    let rel = artifact::normalize_rel(ctx.feature, &path)?;
    let path = artifact::resolve_artifact_path(ctx.staging, ctx.feature, &rel)?;
    let root = ctx
        .staging
        .canonicalize()
        .map_err(|_| ToolError::not_found("no artifacts are staged in this session"))?;
    let target = path.canonicalize().map_err(|_| {
        ToolError::not_found(format!("artifact {rel:?} is not staged in this session"))
    })?;
    if !target.starts_with(&root) {
        return Err(ToolError::forbidden("path escapes the staging area"));
    }
    if !target.is_file() {
        return Err(ToolError::bad_request(format!("{rel:?} is not a file")));
    }
    let size = std::fs::metadata(&target)
        .map(|m| m.len() as usize)
        .unwrap_or(0);
    let content = crate::understanding::digest::read_head(&target, max)
        .await
        .map_err(internal)?;
    Ok(json!({
        "ok": true,
        "path": rel,
        "bytes": content.len(),
        "size": size,
        "truncated": size > content.len(),
        "content": content,
    }))
}

/// `write_review_report`: validate and write `review/<slug>.json`.
pub async fn write_review_report(ctx: &ToolContext<'_>, args: &Value) -> Result<Value, ToolError> {
    let (path, report) = validate_report(args)?;
    let content = serde_json::to_string_pretty(&report).map_err(internal)?;
    let written = artifact::write(ctx.staging, ctx.feature, &path, &content).await?;
    Ok(json!({
        "ok": true,
        "path": written,
        "schema": report.schema,
        "module": report.module,
        "verdict": report.verdict,
        "dynamic_facts": report.dynamic_facts.len(),
        "edges": report.edges.len(),
        "missing": report.missing.len(),
    }))
}

#[cfg(test)]
#[path = "review_tests.rs"]
mod tests;
