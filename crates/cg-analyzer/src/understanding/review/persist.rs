//! Persistence of a review: the dynamic facts of the AST baseline (source
//! `ast`), the facts and evidence-backed completion edges asserted by the
//! reports (source `review`) and the single `repo_reviews` row. Planning is
//! pure; the writers are thin wrappers over `cg_db`.

use crate::understanding::baseline::{AstBaseline, BaselineEdge};
use crate::understanding::review::report::{has_evidence, ModuleReport, ReviewSummary};
use crate::understanding::review::ModuleTarget;
use crate::understanding::tools::report::ReviewEdge;
use crate::understanding::tools::{artifact, ToolContext};
use anyhow::{Context, Result};
use cg_core::{EdgeKind, EdgeSource, NewDynamicFact, NewEdge, NewReview, ReviewRow, SymbolRow};
use libsql::{params, Connection};
use serde_json::json;
use std::collections::BTreeMap;

/// Dynamic facts of the baseline: one per dynamic edge of every module.
pub fn baseline_facts(doc: &AstBaseline) -> Vec<NewDynamicFact> {
    doc.modules
        .iter()
        .flat_map(|m| {
            m.dynamic_edges
                .iter()
                .map(move |e| baseline_fact(&m.module, e))
        })
        .collect()
}

fn baseline_fact(module: &str, e: &BaselineEdge) -> NewDynamicFact {
    NewDynamicFact {
        kind: e.kind.clone(),
        subject: e.from.clone(),
        object: e.to.clone(),
        detail: Some(format!(
            "callee_name={}; source={}",
            e.callee_name, e.source
        )),
        confidence: e.confidence,
        evidence: Some(match (&e.from_file, e.line) {
            (Some(file), Some(line)) => format!("{file}:{line}"),
            (Some(file), None) => file.clone(),
            _ => String::new(),
        })
        .filter(|s| !s.is_empty()),
        module: Some(module.to_string()),
    }
}

/// Facts asserted by the reports (source `review`), report order.
pub fn facts(reports: &[ModuleReport]) -> Vec<NewDynamicFact> {
    reports
        .iter()
        .flat_map(|r| {
            r.report.dynamic_facts.iter().map(move |f| NewDynamicFact {
                kind: f.kind.clone(),
                subject: f.subject.clone(),
                object: f.object.clone(),
                detail: f.detail.clone(),
                confidence: f.confidence,
                evidence: Some(f.evidence.clone()),
                module: Some(r.report.module.clone()),
            })
        })
        .collect()
}

/// Function-like symbols of a repository by exact `qual_path` (callers of
/// completion edges are resolved by it; loaded once per run).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SymbolIndex {
    ids: BTreeMap<String, i64>,
}

impl SymbolIndex {
    pub fn of(symbols: &[SymbolRow]) -> Self {
        SymbolIndex {
            ids: symbols
                .iter()
                .map(|s| (s.qual_path.clone(), s.id))
                .collect(),
        }
    }

    pub fn get(&self, qual_path: &str) -> Option<i64> {
        self.ids.get(qual_path).copied()
    }

    pub fn len(&self) -> usize {
        self.ids.len()
    }

    /// `true` when no symbol is indexed (no edge can be planned).
    pub fn is_empty(&self) -> bool {
        self.ids.is_empty()
    }
}

/// One completion edge ready to insert: the report edge and its caller.
#[derive(Debug, Clone, PartialEq)]
pub struct PlannedEdge {
    pub caller_id: i64,
    pub edge: ReviewEdge,
}

/// Edges of one report that stay out of the graph, with the reasons.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SkippedEdges {
    /// `review/<slug>.json`.
    pub path: String,
    /// Asserted without an evidence string.
    pub without_evidence: usize,
    /// Caller qual path is not a known function-like symbol.
    pub unknown_caller: usize,
}

impl SkippedEdges {
    pub fn total(&self) -> usize {
        self.without_evidence + self.unknown_caller
    }
}

/// Split the asserted edges: evidenced ones with a known caller are planned,
/// everything else is counted per report (`report order`).
pub fn plan_edges(
    reports: &[ModuleReport],
    index: &SymbolIndex,
) -> (Vec<PlannedEdge>, Vec<SkippedEdges>) {
    let mut planned = Vec::new();
    let mut skipped = Vec::new();
    for r in reports {
        let mut skipped_edges = SkippedEdges {
            path: r.path.clone(),
            ..SkippedEdges::default()
        };
        for edge in &r.report.edges {
            if !has_evidence(edge) {
                skipped_edges.without_evidence += 1;
            } else if let Some(caller_id) = index.get(&edge.caller_qual) {
                planned.push(PlannedEdge {
                    caller_id,
                    edge: edge.clone(),
                });
            } else {
                skipped_edges.unknown_caller += 1;
            }
        }
        if skipped_edges.total() > 0 {
            skipped.push(skipped_edges);
        }
    }
    (planned, skipped)
}

/// Warning text of one report's skipped edges.
pub fn skipped_note(skipped: &SkippedEdges) -> String {
    let mut reasons = Vec::new();
    if skipped.without_evidence > 0 {
        reasons.push(format!("{} without evidence", skipped.without_evidence));
    }
    if skipped.unknown_caller > 0 {
        reasons.push(format!("{} with an unknown caller", skipped.unknown_caller));
    }
    format!(
        "{}: {} completion edge(s) not added ({})",
        skipped.path,
        skipped.total(),
        reasons.join(", ")
    )
}

fn new_edge(planned: &PlannedEdge) -> NewEdge {
    NewEdge {
        caller_id: planned.caller_id,
        callee_name: planned.edge.callee_name.clone(),
        kind: EdgeKind::parse(&planned.edge.kind).unwrap_or(EdgeKind::DirectFn),
        source: EdgeSource::Review,
        confidence: planned.edge.confidence,
        evidence: Some(format!(
            "{} ({})",
            planned.edge.evidence.as_deref().unwrap_or_default(),
            planned.edge.caller_qual
        )),
        task_id: None,
        line: None,
    }
}

/// Insert the planned edges (upsert on caller + callee name + kind + source)
/// and bind each callee to the unique function-like symbol of that name, like
/// `edges::resolve_by_name` but restricted to the rows written here — AST
/// rows are never touched. Returns `(rows written, callees bound)`.
pub async fn apply_edges(
    conn: &Connection,
    repo_id: i64,
    planned: &[PlannedEdge],
) -> Result<(u64, u64)> {
    if planned.is_empty() {
        return Ok((0, 0));
    }
    let edges: Vec<NewEdge> = planned.iter().map(new_edge).collect();
    let written = cg_db::edges::insert(conn, repo_id, &edges)
        .await
        .context("insert review edges")?;
    let mut bound = 0;
    for p in planned {
        bound += conn
            .execute(
                "UPDATE call_edges SET callee_id = (
                     SELECT s.id FROM symbols s
                     WHERE s.repo_id = call_edges.repo_id
                       AND (s.name = call_edges.callee_name OR s.qual_path = call_edges.callee_name)
                       AND s.kind IN ('function','method','closure')
                 )
                 WHERE repo_id = ?1 AND caller_id = ?2 AND callee_name = ?3 AND kind = ?4
                   AND source = 'review' AND callee_id IS NULL
                   AND (
                     SELECT COUNT(*) FROM symbols s2
                     WHERE s2.repo_id = ?1
                       AND (s2.name = call_edges.callee_name OR s2.qual_path = call_edges.callee_name)
                       AND s2.kind IN ('function','method','closure')
                   ) = 1",
                params![
                    repo_id,
                    p.caller_id,
                    p.edge.callee_name.as_str(),
                    p.edge.kind.as_str(),
                ],
            )
            .await
            .context("bind review edge callees")?;
    }
    Ok((written, bound))
}

/// Insert or replace the `repo_reviews` row of the repository.
pub async fn store_review(
    conn: &Connection,
    repo_id: i64,
    summary: &ReviewSummary,
    edges_added: u64,
    session: &str,
    report_json: &str,
) -> Result<ReviewRow> {
    let c = &summary.counts;
    cg_db::reviews::upsert_review(
        conn,
        &NewReview {
            repo_id,
            session: session.to_string(),
            modules_reviewed: c.modules as i64,
            confirmed: c.confirmed as i64,
            incorrect: c.incorrect as i64,
            unverified: c.unverified as i64,
            dynamic_facts: c.dynamic_facts as i64,
            edges_added: edges_added as i64,
            report_json: report_json.to_string(),
        },
    )
    .await
    .context("persist the review row")
}

/// Regenerate `chain.json` of every reviewed module at its staged path, so
/// the review edges show up in `flows` (`sources.review`). Modules without
/// indexed files are skipped, as in the prepare stage.
pub async fn regenerate_chains(ctx: &ToolContext<'_>, targets: &[ModuleTarget]) -> Result<()> {
    for target in targets {
        let args = json!({ "module": target.module, "path": target.chain_dir });
        match artifact::ensure_module_chain(ctx, &args).await {
            Ok(_) => {}
            Err(e) if e.code == "not_found" => tracing::warn!(
                module = %target.module,
                error = %e.error,
                "module without indexed files; chain not regenerated"
            ),
            Err(e) => {
                return Err(anyhow::anyhow!(
                    "regenerate chain.json for module {}: {e}",
                    target.module
                ))
            }
        }
    }
    Ok(())
}

#[cfg(test)]
#[path = "persist_tests.rs"]
mod tests;
