//! Tool gateway: session-token authentication, request routing and the
//! machine-readable manifest registered on the opencoder control plane.
//!
//! The agent never reads the repository directly: every fact flows through
//! these tools, and every write lands in the session staging area.

pub mod artifact;
pub mod graph;

use cg_core::Repo;
use libsql::Connection;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::hash_map::RandomState;
use std::collections::HashMap;
use std::hash::{BuildHasher, Hasher};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

/// Every tool exposed by the gateway (see `docs/api.md`).
pub const TOOL_NAMES: &[&str] = &[
    "repo_overview",
    "list_modules",
    "list_symbols",
    "call_chains",
    "read_file",
    "ensure_module_chain",
    "ensure_index_md",
    "write_artifact",
    "split_markdown",
    "finalize_artifacts",
];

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

/// What a session token may touch: one repo, one feature, one run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ToolScope {
    pub repo_id: String,
    pub feature: String,
    pub session: String,
}

/// In-memory token registry shared between the analyzer and the HTTP gateway.
#[derive(Clone, Default)]
pub struct TokenStore {
    tokens: Arc<Mutex<HashMap<String, ToolScope>>>,
}

impl TokenStore {
    pub fn new() -> Self {
        Self::default()
    }

    /// Mint a random opaque token bound to `scope`.
    pub fn issue(&self, scope: ToolScope) -> String {
        let token = random_token();
        self.tokens
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(token.clone(), scope);
        token
    }

    pub fn resolve(&self, token: &str) -> Option<ToolScope> {
        self.tokens
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(token)
            .cloned()
    }

    pub fn revoke(&self, token: &str) -> bool {
        self.tokens
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(token)
            .is_some()
    }

    pub fn len(&self) -> usize {
        self.tokens.lock().unwrap_or_else(|p| p.into_inner()).len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

fn random_token() -> String {
    let a = RandomState::new().build_hasher().finish();
    let b = RandomState::new().build_hasher().finish();
    let t = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!("{a:016x}{b:016x}{t:032x}")
}

/// `<millis hex>-<random hex>`: a session id made of plain hex and one dash,
/// so it always passes `plain_components` when used as a directory name.
pub fn new_session_id() -> String {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let random = RandomState::new().build_hasher().finish();
    format!("{now:x}-{random:016x}")
}

/// `Authorization: Bearer <token>` -> token.
pub fn parse_bearer(header: Option<&str>) -> Option<String> {
    let raw = header?.trim();
    let (scheme, value) = raw.split_once(' ')?;
    if !scheme.eq_ignore_ascii_case("bearer") {
        return None;
    }
    let value = value.trim();
    (!value.is_empty()).then(|| value.to_string())
}

/// Directory (under the feature root) that holds session staging areas.
pub const STAGING_DIR: &str = "staging";

/// Staging directory of one session:
/// `<feature_root>/staging/<feature_repo_id>/<session>`; both id components
/// must be plain names so a scope can never escape the feature root.
pub fn staging_dir(
    feature_root: &Path,
    feature_repo_id: &str,
    session: &str,
) -> Result<PathBuf, ToolError> {
    artifact::plain_components(feature_repo_id)?;
    artifact::plain_components(session)?;
    Ok(feature_root
        .join(STAGING_DIR)
        .join(feature_repo_id)
        .join(session))
}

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

/// Route a request to its handler. Unknown tools are a `bad_request`.
pub async fn dispatch(ctx: &ToolContext<'_>, req: &ToolRequest) -> Result<Value, ToolError> {
    match req.name.as_str() {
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

fn uint(args: &Value, key: &str) -> Option<usize> {
    args.get(key).and_then(Value::as_u64).map(|n| n as usize)
}

/// JSON manifest used for registration and for the MCP bridge.
pub fn manifest() -> Value {
    let tools: Vec<Value> = TOOL_NAMES
        .iter()
        .map(|name| json!({ "name": name, "description": describe(name) }))
        .collect();
    json!({
        "schema": "code-grapher/understanding/tools/1",
        "transport": "http",
        "tools": tools,
    })
}

fn describe(name: &str) -> &'static str {
    match name {
        "repo_overview" => "Bounded repository digest: size, languages, largest files.",
        "list_modules" => "Modules derived from indexed paths, with suggested doc paths.",
        "list_symbols" => "Symbols filtered by module, file, kind and keyword.",
        "call_chains" => "Call edges of one module or symbol.",
        "read_file" => "Bounded head (<=32 KiB) of an indexed file.",
        "ensure_module_chain" => "Deterministically write modules/<m>/chain.json.",
        "ensure_index_md" => "Write a directory index.md when it is missing.",
        "write_artifact" => "Write one markdown/JSON artifact into the staging area.",
        "split_markdown" => "Split an over-long document at the 400-line limit.",
        "finalize_artifacts" => "Validate the tree and mirror it to the feature draft.",
        _ => "",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bearer_header_is_parsed() {
        assert_eq!(parse_bearer(Some("Bearer abc")).as_deref(), Some("abc"));
        assert_eq!(parse_bearer(Some("Basic abc")), None);
        assert_eq!(parse_bearer(Some("Bearer   ")), None);
        assert_eq!(parse_bearer(None), None);
    }

    #[test]
    fn tokens_are_unique_and_scoped() {
        let store = TokenStore::new();
        let scope = ToolScope {
            repo_id: "r".into(),
            feature: "f".into(),
            session: "s".into(),
        };
        let a = store.issue(scope.clone());
        let b = store.issue(scope.clone());
        assert_ne!(a, b);
        assert_eq!(store.resolve(&a), Some(scope.clone()));
        assert_eq!(store.len(), 2);
        assert!(store.revoke(&a));
        assert_eq!(store.resolve(&a), None);
    }

    #[test]
    fn manifest_lists_every_tool() {
        let m = manifest();
        let names: Vec<&str> = m["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap())
            .collect();
        assert_eq!(names, TOOL_NAMES);
    }
}
