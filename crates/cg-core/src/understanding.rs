//! Understanding-pipeline persistence model: AST baseline, module reviews and
//! dynamic facts. Plain data only; JSON documents are carried as serialized
//! strings so the storage layer stays schema-agnostic (same convention as
//! `TaskRow.payload` / `TaskRow.result`).

use serde::{Deserialize, Serialize};

/// Sources of dynamic facts (`repo_dynamic_facts.source`).
pub mod fact_source {
    /// Dynamic edges of the persisted AST baseline (non-direct calls the
    /// index itself found, replayed into the fact set for review).
    pub const AST: &str = "ast";
    /// Asserted while reviewing the module graph against source code.
    pub const REVIEW: &str = "review";
    /// Emitted by the understanding agent's review tool calls.
    pub const AGENT: &str = "agent";
    /// Extracted by the hidden-call LLM analysis.
    pub const LLM: &str = "llm";
}

/// Graph snapshot an understanding run was reviewed against
/// (`repo_ast_baselines`, at most one row per repository).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AstBaseline {
    pub id: i64,
    pub repo_id: i64,
    /// Index run the snapshot was taken after.
    pub index_run_id: i64,
    /// Content fingerprint of the graph (stale-baseline detection).
    pub fingerprint: String,
    /// Serialized baseline document (modules / symbols / edges digest).
    pub baseline_json: String,
    pub module_count: i64,
    pub symbol_count: i64,
    pub edge_count: i64,
    pub built_at: String,
}

/// Input for `cg_db::baseline::upsert_ast_baseline`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct NewAstBaseline {
    pub repo_id: i64,
    pub index_run_id: i64,
    pub fingerprint: String,
    pub baseline_json: String,
    pub module_count: i64,
    pub symbol_count: i64,
    pub edge_count: i64,
}

/// Latest review of one repository (`repo_reviews`, keyed by `repo_id`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ReviewRow {
    pub id: i64,
    pub repo_id: i64,
    /// opencode session that produced the review.
    pub session: String,
    pub modules_reviewed: i64,
    pub confirmed: i64,
    pub incorrect: i64,
    pub unverified: i64,
    pub dynamic_facts: i64,
    pub edges_added: i64,
    /// Serialized review report document.
    pub report_json: String,
    pub created_at: String,
}

/// Input for `cg_db::reviews::upsert_review`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct NewReview {
    pub repo_id: i64,
    pub session: String,
    pub modules_reviewed: i64,
    pub confirmed: i64,
    pub incorrect: i64,
    pub unverified: i64,
    pub dynamic_facts: i64,
    pub edges_added: i64,
    pub report_json: String,
}

/// One dynamic fact about a repository (`repo_dynamic_facts`): a non-direct
/// call edge from the AST baseline, or an assertion by the review / agent /
/// LLM stages.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct DynamicFactRow {
    pub id: i64,
    pub repo_id: i64,
    /// Producer of the fact, see [`fact_source`].
    pub source: String,
    pub kind: String,
    pub subject: String,
    pub object: String,
    pub detail: Option<String>,
    pub confidence: f64,
    pub evidence: Option<String>,
    /// Module (layout path) the fact belongs to, when known.
    pub module: Option<String>,
    pub created_at: String,
}

/// Input for `cg_db::reviews::replace_dynamic_facts`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct NewDynamicFact {
    pub kind: String,
    pub subject: String,
    pub object: String,
    pub detail: Option<String>,
    pub confidence: f64,
    pub evidence: Option<String>,
    pub module: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dynamic_fact_roundtrips_through_json() {
        let fact = NewDynamicFact {
            kind: "dynamic_call".into(),
            subject: "server::boot".into(),
            object: "router::mount".into(),
            detail: Some("boxed handler".into()),
            confidence: 0.75,
            evidence: Some("crates/cg-server/src/main.rs:42".into()),
            module: Some("cg-server/src".into()),
        };
        let json = serde_json::to_string(&fact).unwrap();
        let back: NewDynamicFact = serde_json::from_str(&json).unwrap();
        assert_eq!(back, fact);
    }

    #[test]
    fn baseline_and_review_carry_raw_json_documents() {
        let baseline = NewAstBaseline {
            repo_id: 1,
            index_run_id: 7,
            fingerprint: "abc".into(),
            baseline_json: serde_json::json!({ "modules": [] }).to_string(),
            module_count: 0,
            symbol_count: 0,
            edge_count: 0,
        };
        let doc: serde_json::Value = serde_json::from_str(&baseline.baseline_json.clone()).unwrap();
        assert_eq!(doc["modules"], serde_json::json!([]));

        let review = NewReview {
            repo_id: 1,
            session: "s1".into(),
            modules_reviewed: 2,
            confirmed: 3,
            incorrect: 1,
            unverified: 4,
            dynamic_facts: 5,
            edges_added: 6,
            report_json: "{\"summary\":\"ok\"}".into(),
        };
        let json = serde_json::to_value(&review).unwrap();
        assert_eq!(
            json["report_json"],
            serde_json::json!("{\"summary\":\"ok\"}")
        );
        assert_eq!(fact_source::AST, "ast");
        assert_eq!(fact_source::REVIEW, "review");
    }
}
