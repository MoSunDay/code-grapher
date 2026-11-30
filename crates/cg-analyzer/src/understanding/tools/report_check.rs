//! Field-level validators shared by the report schema: key whitelisting,
//! bounded text and numeric fields. Pure functions over `serde_json` maps;
//! every violation is an `invalid_report` tool error.

use super::report::MAX_TEXT;
use super::ToolError;
use serde_json::{Map, Value};

pub(super) fn invalid(error: impl Into<String>) -> ToolError {
    ToolError::new(
        "invalid_report",
        error,
        "fix the report to match schema code-grapher/understanding/review-report/1 and write it again",
    )
}

pub(super) fn check_keys(obj: &Map<String, Value>, allowed: &[&str]) -> Result<(), ToolError> {
    match obj.keys().find(|k| !allowed.contains(&k.as_str())) {
        Some(k) => Err(invalid(format!(
            "unknown field {k:?}; allowed: {allowed:?}"
        ))),
        None => Ok(()),
    }
}

/// Non-blank string of at most `max` chars; absent / null -> `Ok(None)`.
pub(super) fn text_of(
    obj: &Map<String, Value>,
    key: &str,
    max: usize,
) -> Result<Option<String>, ToolError> {
    match obj.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) if s.trim().is_empty() => {
            Err(invalid(format!("{key} must not be blank")))
        }
        Some(Value::String(s)) if s.len() > max => Err(invalid(format!(
            "{key} exceeds {max} chars ({}); shorten it",
            s.len()
        ))),
        Some(Value::String(s)) => Ok(Some(s.clone())),
        Some(_) => Err(invalid(format!("{key} must be a string"))),
    }
}

/// Optional string of at most `max` chars (prose may be blank).
pub(super) fn optional_text(
    obj: &Map<String, Value>,
    key: &str,
    max: usize,
) -> Result<Option<String>, ToolError> {
    match obj.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) if s.len() <= max => Ok(Some(s.clone())),
        Some(Value::String(s)) => Err(invalid(format!(
            "{key} exceeds {max} chars ({}); shorten it",
            s.len()
        ))),
        Some(_) => Err(invalid(format!("{key} must be a string"))),
    }
}

pub(super) fn required_text(obj: &Map<String, Value>, key: &str) -> Result<String, ToolError> {
    text_of(obj, key, MAX_TEXT)?.ok_or_else(|| invalid(format!("{key} is required")))
}

pub(super) fn array<'a>(
    obj: &'a Map<String, Value>,
    key: &str,
    max: usize,
) -> Result<&'a [Value], ToolError> {
    match obj.get(key) {
        None | Some(Value::Null) => Ok(&[]),
        Some(Value::Array(rows)) if rows.len() <= max => Ok(rows),
        Some(Value::Array(rows)) => {
            Err(invalid(format!("{key} has {} entries > {max}", rows.len())))
        }
        Some(_) => Err(invalid(format!("{key} must be an array"))),
    }
}

pub(super) fn confidence(obj: &Map<String, Value>) -> Result<f64, ToolError> {
    match obj.get("confidence").and_then(Value::as_f64) {
        Some(c) if (0.0..=1.0).contains(&c) => Ok(c),
        Some(c) => Err(invalid(format!("confidence must be within 0..=1, got {c}"))),
        None => Err(invalid("confidence must be a number within 0..=1")),
    }
}

pub(super) fn line_of(obj: &Map<String, Value>) -> Result<Option<i64>, ToolError> {
    match obj.get("line") {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Number(n)) if n.as_i64().is_some_and(|l| l >= 1) => Ok(n.as_i64()),
        Some(_) => Err(invalid("line must be a positive 1-based integer")),
    }
}
