//! Repository understanding: generate a document set with the local LLM and
//! mirror it into the git-backed feature MR draft (`docs/<feature>/`).

pub mod digest;
pub mod prompts;
pub mod render;

use crate::opencode::OpencodeClient;
use anyhow::{Context, Result};
use cg_core::Repo;
use cg_db::repos::feature_repo_id_of;
use libsql::Connection;
use serde::Serialize;
use std::path::Path;
use std::time::{Duration, Instant};

/// Default MR name for generated understanding documents.
pub const DEFAULT_FEATURE_NAME: &str = "仓库理解";

#[derive(Debug, Clone)]
pub struct DocConfig {
    /// MR/branch name; documents live under `docs/<feature_name>/`.
    pub feature_name: String,
    /// Per-document LLM timeout.
    pub timeout: Duration,
}

impl Default for DocConfig {
    fn default() -> Self {
        DocConfig {
            feature_name: DEFAULT_FEATURE_NAME.to_string(),
            timeout: Duration::from_secs(900),
        }
    }
}

impl DocConfig {
    /// `CG_DOC_FEATURE_NAME`, `CG_DOC_TIMEOUT_SECS` (60..=3600).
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
        cfg
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct DocProgress {
    /// `digest` | `generate` | `write`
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
}

/// Generate all documents and mirror them onto `mr/<feature_name>`.
///
/// Never approves: the draft still enters `main` only through human review.
pub async fn generate<F>(
    conn: &Connection,
    repo: &Repo,
    feature_root: &Path,
    client: &OpencodeClient,
    cfg: &DocConfig,
    progress: F,
) -> Result<DocResult>
where
    F: Fn(DocProgress),
{
    let started = Instant::now();
    let specs = prompts::SPECS;
    let total = specs.len() + 1; // + deterministic index.json
    progress(DocProgress {
        stage: "digest",
        doc: String::new(),
        done: 0,
        total,
        message: "读取代码图谱与仓库资料…".into(),
    });

    let data = digest::build(conn, repo)
        .await
        .context("build repository digest")?;
    let prefix = format!("docs/{}/", cfg.feature_name);
    let mut files = vec![cg_feature::ops::DraftFile {
        path: format!("{prefix}{}", prompts::INDEX_FILE),
        content: render::render_index(&data)?,
    }];

    for (i, spec) in specs.iter().enumerate() {
        progress(DocProgress {
            stage: "generate",
            doc: spec.path.to_string(),
            done: i + 1,
            total,
            message: format!("生成 {} …", spec.path),
        });
        let digest_text = render::render(
            &data,
            prompts::sections_for(spec),
            prompts::DIGEST_TOKEN_BUDGET,
        );
        let prompt = prompts::build(spec, &digest_text, &repo.name);
        let reply = client
            .complete(&format!("doc:{}", spec.path), &prompt, cfg.timeout)
            .await
            .with_context(|| format!("generate {}", spec.path))?;
        let content = sanitize_with_fallback(&reply, spec, &data);
        files.push(cg_feature::ops::DraftFile {
            path: format!("{prefix}{}", spec.path),
            content,
        });
    }

    progress(DocProgress {
        stage: "write",
        doc: String::new(),
        done: total,
        total,
        message: format!("写入 mr/{} 草稿分支…", cfg.feature_name),
    });
    let file_count = files.len();
    let repo_id = feature_repo_id_of(repo)
        .context("repo has no usable git_url identity; set it before generating docs")?;
    let root = feature_root.to_path_buf();
    let name = cfg.feature_name.clone();
    let expected = name.clone();
    let outcome = tokio::task::spawn_blocking(move || {
        cg_feature::ops::draft(&root, &repo_id, &name, &files, Some(&expected))
    })
    .await
    .context("join draft task")??;

    let (outcome, commit) = match outcome {
        cg_feature::ops::DraftOutcome::Updated { commit } => ("draft", Some(commit)),
        cg_feature::ops::DraftOutcome::Noop => ("noop", None),
    };
    Ok(DocResult {
        feature: cfg.feature_name.clone(),
        outcome: outcome.to_string(),
        commit,
        files: file_count,
        model: client.model().map(str::to_string),
        duration_ms: started.elapsed().as_millis() as i64,
        generated: specs.iter().map(|s| s.path.to_string()).collect(),
    })
}

fn sanitize_with_fallback(
    reply: &str,
    spec: &prompts::DocSpec,
    data: &digest::RepoDigest,
) -> String {
    match prompts::sanitize(reply) {
        Some(text) => text,
        None => {
            tracing::warn!(
                doc = spec.path,
                "empty or unusable LLM reply; using fallback"
            );
            prompts::fallback(spec, data)
        }
    }
}
