//! Stage orchestration of the review part of an agent-mode run: `ast` (the
//! baseline is built and persisted first, so the reviewer reads a snapshot of
//! the very graph the documents were generated from) and one `review` session
//! per module (`complete.rs` persists their reports). The caller (`run.rs`)
//! owns the progress totals; this module reports the `done` offsets.

use super::prompt::ReviewTask;
use super::report::{self, ModuleReport};
use super::{persist, prompt, session, ModuleTarget};
use crate::opencode::OpencodeClient;
use crate::understanding::baseline::{self, AstBaseline, BaselineModule};
use crate::understanding::tasks;
use crate::understanding::tools::{artifact, ToolContext};
use crate::understanding::{DocConfig, DocProgress, ToolEndpoint};
use anyhow::{anyhow, Context, Result};
use cg_core::Repo;
use libsql::Connection;

/// `done` once the document stages are over (`ast` + `register` + `prepare`
/// + one per task): the first review session starts here.
pub const DONE_BEFORE_REVIEW: usize = 3 + tasks::TASKS.len();
/// Stages after the review sessions (`complete`, `write`).
const STAGES_AFTER_REVIEW: usize = 2;

/// Total progress steps of a run reviewing `reviewed` modules.
pub fn total(reviewed: usize) -> usize {
    DONE_BEFORE_REVIEW + reviewed + STAGES_AFTER_REVIEW
}

/// Build the AST baseline of `repo` from the index and persist it: the
/// `repo_ast_baselines` row (tagged with the latest index run) and the
/// baseline's dynamic edges as `repo_dynamic_facts` (source `ast`, replaced
/// wholesale). Fails the run when the graph cannot be snapshotted.
pub async fn ast_stage(conn: &Connection, repo: &Repo) -> Result<AstBaseline> {
    let doc = baseline::build(conn, repo)
        .await
        .context("build the AST baseline")?;
    let index_run_id = cg_db::runs::last(conn, repo.id)
        .await
        .context("read the latest index run")?
        .map(|run| run.id)
        .unwrap_or(0);
    let row = cg_db::baseline::upsert_ast_baseline(
        conn,
        &baseline::to_new_ast_baseline(&doc, index_run_id)?,
    )
    .await
    .context("persist the AST baseline")?;
    let facts = persist::baseline_facts(&doc);
    cg_db::reviews::replace_dynamic_facts(
        conn,
        repo.id,
        cg_core::understanding::fact_source::AST,
        &facts,
    )
    .await
    .context("replace the AST baseline facts")?;
    tracing::info!(
        baseline = row.id,
        index_run = index_run_id,
        modules = doc.stats.modules,
        dynamic_edges = facts.len(),
        "AST baseline persisted"
    );
    Ok(doc)
}

/// What the review sessions produced: the opencode session per module and a
/// warning per module that fell back to an `unverified` placeholder.
#[derive(Debug, Default)]
pub struct ReviewRun {
    /// `(module, opencode session id)` in review order; only sessions that ran.
    pub sessions: Vec<(String, String)>,
    /// `review/<slug>.json: <reason>` per failed module (never fatal).
    pub warnings: Vec<String>,
}

/// Inputs of one review run, bundled so the stage keeps a small signature:
/// what every session shares, the modules to review and their baseline.
pub struct ReviewRunArgs<'a, F> {
    /// Client the review sessions run on.
    pub client: &'a OpencodeClient,
    /// Tool context of the run (staging tree, feature, repository).
    pub ctx: &'a ToolContext<'a>,
    /// Document configuration (holds the per-session timeout).
    pub cfg: &'a DocConfig,
    /// Tool gateway endpoint of the run (base URL and review token).
    pub endpoint: &'a ToolEndpoint,
    /// Repository name, quoted in the prompts.
    pub repo_name: &'a str,
    /// Modules to review, in review order.
    pub targets: &'a [ModuleTarget],
    /// AST baseline the modules are reviewed against.
    pub baseline: &'a AstBaseline,
    /// Progress sink, called once per module.
    pub progress: &'a F,
}

/// Run one `cg-repo-review` session per target. A module whose session
/// fails, is blocked, answers something else or stages no valid report gets a
/// placeholder report and a warning; the run itself never fails here.
pub async fn review_modules<F>(args: &ReviewRunArgs<'_, F>) -> ReviewRun
where
    F: Fn(DocProgress),
{
    let mut run = ReviewRun::default();
    let empty = empty_module();
    for (j, target) in args.targets.iter().enumerate() {
        (args.progress)(DocProgress {
            stage: "review",
            doc: target.report.clone(),
            done: DONE_BEFORE_REVIEW + j,
            total: total(args.targets.len()),
            message: format!("评审模块 {} …", target.module),
        });
        let outcome = review_one(
            args.client,
            args.ctx,
            args.cfg,
            args.endpoint,
            args.repo_name,
            target,
            baseline_module(args.baseline, &target.module).unwrap_or(&empty),
        )
        .await;
        if let Some(id) = outcome.session {
            run.sessions.push((target.module.clone(), id));
        }
        if let Some(reason) = outcome.failure {
            run.warnings
                .push(placeholder_for(args.ctx, target, &reason).await);
        }
    }
    run
}

/// Outcome of one review session.
struct ModuleOutcome {
    session: Option<String>,
    failure: Option<String>,
}

async fn review_one(
    client: &OpencodeClient,
    ctx: &ToolContext<'_>,
    cfg: &DocConfig,
    endpoint: &ToolEndpoint,
    repo_name: &str,
    target: &ModuleTarget,
    module_baseline: &BaselineModule,
) -> ModuleOutcome {
    let chain = format!("{}/chain.json", target.chain_dir);
    let docs = [target.doc.clone(), chain];
    let task = ReviewTask {
        module: &target.module,
        path: &target.report,
        feature: ctx.feature,
        base_url: &endpoint.base_url,
        token: endpoint.review_token.as_deref().unwrap_or_default(),
        repo_name,
        docs: &docs,
        baseline: module_baseline,
    };
    let title = format!("review:{}", target.module);
    let outcome = match session::run(client, &title, &prompt::build(&task), cfg.timeout).await {
        Ok(outcome) => outcome,
        Err(e) => {
            return ModuleOutcome {
                session: None,
                failure: Some(format!("session error: {e:#}")),
            }
        }
    };
    let failure = match outcome.reply {
        Err(e) => Some(format!("session error: {e}")),
        Ok(reply) => match tasks::parse_reply(&reply) {
            tasks::Reply::Blocked(reason) => Some(format!("blocked: {reason}")),
            tasks::Reply::Unknown => Some("reply carries no DONE/BLOCKED line".into()),
            tasks::Reply::Done(_) => match staged_report(ctx, &target.report) {
                Ok(_) => None,
                Err(e) => Some(format!("reported DONE but {e}")),
            },
        },
    };
    ModuleOutcome {
        session: Some(outcome.id),
        failure,
    }
}

/// The module's entry of the baseline (`None` when the module is not part of
/// the snapshot; the prompt then carries no baseline summary).
fn baseline_module<'a>(doc: &'a AstBaseline, module: &str) -> Option<&'a BaselineModule> {
    let found = doc.modules.iter().find(|m| m.module == module);
    if found.is_none() {
        tracing::warn!(
            module,
            "module missing from the AST baseline; reviewing without a summary"
        );
    }
    found
}

/// Entry used for a module without baseline facts: zero counts, no rows.
fn empty_module() -> BaselineModule {
    BaselineModule {
        module: String::new(),
        files: 0,
        loc: 0,
        symbols: 0,
        edges: 0,
        entry_points: 0,
        external_calls: 0,
        layers: Vec::new(),
        flows: Vec::new(),
        external: Vec::new(),
        truncated: false,
        dynamic_edge_total: 0,
        dynamic_edges: Vec::new(),
    }
}

/// Read and validate the report a session claims to have written.
fn staged_report(ctx: &ToolContext<'_>, report: &str) -> Result<ModuleReport> {
    let path = artifact::resolve_artifact_path(ctx.staging, ctx.feature, report)
        .map_err(|e| anyhow!("{report}: {e}"))?;
    let content = std::fs::read_to_string(&path).map_err(|_| anyhow!("{report} is not staged"))?;
    report::parse(report, &content).map_err(|e| anyhow!("{report} is not a valid report: {e}"))
}

/// Write the placeholder of a failed module and return its warning.
async fn placeholder_for(ctx: &ToolContext<'_>, target: &ModuleTarget, reason: &str) -> String {
    let placeholder = report::placeholder(&target.module, reason);
    let written = artifact::write(
        ctx.staging,
        ctx.feature,
        &target.report,
        &report::to_json(&placeholder),
    )
    .await;
    let warning = format!("{}: {reason}", target.report);
    match written {
        Ok(_) => {
            tracing::warn!(report = %target.report, %reason, "review replaced by an unverified placeholder");
        }
        Err(e) => {
            tracing::warn!(report = %target.report, %reason, error = %e, "review placeholder could not be written");
            return format!("{warning}; placeholder not written: {e}");
        }
    }
    warning
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn totals_follow_the_number_of_reviewed_modules() {
        assert_eq!(tasks::TASKS.len(), 6);
        assert_eq!(DONE_BEFORE_REVIEW, 9);
        assert_eq!(total(0), 11);
        assert_eq!(total(1), 12);
        assert_eq!(total(3), 14);
    }

    #[tokio::test]
    async fn baseline_stage_persists_the_row_and_the_ast_facts() {
        let dir = tempfile::tempdir().unwrap();
        let db = cg_db::open_local(&dir.path().join("t.db")).await.unwrap();
        cg_db::migrate(&db).await.unwrap();
        let repo = cg_db::repos::upsert(&db, "/demo", "demo", Some("github.com/demo/repo"))
            .await
            .unwrap();
        let run = cg_db::runs::start(&db, repo.id, "test").await.unwrap();
        let doc = ast_stage(&db, &repo).await.unwrap();
        let row = cg_db::baseline::ast_baseline(&db, repo.id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!((row.index_run_id, row.module_count), (run, 0));
        assert_eq!(doc.stats.modules, 0);
        assert!(cg_db::reviews::list_dynamic_facts(&db, repo.id, "ast")
            .await
            .unwrap()
            .is_empty());
    }
}
