//! Repository understanding: generate a document set with the local LLM and
//! mirror it into the git-backed feature MR draft (`docs/<feature>/`).
//!
//! Two modes: `Agent` (custom opencoder agents + skills + HTTP tools, see
//! `run.rs`; the top modules are then reviewed by `review/`) and `Pipeline`
//! (Rust-built prompts, one-shot `plan` sessions).

pub mod agent;
pub mod b64;
pub mod baseline;
pub mod chain;
pub mod digest;
pub mod layout;
pub mod pipeline;
pub mod prompts;
pub mod render;
pub mod review;
pub mod run;
pub mod tasks;
pub mod tools;
pub mod validate;

use crate::opencode::OpencodeClient;
use anyhow::{anyhow, Result};
use cg_core::Repo;
use libsql::Connection;
use serde::Serialize;
use std::path::Path;
use std::time::Duration;

/// Default MR name for generated understanding documents.
pub const DEFAULT_FEATURE_NAME: &str = "仓库理解";

/// How the documents are produced (`CG_UNDERSTANDING_MODE`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    /// Custom agent + skill, tools over HTTP, one session per document.
    Agent,
    /// Digest-driven prompts answered by the read-only `plan` agent.
    Pipeline,
}

impl Mode {
    pub fn parse(value: &str) -> Option<Mode> {
        match value.trim().to_ascii_lowercase().as_str() {
            "agent" => Some(Mode::Agent),
            "pipeline" => Some(Mode::Pipeline),
            _ => None,
        }
    }

    /// `CG_UNDERSTANDING_MODE`; unset or invalid → `Agent` (invalid warns).
    pub fn from_env() -> Mode {
        match std::env::var("CG_UNDERSTANDING_MODE") {
            Ok(raw) => Mode::parse(&raw).unwrap_or_else(|| {
                tracing::warn!(value = %raw, "invalid CG_UNDERSTANDING_MODE; using agent");
                Mode::Agent
            }),
            Err(_) => Mode::Agent,
        }
    }
}

#[derive(Debug, Clone)]
pub struct DocConfig {
    /// MR/branch name; documents live under `docs/<feature_name>/`.
    pub feature_name: String,
    /// Per-document LLM timeout (also used for one review session).
    pub timeout: Duration,
    pub mode: Mode,
    /// Modules reviewed per agent-mode run (`N = min(modules, review_cap)`;
    /// `0` skips the review). Agent mode only.
    pub review_cap: usize,
}

impl Default for DocConfig {
    fn default() -> Self {
        DocConfig {
            feature_name: DEFAULT_FEATURE_NAME.to_string(),
            timeout: Duration::from_secs(900),
            mode: Mode::Agent,
            review_cap: review::DEFAULT_CAP,
        }
    }
}

impl DocConfig {
    /// `CG_DOC_FEATURE_NAME`, `CG_DOC_TIMEOUT_SECS` (60..=3600),
    /// `CG_UNDERSTANDING_MODE` (`agent` | `pipeline`),
    /// `CG_REVIEW_MODULE_CAP` (see [`review::cap`]).
    pub fn from_env() -> Self {
        let mut cfg = DocConfig::default();
        if let Ok(name) = std::env::var("CG_DOC_FEATURE_NAME") {
            let name = name.trim().to_string();
            if !name.is_empty() {
                cfg.feature_name = name;
            }
        }
        if let Ok(v) = std::env::var("CG_DOC_TIMEOUT_SECS") {
            if let Ok(n) = v.parse::<u64>() {
                cfg.timeout = Duration::from_secs(n.clamp(60, 3600));
            }
        }
        cfg.mode = Mode::from_env();
        cfg.review_cap = review::cap::from_env();
        cfg
    }
}

/// Where the agent reaches the tool gateway (cg-server `POST /api/tools/<name>`).
#[derive(Debug, Clone, Serialize)]
pub struct ToolEndpoint {
    /// e.g. `http://127.0.0.1:7800`, no trailing slash.
    pub base_url: String,
    /// Session id bound into the token; the gateway derives the staging
    /// directory from it, so the orchestrator must use the same value.
    pub session: String,
    /// Bearer token scoped to one repo / feature / session (production role).
    pub token: String,
    /// Second token of the same session minted for the review role
    /// (`ToolRole::Review`); absent when no review is scheduled.
    #[serde(default)]
    pub review_token: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct DocProgress {
    /// Agent, in order: `ast` (baseline built and persisted) | `register` |
    /// `prepare` | `generate` (one per document) | `review` (one per module,
    /// review agent running) | `complete` (reports persisted, dynamic edges
    /// applied) | `write`; pipeline: `digest` | `generate` | `write`.
    pub stage: &'static str,
    pub doc: String,
    pub done: usize,
    pub total: usize,
    pub message: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct DocResult {
    pub feature: String,
    /// `draft` | `noop`
    pub outcome: String,
    pub commit: Option<String>,
    pub files: usize,
    pub model: Option<String>,
    pub duration_ms: i64,
    pub generated: Vec<String>,
    #[serde(default)]
    pub mode: Mode,
    /// Custom agent name in agent mode.
    #[serde(default)]
    pub agent: Option<String>,
    /// Non-fatal problems (e.g. a document that fell back to the digest).
    #[serde(default)]
    pub warnings: Vec<String>,
    /// Agent mode: modules with a review report (placeholders included);
    /// `0` in pipeline mode or with `review_cap = 0`.
    #[serde(default)]
    pub reviewed: usize,
    /// Agent mode: per-module review problems (`review/<slug>.json: …`,
    /// the module then carries an `unverified` placeholder) and edges that
    /// were not added to the graph.
    #[serde(default)]
    pub review_warnings: Vec<String>,
}

/// Dispatch by `cfg.mode`. Agent mode needs the tool gateway endpoint, which
/// only cg-server can provide (it owns the token store).
pub async fn generate<F>(
    conn: &Connection,
    repo: &Repo,
    feature_root: &Path,
    client: &OpencodeClient,
    cfg: &DocConfig,
    endpoint: Option<&ToolEndpoint>,
    progress: F,
) -> Result<DocResult>
where
    F: Fn(DocProgress),
{
    match (cfg.mode, endpoint) {
        (Mode::Pipeline, _) => {
            pipeline::generate(conn, repo, feature_root, client, cfg, progress).await
        }
        (Mode::Agent, Some(endpoint)) => {
            run::generate(conn, repo, feature_root, client, cfg, endpoint, progress).await
        }
        (Mode::Agent, None) => Err(anyhow!(
            "agent mode needs the tool gateway (run through cg-server, or set CG_UNDERSTANDING_MODE=pipeline)"
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mode_parses_case_insensitively_and_defaults_to_agent() {
        assert_eq!(Mode::parse("agent"), Some(Mode::Agent));
        assert_eq!(Mode::parse(" Pipeline "), Some(Mode::Pipeline));
        assert_eq!(Mode::parse("bogus"), None);
        let json = serde_json::to_string(&Mode::Agent).unwrap();
        assert_eq!(json, "\"agent\"");
    }
}
