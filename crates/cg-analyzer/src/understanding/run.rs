//! Agent mode: register the custom agent + skill on the opencoder control
//! plane, pre-generate module chains into a session staging area, run one
//! document session per task, then validate and mirror the staged tree.

use super::agent;
use super::tasks;
use super::tools::{self, artifact, graph, ToolContext, ToolScope};
use super::{digest, prompts, DocConfig, DocProgress, DocResult, Mode, ToolEndpoint};
use crate::opencode::OpencodeClient;
use anyhow::{anyhow, Context, Result};
use cg_core::Repo;
use cg_db::repos::feature_repo_id_of;
use libsql::Connection;
use serde_json::{json, Value};
use std::path::Path;
use std::time::Instant;

/// Modules whose `chain.json` is pre-generated (the gateway cap).
const MODULE_CAP: usize = 50;

/// Agent-mode generation; never approves (the draft enters `main` through
/// human review only).
pub async fn generate<F>(
    conn: &Connection,
    repo: &Repo,
    feature_root: &Path,
    client: &OpencodeClient,
    cfg: &DocConfig,
    endpoint: &ToolEndpoint,
    progress: F,
) -> Result<DocResult>
where
    F: Fn(DocProgress),
{
    let started = Instant::now();
    let total = 2 + tasks::TASKS.len() + 1;
    let mut warnings = Vec::new();

    // 1. Control plane: agent + prompts + skill + tool docs.
    progress(DocProgress {
        stage: "register",
        doc: String::new(),
        done: 0,
        total,
        message: "注册 agent 与 skill…".into(),
    });
    let registration = agent::register(client)
        .await
        .context("register the repo-understanding agent on the opencoder control plane")?;
    tracing::info!(
        agent = %registration.agent,
        created = registration.created,
        resources = ?registration.resources,
        attempts = registration.attempts,
        "repo-understanding agent registered"
    );

    // 2. Session staging area + deterministic module chains.
    progress(DocProgress {
        stage: "prepare",
        doc: String::new(),
        done: 1,
        total,
        message: "生成模块链路与暂存区…".into(),
    });
    let feature_repo_id = feature_repo_id_of(repo)
        .context("repo has no usable git_url identity; set it before generating docs")?;
    let session = endpoint.session.clone();
    let staging = tools::staging_dir(feature_root, &feature_repo_id, &session)
        .map_err(|e| anyhow!("resolve staging dir: {e}"))?;
    reset_dir(&staging)?;
    let scope = ToolScope {
        repo_id: feature_repo_id.clone(),
        feature: cfg.feature_name.clone(),
        session: session.clone(),
    };
    let ctx = ToolContext {
        conn,
        repo,
        repo_root: Path::new(&repo.path),
        feature_root,
        feature: &cfg.feature_name,
        staging: &staging,
        scope: &scope,
    };
    let modules = module_docs(&ctx).await?;

    // 3. One session per document; the digest fallback keeps every slot filled.
    let mut data: Option<digest::RepoDigest> = None;
    let (mut fallbacks, mut session_errors, mut last_error) = (0usize, 0usize, None);
    for (i, task) in tasks::TASKS.iter().enumerate() {
        progress(DocProgress {
            stage: "generate",
            doc: task.path.to_string(),
            done: i + 2,
            total,
            message: format!("agent 生成 {} …", task.path),
        });
        let task_ctx = tasks::TaskContext {
            repo_name: &repo.name,
            feature: &cfg.feature_name,
            session: &session,
            endpoint,
            modules: &modules,
        };
        let prompt = tasks::build(task, &task_ctx);
        let outcome =
            agent::run_document(client, &format!("doc:{}", task.path), &prompt, cfg.timeout).await;
        let failure: Option<String> = match outcome {
            Ok(reply) => match tasks::parse_reply(&reply) {
                tasks::Reply::Done(_) if staged_has(&staging, &cfg.feature_name, task.path)? => {
                    None
                }
                tasks::Reply::Done(_) => {
                    Some(format!("reported DONE but {} is not staged", task.path))
                }
                tasks::Reply::Blocked(reason) => Some(format!("blocked: {reason}")),
                tasks::Reply::Unknown => Some("reply carries no DONE/BLOCKED line".to_string()),
            },
            Err(e) => {
                session_errors += 1;
                last_error = Some(anyhow!("{e:#}"));
                Some(format!("session error: {e:#}"))
            }
        };
        if let Some(reason) = failure {
            let fallback = load_digest(&mut data, conn, repo).await?;
            let content = prompts::fallback(task.fallback, fallback);
            artifact::write_artifact(&ctx, &json!({ "path": task.path, "content": content }))
                .await
                .map_err(|e| anyhow!("write fallback {}: {e}", task.path))?;
            warnings.push(format!("{}: agent fallback ({})", task.path, reason));
            tracing::warn!(doc = task.path, %reason, "agent document replaced by the digest fallback");
            fallbacks += 1;
        }
    }
    if fallbacks == tasks::TASKS.len() {
        if let Some(e) = last_error.filter(|_| session_errors > 0) {
            let _ = std::fs::remove_dir_all(&staging);
            return Err(e.context("every agent session failed; nothing was generated"));
        }
    }

    // 4. Validate the staged tree and mirror it onto the draft branch.
    progress(DocProgress {
        stage: "write",
        doc: String::new(),
        done: total,
        total,
        message: format!("校验并写入 mr/{} 草稿分支…", cfg.feature_name),
    });
    artifact::ensure_missing_indexes(&staging, &cfg.feature_name)
        .await
        .map_err(|e| anyhow!("create missing index.md files: {e}"))?;
    let finalized = artifact::finalize_artifacts(&ctx)
        .await
        .map_err(|e| match e.code {
            "invalid_tree" => anyhow!(
                "staged tree violates the layout rules: {} ({})",
                e.error,
                e.hint
            ),
            _ => anyhow!("finalize artifacts: {e}"),
        })?;
    let staged = artifact::read_staging(&staging, &cfg.feature_name)?;
    let _ = std::fs::remove_dir_all(&staging);

    Ok(DocResult {
        feature: cfg.feature_name.clone(),
        outcome: str_of(&finalized, "outcome").unwrap_or("draft").to_string(),
        commit: str_of(&finalized, "commit").map(str::to_string),
        files: finalized["files"]
            .as_u64()
            .map(|n| n as usize)
            .unwrap_or(staged.len()),
        model: client.model().map(str::to_string),
        duration_ms: started.elapsed().as_millis() as i64,
        generated: staged.into_iter().map(|(path, _)| path).collect(),
        mode: Mode::Agent,
        agent: Some(agent::AGENT_NAME.to_string()),
        warnings,
    })
}

fn reset_dir(dir: &Path) -> Result<()> {
    if dir.exists() {
        std::fs::remove_dir_all(dir).with_context(|| format!("remove {}", dir.display()))?;
    }
    std::fs::create_dir_all(dir).with_context(|| format!("create {}", dir.display()))
}

/// Pre-generate `chain.json` for every listed module and return
/// `(module, module document path)`.
async fn module_docs(ctx: &ToolContext<'_>) -> Result<Vec<(String, String)>> {
    let listed = graph::list_modules(ctx.conn, ctx.repo.id, MODULE_CAP)
        .await
        .context("list modules")?;
    let mut out = Vec::new();
    for module in listed["modules"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default()
    {
        let (Some(name), Some(suggested)) =
            (module["name"].as_str(), module["suggested_path"].as_str())
        else {
            continue;
        };
        let Some(chain_dir) = suggested.strip_suffix(".md").filter(|d| !d.is_empty()) else {
            continue;
        };
        let args = json!({ "module": name, "path": chain_dir });
        match artifact::ensure_module_chain(ctx, &args).await {
            Ok(_) => out.push((name.to_string(), format!("{chain_dir}/index.md"))),
            Err(e) if e.code == "not_found" => {
                tracing::warn!(module = name, error = %e.error, "module without indexed files; skipped")
            }
            Err(e) => return Err(anyhow!("generate chain.json for module {name}: {e}")),
        }
    }
    Ok(out)
}

/// Build the digest once, lazily (only needed when a task falls back).
async fn load_digest<'a>(
    slot: &'a mut Option<digest::RepoDigest>,
    conn: &Connection,
    repo: &Repo,
) -> Result<&'a digest::RepoDigest> {
    if slot.is_none() {
        *slot = Some(
            digest::build(conn, repo)
                .await
                .context("build repository digest")?,
        );
    }
    Ok(slot.as_ref().expect("digest was just built"))
}

fn staged_has(staging: &Path, feature: &str, rel: &str) -> Result<bool> {
    artifact::resolve_artifact_path(staging, feature, rel)
        .map(|path| path.is_file())
        .map_err(|e| anyhow!("{rel}: {e}"))
}

fn str_of<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value[key].as_str()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_id_is_plain_hex_for_staging_dir() {
        let id = tools::new_session_id();
        let mut parts = id.split('-');
        let (now, random) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""));
        assert!(parts.next().is_none() && !now.is_empty() && random.len() == 16);
        assert!(id.chars().all(|c| c.is_ascii_hexdigit() || c == '-'));
    }

    #[tokio::test]
    async fn reset_dir_clears_previous_content() {
        let dir = tempfile::tempdir().unwrap();
        let staging = dir.path().join("staging").join("s1");
        std::fs::create_dir_all(staging.join("docs")).unwrap();
        std::fs::write(staging.join("docs").join("old.md"), "old").unwrap();
        reset_dir(&staging).unwrap();
        assert!(staging.is_dir());
        assert!(std::fs::read_dir(&staging).unwrap().next().is_none());
    }
}
