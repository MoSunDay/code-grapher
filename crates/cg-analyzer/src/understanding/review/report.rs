//! Review documents: the typed view of a staged `review/<slug>.json` (parsed
//! through the gateway validator, so the orchestrator only persists what
//! `write_review_report` would have accepted), the placeholder written for a
//! module whose review did not succeed, and the aggregate documents of a run:
//! `review/index.md` (a markdown table) and `review.json` (byte-stable summary).

use crate::understanding::tools::report::{self, ReviewEdge, ReviewReport, REPORT_SCHEMA};
use anyhow::{anyhow, Result};
use serde::Serialize;
use serde_json::{json, Value};

/// Schema of the aggregate review summary (`review.json`).
pub const SUMMARY_SCHEMA: &str = "code-grapher/understanding/review/1";
/// Aggregate documents, relative to `docs/<feature>/`.
pub const INDEX_PATH: &str = "review/index.md";
pub const SUMMARY_PATH: &str = "review.json";
/// Verdict of a module that could not be reviewed.
pub const UNVERIFIED: &str = "unverified";
/// Chars of a reviewer text kept in the index table (the report keeps all).
const CELL_MAX: usize = 80;

/// A staged report, parsed and validated.
#[derive(Debug, Clone, PartialEq)]
pub struct ModuleReport {
    /// `review/<slug>.json`, relative to `docs/<feature>/`.
    pub path: String,
    pub report: ReviewReport,
}

/// Parse the content of `path` with the gateway validator; the path must be
/// the one the file was staged under.
pub fn parse(path: &str, content: &str) -> Result<ModuleReport> {
    let value: Value = serde_json::from_str(content).map_err(|e| anyhow!("not valid JSON: {e}"))?;
    let (validated, report) = report::validate_report(&json!({ "report": value, "path": path }))
        .map_err(|e| anyhow!("{e}"))?;
    if validated != path {
        return Err(anyhow!("report path {path} normalises to {validated}"));
    }
    Ok(ModuleReport {
        path: path.to_string(),
        report,
    })
}

/// Serialise a report exactly as `write_review_report` stores it.
pub fn to_json(report: &ReviewReport) -> String {
    // Plain data structures: serialisation cannot fail.
    serde_json::to_string_pretty(report).unwrap_or_default()
}

/// True when the edge carries a non-blank evidence string.
pub fn has_evidence(edge: &ReviewEdge) -> bool {
    edge.evidence
        .as_deref()
        .is_some_and(|e| !e.trim().is_empty())
}

/// Report written for a module whose review did not succeed: verdict
/// `unverified`, no facts, no edges, the reason in `missing`.
pub fn placeholder(module: &str, reason: &str) -> ReviewReport {
    ReviewReport {
        schema: REPORT_SCHEMA.to_string(),
        module: module.to_string(),
        verdict: UNVERIFIED.to_string(),
        verdicts: Vec::new(),
        summary: Some("评审会话未完成，模块文档尚未核验".into()),
        dynamic_facts: Vec::new(),
        edges: Vec::new(),
        missing: vec![missing_entry(reason)],
    }
}

/// `missing` entries are non-blank strings of at most `MAX_TEXT` chars.
fn missing_entry(reason: &str) -> String {
    let reason = reason.trim();
    let text = if reason.is_empty() {
        "unknown reason".to_string()
    } else {
        reason.to_string()
    };
    clamp(&text, report::MAX_TEXT)
}

fn clamp(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        text.to_string()
    } else {
        let mut s: String = text.chars().take(max - 1).collect();
        s.push('…');
        s
    }
}

/// Verdicts over the relations a report checked (`verdicts[]`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct RelationCounts {
    pub confirmed: usize,
    pub incorrect: usize,
    pub unverified: usize,
}

impl RelationCounts {
    /// Add one verdict to the counts (pure; returns a new value).
    fn add(&self, verdict: &str) -> RelationCounts {
        let mut next = self.clone();
        match verdict {
            "confirmed" => next.confirmed += 1,
            "incorrect" => next.incorrect += 1,
            _ => next.unverified += 1,
        }
        next
    }

    pub fn total(&self) -> usize {
        self.confirmed + self.incorrect + self.unverified
    }
}

/// One module of the aggregate summary.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ModuleEntry {
    pub module: String,
    /// `review/<slug>.json`, relative to `docs/<feature>/`.
    pub report: String,
    /// Module verdict.
    pub verdict: String,
    /// Per-relation verdicts of the report (`verdicts[]`).
    pub relations: RelationCounts,
    pub dynamic_facts: usize,
    /// Edges asserted by the report (only the evidenced ones reach the graph).
    pub edges: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    pub missing: Vec<String>,
}

/// Whole-run counts (also the columns of the `repo_reviews` row).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Counts {
    pub modules: usize,
    pub confirmed: usize,
    pub incorrect: usize,
    pub unverified: usize,
    /// Sum of every report's per-relation verdicts.
    pub relations: RelationCounts,
    pub dynamic_facts: usize,
    pub edges: usize,
}

/// Aggregate of every report of a run; `review.json` is its serialisation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ReviewSummary {
    pub schema: String,
    pub modules: Vec<ModuleEntry>,
    pub counts: Counts,
}

/// Summarise the reports, sorted by `(module, report)` so the documents are
/// byte-stable for the same review outcome.
pub fn summarize(reports: &[ModuleReport]) -> ReviewSummary {
    let mut sorted: Vec<&ModuleReport> = reports.iter().collect();
    sorted.sort_by(|a, b| {
        a.report
            .module
            .cmp(&b.report.module)
            .then_with(|| a.path.cmp(&b.path))
    });
    let modules: Vec<ModuleEntry> = sorted
        .iter()
        .map(|r| {
            let relations = r
                .report
                .verdicts
                .iter()
                .fold(RelationCounts::default(), |counts, v| {
                    counts.add(&v.verdict)
                });
            ModuleEntry {
                module: r.report.module.clone(),
                report: r.path.clone(),
                verdict: r.report.verdict.clone(),
                relations,
                dynamic_facts: r.report.dynamic_facts.len(),
                edges: r.report.edges.len(),
                summary: r.report.summary.clone(),
                missing: r.report.missing.clone(),
            }
        })
        .collect();
    let count = |verdict: &str| modules.iter().filter(|m| m.verdict == verdict).count();
    let relations = modules
        .iter()
        .fold(RelationCounts::default(), |sum, m| RelationCounts {
            confirmed: sum.confirmed + m.relations.confirmed,
            incorrect: sum.incorrect + m.relations.incorrect,
            unverified: sum.unverified + m.relations.unverified,
        });
    ReviewSummary {
        schema: SUMMARY_SCHEMA.to_string(),
        counts: Counts {
            modules: modules.len(),
            confirmed: count("confirmed"),
            incorrect: count("incorrect"),
            unverified: count(UNVERIFIED),
            relations,
            dynamic_facts: modules.iter().map(|m| m.dynamic_facts).sum(),
            edges: modules.iter().map(|m| m.edges).sum(),
        },
        modules,
    }
}

/// `review/index.md`: one table row per module. No `- [` list rows (the
/// directory index rule), every cell escapes `|` and line breaks.
pub fn render_index(summary: &ReviewSummary) -> String {
    let c = &summary.counts;
    let mut out = format!(
        "# 模块评审\n\n\
共 {} 个模块：confirmed {} · incorrect {} · unverified {}；关系结论 confirmed {} · incorrect {} · unverified {}。\
动态事实 {} · 补全边 {}。机器可读摘要在 [`review.json`](../{SUMMARY_PATH})。\n\n\
| 模块 | 报告 | 结论 | 关系 (c/i/u) | 动态事实 | 补全边 | 缺失 |\n\
| --- | --- | --- | --- | --- | --- | --- |\n",
        c.modules,
        c.confirmed,
        c.incorrect,
        c.unverified,
        c.relations.confirmed,
        c.relations.incorrect,
        c.relations.unverified,
        c.dynamic_facts,
        c.edges
    );
    for m in &summary.modules {
        let file = m.report.rsplit('/').next().unwrap_or(&m.report).to_string();
        out.push_str(&format!(
            "| `{}` | [{}]({}) | {} | {}/{}/{} | {} | {} | {} |\n",
            cell(&m.module),
            cell(&file),
            cell(&file),
            cell(&m.verdict),
            m.relations.confirmed,
            m.relations.incorrect,
            m.relations.unverified,
            m.dynamic_facts,
            m.edges,
            cell(&missing_cell(&m.missing)),
        ));
    }
    out
}

fn missing_cell(missing: &[String]) -> String {
    match missing.first() {
        None => "—".to_string(),
        Some(first) => format!("{}：{}", missing.len(), clamp(first, CELL_MAX)),
    }
}

/// Markdown table cell: pipes and line breaks cannot break the row.
fn cell(text: &str) -> String {
    text.trim().replace('|', "\\|").replace(['\n', '\r'], " ")
}

/// `review.json`: pretty JSON of the summary, no timestamps or session ids,
/// so an unchanged review serialises to the same bytes (draft stays a NOOP).
pub fn render_json(summary: &ReviewSummary) -> String {
    serde_json::to_string_pretty(summary).unwrap_or_default()
}

#[cfg(test)]
#[path = "report_tests.rs"]
mod tests;
