//! Schema of a review report (`code-grapher/understanding/review-report/1`)
//! and its pure validator. Only validated, typed documents are ever written
//! by `write_review_report`, so the staging area never sees unreviewed keys.
//!
//! A report carries the module verdict, one verdict per checked relation
//! (`verdicts[]`), the dynamic facts the reviewer asserts and the
//! evidence-backed completion edges (`caller_qual` / `callee_name`).

use super::report_check::{
    array, check_keys, confidence, invalid, line_of, optional_text, required_text, text_of,
};
use super::slug::{slug_of, valid_slug};
use super::{str_arg, ToolError};
use cg_core::EdgeKind;
use serde::Serialize;
use serde_json::{Map, Value};

/// Schema identifier of a review report document.
pub const REPORT_SCHEMA: &str = "code-grapher/understanding/review-report/1";
/// Staging directory (below `docs/<feature>/`) reports are written to.
pub const REPORT_DIR: &str = "review";
/// Verdicts (module level and per relation).
pub const VERDICTS: &[&str] = &["confirmed", "incorrect", "unverified"];
/// Dynamic fact kinds: the relations the AST parser cannot produce.
pub const FACT_KINDS: &[&str] = &[
    "dynamic_method",
    "callback",
    "fn_ptr",
    "macro",
    "interface",
    "closure",
    "other",
];
/// Bounds of one report.
pub const MAX_FACTS: usize = 200;
pub const MAX_EDGES: usize = 200;
pub const MAX_VERDICTS: usize = 200;
pub const MAX_MISSING: usize = 100;
/// Max chars of identifiers, evidence and slugs.
pub const MAX_TEXT: usize = 512;
/// Max chars of `detail` / `summary` / `note`.
pub const MAX_DETAIL: usize = 2048;

const REPORT_KEYS: &[&str] = &[
    "schema",
    "module",
    "verdict",
    "verdicts",
    "summary",
    "dynamic_facts",
    "edges",
    "missing",
];
const VERDICT_KEYS: &[&str] = &["relation", "caller_qual", "callee_name", "verdict", "note"];
const FACT_KEYS: &[&str] = &[
    "kind",
    "subject",
    "object",
    "detail",
    "confidence",
    "evidence",
    "line",
];
const EDGE_KEYS: &[&str] = &[
    "caller_qual",
    "from",
    "callee_name",
    "to",
    "kind",
    "detail",
    "confidence",
    "evidence",
    "line",
];

/// One relation checked by the reviewer: the relation as named by the
/// document, the symbols it connects and the verdict with its reasoning.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct ReviewVerdict {
    /// Relation text (`<caller> -> <callee>` unless the report names one).
    pub relation: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub caller_qual: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub callee_name: Option<String>,
    pub verdict: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// One dynamic fact asserted by the reviewer (maps to `NewDynamicFact`).
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct ReviewFact {
    pub kind: String,
    pub subject: String,
    pub object: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    pub confidence: f64,
    /// Where the fact was observed (`<path>:<line>` plus a short reason).
    pub evidence: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub line: Option<i64>,
}

/// One call edge asserted by the reviewer (maps to `NewEdge`, source `review`).
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct ReviewEdge {
    /// Caller qual path (`caller_qual`; `from` is accepted as an alias).
    pub caller_qual: String,
    /// Callee name or qual path (`callee_name`; `to` is accepted as an alias).
    pub callee_name: String,
    pub kind: String,
    pub confidence: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub evidence: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub line: Option<i64>,
}

/// A validated review report (only these fields are ever written).
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct ReviewReport {
    pub schema: String,
    pub module: String,
    pub verdict: String,
    pub verdicts: Vec<ReviewVerdict>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    pub dynamic_facts: Vec<ReviewFact>,
    pub edges: Vec<ReviewEdge>,
    pub missing: Vec<String>,
}

/// `review/<slug>.json`; the slug is derived injectively from the module.
pub fn report_path(module: &str) -> Result<String, ToolError> {
    let slug = slug_of(module).ok_or_else(|| {
        ToolError::bad_request(format!("cannot derive a file name from module {module:?}"))
    })?;
    Ok(format!("{REPORT_DIR}/{slug}.json"))
}

/// Only `review/<slug>.json` is writable by the review role.
pub fn validate_report_path(path: &str) -> Result<String, ToolError> {
    let Some(rest) = path.strip_prefix("review/") else {
        return Err(invalid("path must be review/<slug>.json"));
    };
    match rest.strip_suffix(".json").filter(|s| valid_slug(s)) {
        Some(slug) => Ok(format!("{REPORT_DIR}/{slug}.json")),
        None => Err(invalid(format!(
            "path must be review/<slug>.json with a plain slug, got {path:?}"
        ))),
    }
}

/// Validate the `write_review_report` arguments: the report object (or JSON
/// string under `content`) and the optional `path`, which must be the path
/// derived from `module`. Returns the relative path and the typed report.
pub fn validate_report(args: &Value) -> Result<(String, ReviewReport), ToolError> {
    let raw = report_value(args)?;
    let obj = raw
        .as_object()
        .ok_or_else(|| invalid("report must be a JSON object"))?;
    check_keys(obj, REPORT_KEYS)?;
    let schema = required_text(obj, "schema")?;
    if schema != REPORT_SCHEMA {
        return Err(invalid(format!(
            "schema must be {REPORT_SCHEMA:?}, got {schema:?}"
        )));
    }
    let module = required_text(obj, "module")?;
    let verdict = required_text(obj, "verdict")?;
    if !VERDICTS.contains(&verdict.as_str()) {
        return Err(invalid(format!(
            "verdict must be one of {VERDICTS:?}, got {verdict:?}"
        )));
    }
    let verdicts = array(obj, "verdicts", MAX_VERDICTS)?
        .iter()
        .map(validate_verdict)
        .collect::<Result<Vec<_>, _>>()?;
    let facts = array(obj, "dynamic_facts", MAX_FACTS)?
        .iter()
        .map(validate_fact)
        .collect::<Result<Vec<_>, _>>()?;
    let edges = array(obj, "edges", MAX_EDGES)?
        .iter()
        .map(validate_edge)
        .collect::<Result<Vec<_>, _>>()?;
    let missing = array(obj, "missing", MAX_MISSING)?
        .iter()
        .map(|v| match v {
            Value::String(s) if !s.trim().is_empty() && s.len() <= MAX_TEXT => Ok(s.clone()),
            _ => Err(invalid("missing entries must be non-empty strings")),
        })
        .collect::<Result<Vec<_>, _>>()?;
    let derived = report_path(&module)?;
    let path = match str_arg(args, "path")? {
        Some(p) => {
            let given = validate_report_path(&p)?;
            if given != derived {
                return Err(invalid(format!(
                    "path must be {derived:?} (derived from module {module:?}), got {given:?}"
                )));
            }
            given
        }
        None => derived,
    };
    Ok((
        path,
        ReviewReport {
            schema,
            module,
            verdict,
            verdicts,
            summary: optional_text(obj, "summary", MAX_DETAIL)?,
            dynamic_facts: facts,
            edges,
            missing,
        },
    ))
}

/// `report` object, or `content` holding the JSON text.
fn report_value(args: &Value) -> Result<Value, ToolError> {
    match args.get("report") {
        Some(v @ Value::Object(_)) => Ok(v.clone()),
        Some(Value::String(s)) => parse_json(s),
        Some(_) => Err(invalid("report must be a JSON object")),
        None => match str_arg(args, "content")? {
            Some(s) => parse_json(&s),
            None => Err(ToolError::bad_request("report is required")),
        },
    }
}

fn parse_json(s: &str) -> Result<Value, ToolError> {
    serde_json::from_str(s).map_err(|e| invalid(format!("report is not valid JSON: {e}")))
}

fn validate_verdict(v: &Value) -> Result<ReviewVerdict, ToolError> {
    let obj = v
        .as_object()
        .ok_or_else(|| invalid("verdicts entries must be objects"))?;
    check_keys(obj, VERDICT_KEYS)?;
    let verdict = required_text(obj, "verdict")?;
    if !VERDICTS.contains(&verdict.as_str()) {
        return Err(invalid(format!(
            "verdict must be one of {VERDICTS:?}, got {verdict:?}"
        )));
    }
    let caller_qual = text_of(obj, "caller_qual", MAX_TEXT)?;
    let callee_name = text_of(obj, "callee_name", MAX_TEXT)?;
    let relation = match text_of(obj, "relation", MAX_TEXT)? {
        Some(relation) => relation,
        None => match (&caller_qual, &callee_name) {
            (Some(caller), Some(callee)) => format!("{caller} -> {callee}"),
            _ => {
                return Err(invalid(
                    "verdicts entries need relation, or caller_qual and callee_name",
                ))
            }
        },
    };
    Ok(ReviewVerdict {
        relation,
        caller_qual,
        callee_name,
        verdict,
        note: optional_text(obj, "note", MAX_DETAIL)?,
    })
}

fn validate_fact(v: &Value) -> Result<ReviewFact, ToolError> {
    let obj = v
        .as_object()
        .ok_or_else(|| invalid("dynamic_facts entries must be objects"))?;
    check_keys(obj, FACT_KEYS)?;
    let kind = required_text(obj, "kind")?;
    if !FACT_KINDS.contains(&kind.as_str()) {
        return Err(invalid(format!(
            "fact kind must be one of {FACT_KINDS:?}, got {kind:?}"
        )));
    }
    Ok(ReviewFact {
        kind,
        subject: required_text(obj, "subject")?,
        object: required_text(obj, "object")?,
        detail: optional_text(obj, "detail", MAX_DETAIL)?,
        confidence: confidence(obj)?,
        evidence: required_text(obj, "evidence")?,
        line: line_of(obj)?,
    })
}

fn validate_edge(v: &Value) -> Result<ReviewEdge, ToolError> {
    let obj = v
        .as_object()
        .ok_or_else(|| invalid("edges entries must be objects"))?;
    check_keys(obj, EDGE_KEYS)?;
    let kind = required_text(obj, "kind")?;
    if EdgeKind::parse(&kind).is_none() {
        return Err(invalid(format!(
            "edge kind must be an edge kind, got {kind:?}"
        )));
    }
    let caller_qual = edge_end(obj, "caller_qual", "from")?
        .ok_or_else(|| invalid("caller_qual (or from) is required"))?;
    let callee_name = edge_end(obj, "callee_name", "to")?
        .ok_or_else(|| invalid("callee_name (or to) is required"))?;
    Ok(ReviewEdge {
        caller_qual,
        callee_name,
        kind,
        confidence: confidence(obj)?,
        evidence: optional_text(obj, "evidence", MAX_TEXT)?,
        detail: optional_text(obj, "detail", MAX_DETAIL)?,
        line: line_of(obj)?,
    })
}

/// A field with a legacy alias (`from` / `to`); both present must agree.
fn edge_end(
    obj: &Map<String, Value>,
    primary_key: &str,
    alias_key: &str,
) -> Result<Option<String>, ToolError> {
    let primary = text_of(obj, primary_key, MAX_TEXT)?;
    let alias = text_of(obj, alias_key, MAX_TEXT)?;
    match (primary, alias) {
        (Some(a), Some(b)) if a != b => Err(invalid(format!(
            "{primary_key:?} and {alias_key:?} disagree; write only one of them"
        ))),
        (Some(a), _) | (_, Some(a)) => Ok(Some(a)),
        (None, None) => Ok(None),
    }
}

/// A well-formed report used by the review tool tests.
#[cfg(test)]
pub(crate) fn sample_report() -> Value {
    serde_json::json!({
        "schema": REPORT_SCHEMA,
        "module": "crates/cg-core",
        "verdict": "confirmed",
        "verdicts": [{
            "relation": "cg_core::parser::walk -> cg_core::parser::Symbol::new",
            "caller_qual": "cg_core::parser::walk",
            "callee_name": "Symbol::new",
            "verdict": "confirmed",
            "note": "constructor call matches parser.rs:42"
        }],
        "summary": "flows match the source",
        "dynamic_facts": [{
            "kind": "callback",
            "subject": "cg_core::parser::walk",
            "object": "visitor",
            "detail": "boxed handler",
            "confidence": 0.9,
            "evidence": "crates/cg-core/src/parser.rs:42",
            "line": 42
        }],
        "edges": [{
            "caller_qual": "cg_core::parser::walk",
            "callee_name": "visit_fn",
            "kind": "fn_ptr",
            "confidence": 0.8, "line": 43
        }],
        "missing": ["docs for web/src"]
    })
}

#[cfg(test)]
#[path = "report_tests.rs"]
mod tests;
