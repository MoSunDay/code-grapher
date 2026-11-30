//! Tool gateway: session-token authentication, request routing and the
//! machine-readable manifest registered on the opencoder control plane.
//!
//! The agent never reads the repository directly: every fact flows through
//! these tools, and every write lands in the session staging area.

pub mod artifact;
pub mod graph;
pub mod manifest;
pub mod report;
pub mod report_check;
pub mod review;
pub mod slug;
pub mod token;

pub use manifest::{
    allowed, manifest, manifest_for, ToolRole, PRODUCTION_TOOLS, REVIEW_TOOLS, TOOL_NAMES,
};
pub use token::{new_session_id, parse_bearer, staging_dir, TokenStore, ToolScope, STAGING_DIR};

use cg_core::Repo;
use libsql::Connection;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::Path;

/// Structured error returned to the agent (`{error, code, hint}`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ToolError {
    pub error: String,
    pub code: &'static str,
    pub hint: String,
}

impl ToolError {
    pub fn new(code: &'static str, error: impl Into<String>, hint: impl Into<String>) -> Self {
        ToolError {
            error: error.into(),
            code,
            hint: hint.into(),
        }
    }

    pub fn bad_request(error: impl Into<String>) -> Self {
        Self::new(
            "bad_request",
            error,
            "check the tool arguments in the skill",
        )
    }

    pub fn not_found(error: impl Into<String>) -> Self {
        Self::new(
            "not_found",
            error,
            "query list_modules / list_symbols first",
        )
    }

    pub fn forbidden(error: impl Into<String>) -> Self {
        Self::new(
            "forbidden",
            error,
            "use the session token issued for this run",
        )
    }

    pub fn too_large(error: impl Into<String>) -> Self {
        Self::new("too_large", error, "split the document or narrow the query")
    }
}

impl std::fmt::Display for ToolError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} ({})", self.error, self.code)
    }
}

impl std::error::Error for ToolError {}

/// Everything a tool handler needs; scoped to one session.
#[derive(Clone)]
pub struct ToolContext<'a> {
    pub conn: &'a Connection,
    pub repo: &'a Repo,
    pub repo_root: &'a Path,
    pub feature_root: &'a Path,
    pub feature: &'a str,
    pub staging: &'a Path,
    pub scope: &'a ToolScope,
}

/// One gateway invocation.
#[derive(Debug, Clone, Deserialize)]
pub struct ToolRequest {
    pub name: String,
    #[serde(default)]
    pub args: Value,
}

/// Route a request to its handler. Unknown tools are a `bad_request`; a tool
/// outside the session role is `forbidden` and never reaches a handler.
pub async fn dispatch(ctx: &ToolContext<'_>, req: &ToolRequest) -> Result<Value, ToolError> {
    let name = req.name.as_str();
    if !TOOL_NAMES.contains(&name) {
        return Err(ToolError::bad_request(format!("unknown tool {name:?}")));
    }
    if !allowed(ctx.scope.role, name) {
        return Err(ToolError::forbidden(format!(
            "tool {name:?} is not available to the {} role",
            ctx.scope.role.as_str()
        )));
    }
    match name {
        "repo_overview" => graph::repo_overview(ctx.conn, ctx.repo)
            .await
            .map_err(internal),
        "list_modules" => {
            let max = uint(&req.args, "limit").unwrap_or(graph::MAX_MODULES);
            graph::list_modules(ctx.conn, ctx.repo.id, max)
                .await
                .map_err(internal)
        }
        "list_symbols" => graph::list_symbols(
            ctx.conn,
            ctx.repo.id,
            str_arg(&req.args, "module")?.as_deref(),
            str_arg(&req.args, "file")?.as_deref(),
            str_arg(&req.args, "kind")?.as_deref(),
            str_arg(&req.args, "q")?.as_deref(),
            uint(&req.args, "limit").unwrap_or(graph::MAX_SYMBOLS),
        )
        .await
        .map_err(internal),
        "call_chains" => graph::call_chains(
            ctx.conn,
            ctx.repo.id,
            str_arg(&req.args, "module")?.as_deref(),
            str_arg(&req.args, "symbol")?.as_deref(),
            uint(&req.args, "limit").unwrap_or(graph::MAX_EDGES),
        )
        .await
        .map_err(internal),
        "read_file" => {
            let rel = required_str(&req.args, "path")?;
            let max = uint(&req.args, "max_bytes").unwrap_or(graph::DEFAULT_FILE_BYTES);
            graph::read_file(ctx.conn, ctx.repo_root, ctx.repo.id, &rel, max)
                .await
                .map_err(internal)
        }
        "ensure_module_chain" => artifact::ensure_module_chain(ctx, &req.args).await,
        "ensure_index_md" => artifact::ensure_index_md(ctx, &req.args).await,
        "write_artifact" => artifact::write_artifact(ctx, &req.args).await,
        "split_markdown" => artifact::split_markdown(ctx, &req.args).await,
        "finalize_artifacts" => artifact::finalize_artifacts(ctx).await,
        "read_ast_baseline" => review::read_ast_baseline(ctx, &req.args).await,
        "read_artifact" => review::read_artifact(ctx, &req.args).await,
        "write_review_report" => review::write_review_report(ctx, &req.args).await,
        // Unreachable: the name was checked against TOOL_NAMES above.
        other => Err(ToolError::bad_request(format!("unknown tool {other:?}"))),
    }
}

fn internal(e: anyhow::Error) -> ToolError {
    ToolError::new(
        "internal",
        format!("{e:#}"),
        "retry once, then report the failure",
    )
}

pub(crate) fn str_arg(args: &Value, key: &str) -> Result<Option<String>, ToolError> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.clone())),
        Some(_) => Err(ToolError::bad_request(format!("{key} must be a string"))),
    }
}

pub(crate) fn required_str(args: &Value, key: &str) -> Result<String, ToolError> {
    str_arg(args, key)?
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| ToolError::bad_request(format!("{key} is required")))
}

pub(crate) fn uint(args: &Value, key: &str) -> Option<usize> {
    args.get(key).and_then(Value::as_u64).map(|n| n as usize)
}
