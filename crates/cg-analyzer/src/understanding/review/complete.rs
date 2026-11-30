//! The `complete` stage of an agent-mode run: parse every staged
//! `review/<slug>.json`, replace the `review` dynamic facts, insert the
//! evidence-backed completion edges (binding their callees), write
//! `review/index.md` + `review.json`, regenerate the reviewed modules'
//! `chain.json` and upsert the single `repo_reviews` row.

use super::persist;
use super::report::{self, ModuleReport};
use super::run::ReviewRun;
use super::ModuleTarget;
use crate::understanding::tools::{artifact, graph, report as report_schema, ToolContext};
use anyhow::{anyhow, Context, Result};
use std::collections::BTreeMap;

/// Outcome of the `complete` stage.
#[derive(Debug, Default)]
pub struct Completed {
    /// Modules with a report (placeholders included).
    pub reviewed: usize,
    /// Dynamic facts persisted (source `review`).
    pub facts: usize,
    /// Completion edges written to the graph.
    pub edges: u64,
    /// Report paths relative to `docs/<feature>/`, sorted.
    pub reports: Vec<String>,
    pub warnings: Vec<String>,
}

/// Persist the review: parse every staged `review/*.json`, replace the
/// `review` dynamic facts, insert the evidence-backed completion edges (and
/// bind their callees), write `review/index.md` + `review.json`, regenerate
/// the reviewed modules' `chain.json` and upsert the `repo_reviews` row.
pub async fn complete(
    ctx: &ToolContext<'_>,
    targets: &[ModuleTarget],
    review: &ReviewRun,
    gateway_session: &str,
) -> Result<Completed> {
    let (reports, mut warnings) = staged_reports(ctx)?;
    let mut out = Completed {
        reviewed: reports.len(),
        reports: reports.iter().map(|r| r.path.clone()).collect(),
        warnings: Vec::new(),
        ..Completed::default()
    };
    if reports.is_empty() {
        out.warnings = warnings;
        return Ok(out);
    }
    let facts = persist::facts(&reports);
    cg_db::reviews::replace_dynamic_facts(
        ctx.conn,
        ctx.repo.id,
        cg_core::understanding::fact_source::REVIEW,
        &facts,
    )
    .await
    .context("persist the review dynamic facts")?;
    out.facts = facts.len();

    let symbols = cg_db::symbols::list_functions(ctx.conn, ctx.repo.id, graph::MAX_FACT_ROWS, 0)
        .await
        .context("load function symbols for the review edges")?;
    if symbols.len() as i64 >= graph::MAX_FACT_ROWS {
        warnings.push(format!(
            "symbol index truncated at {} rows; completion edges of other callers were skipped",
            graph::MAX_FACT_ROWS
        ));
    }
    let index = persist::SymbolIndex::of(&symbols);
    let (planned, skipped) = persist::plan_edges(&reports, &index);
    warnings.extend(skipped.iter().map(persist::skipped_note));
    let (written, bound) = persist::apply_edges(ctx.conn, ctx.repo.id, &planned).await?;
    out.edges = written;

    let summary = report::summarize(&reports);
    let index_md = report::render_index(&summary);
    let review_json = report::render_json(&summary);
    for (rel, content) in [
        (report::INDEX_PATH, &index_md),
        (report::SUMMARY_PATH, &review_json),
    ] {
        artifact::write(ctx.staging, ctx.feature, rel, content)
            .await
            .map_err(|e| anyhow!("write {rel}: {e}"))?;
    }
    persist::regenerate_chains(ctx, targets).await?;
    let row = persist::store_review(
        ctx.conn,
        ctx.repo.id,
        &summary,
        written,
        &session_string(&review.sessions, gateway_session),
        &review_json,
    )
    .await?;
    out.warnings = warnings;
    tracing::info!(
        review = row.id,
        modules = summary.counts.modules,
        confirmed = summary.counts.confirmed,
        incorrect = summary.counts.incorrect,
        unverified = summary.counts.unverified,
        facts = out.facts,
        edges = written,
        callees_bound = bound,
        "review persisted"
    );
    Ok(out)
}

/// Every staged `review/<slug>.json`, parsed and validated, sorted by path;
/// files that do not parse are reported and left out of the summary.
pub fn staged_reports(ctx: &ToolContext<'_>) -> Result<(Vec<ModuleReport>, Vec<String>)> {
    let files = artifact::read_staging(ctx.staging, ctx.feature)
        .map_err(|e| anyhow!("read the staged review reports: {e}"))?;
    let feature_prefix = format!("{}/{}/", artifact::DOCS_DIR, ctx.feature);
    let namespace = format!("{feature_prefix}{}/", report_schema::REPORT_DIR);
    let (mut reports, mut warnings) = (Vec::new(), Vec::new());
    for (path, content) in files {
        if !path.starts_with(&namespace) || !path.ends_with(".json") {
            continue;
        }
        let rel = path
            .strip_prefix(&feature_prefix)
            .unwrap_or(&path)
            .to_string();
        match report::parse(&rel, &content) {
            Ok(report) => reports.push(report),
            Err(e) => warnings.push(format!("{rel}: ignored, {e}")),
        }
    }
    reports.sort_by(|a, b| a.path.cmp(&b.path));
    Ok((reports, warnings))
}

/// `repo_reviews.session`: `module=<opencode session id>` pairs sorted by
/// module; the gateway session when no review session ran.
pub fn session_string(sessions: &[(String, String)], fallback: &str) -> String {
    let pairs: BTreeMap<&str, &str> = sessions
        .iter()
        .map(|(module, id)| (module.as_str(), id.as_str()))
        .collect();
    if pairs.is_empty() {
        return fallback.to_string();
    }
    pairs
        .into_iter()
        .map(|(module, id)| format!("{module}={id}"))
        .collect::<Vec<_>>()
        .join(",")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_string_is_sorted_by_module_and_falls_back() {
        let sessions = vec![
            ("web/src".to_string(), "s9".to_string()),
            ("crates/a".to_string(), "s7".to_string()),
        ];
        assert_eq!(session_string(&sessions, "gw"), "crates/a=s7,web/src=s9");
        assert_eq!(session_string(&[], "gw"), "gw");
    }
}
