//! Invariants of a generated document tree, checked before anything is
//! mirrored onto the feature draft.

use crate::understanding::layout::{self, INDEX_FILE};
use serde::Serialize;

/// Maximum depth of the artifact tree (defensive; mirrors feature rules).
pub const MAX_DEPTH: usize = 16;

/// One rule violation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Violation {
    /// Stable machine-readable code (see `docs/understanding.md`).
    pub code: &'static str,
    pub path: String,
    pub message: String,
    pub hint: String,
}

/// Required top-level documents of every generated feature.
pub const REQUIRED_DOCS: &[&str] = &[
    "overview.md",
    "architecture.md",
    "modules/index.md",
    "symbols.md",
    "call-graph.md",
    "glossary.md",
];

/// Validate the artifact tree rooted at `docs/<feature>/`.
pub fn validate_tree(feature: &str, files: &[(String, String)]) -> Result<(), Vec<Violation>> {
    let prefix = format!("docs/{feature}/");
    let mut v: Vec<Violation> = Vec::new();
    let mut paths: Vec<String> = Vec::new();

    for (path, content) in files {
        let Some(rel) = path.strip_prefix(&prefix) else {
            v.push(bad_path(
                path,
                "outside feature namespace",
                &format!("use {prefix}…"),
            ));
            continue;
        };
        if let Some(reason) = path_problem(rel) {
            v.push(bad_path(
                path,
                reason,
                "use a plain relative path under docs/<feature>/",
            ));
            continue;
        }
        paths.push(rel.to_string());
        if content.trim().is_empty() {
            v.push(Violation {
                code: "empty_file",
                path: path.clone(),
                message: "file is empty".into(),
                hint: "write at least a heading and one paragraph".into(),
            });
        }
        if path.ends_with(".md") {
            let lines = layout::count_lines(content);
            if lines > layout::MAX_LINES {
                v.push(Violation {
                    code: "too_many_lines",
                    path: path.clone(),
                    message: format!("{lines} lines > {}", layout::MAX_LINES),
                    hint: "call split_markdown to cut it at H2/H3/paragraph boundaries".into(),
                });
            }
        }
        if path.ends_with("chain.json") {
            if let Err(e) = validate_chain(content) {
                v.push(Violation {
                    code: "invalid_chain",
                    path: path.clone(),
                    message: e,
                    hint: "chain.json must be produced by ensure_module_chain".into(),
                });
            }
        }
    }

    for dir in layout::directories(&paths) {
        let index = if dir.is_empty() {
            format!("{prefix}{INDEX_FILE}")
        } else {
            format!("{prefix}{dir}/{INDEX_FILE}")
        };
        if !files.iter().any(|(p, _)| *p == index) {
            v.push(Violation {
                code: "missing_index",
                path: index,
                message: "directory has no index.md".into(),
                hint: "call ensure_index_md for every directory".into(),
            });
            continue;
        }
        let content = files
            .iter()
            .find(|(p, _)| *p == index)
            .map(|(_, c)| c.as_str())
            .unwrap_or("");
        let rows = content
            .lines()
            .filter(|l| l.starts_with("- [") && !l.contains("返回上级"))
            .count();
        if rows > layout::MAX_OBJECTS {
            v.push(Violation {
                code: "too_many_objects",
                path: index,
                message: format!("{rows} objects > {}", layout::MAX_OBJECTS),
                hint: "group the directory into sub-directories of at most 10 objects".into(),
            });
        }
    }

    for req in REQUIRED_DOCS {
        let path = format!("{prefix}{req}");
        if !files.iter().any(|(p, _)| *p == path) {
            v.push(Violation {
                code: "missing_required",
                path,
                message: format!("required document {req} is absent"),
                hint: "generate the six standard documents".into(),
            });
        }
    }

    if v.is_empty() {
        Ok(())
    } else {
        Err(v)
    }
}

/// Parse and sanity-check one `chain.json` document.
pub fn validate_chain(content: &str) -> Result<(), String> {
    let value: serde_json::Value =
        serde_json::from_str(content).map_err(|e| format!("invalid JSON: {e}"))?;
    let schema = value
        .get("schema")
        .and_then(|s| s.as_str())
        .ok_or_else(|| "missing schema".to_string())?;
    if schema != crate::understanding::chain::SCHEMA {
        return Err(format!("unexpected schema {schema}"));
    }
    for key in ["module", "stats", "layers", "entry_points", "flows"] {
        if value.get(key).is_none() {
            return Err(format!("missing field {key}"));
        }
    }
    Ok(())
}

fn path_problem(rel: &str) -> Option<&'static str> {
    if rel.is_empty() || rel.starts_with('/') || rel.ends_with('/') {
        return Some("empty or absolute path");
    }
    if rel.split('/').count() > MAX_DEPTH {
        return Some("path too deep");
    }
    for part in rel.split('/') {
        if part.is_empty() || part == "." || part == ".." {
            return Some("empty or relative path component");
        }
        if part == "_changelog" || part == ".git" || part.ends_with(".lock") {
            return Some("reserved path component");
        }
        if part.chars().any(|c| c.is_control()) {
            return Some("control character in path");
        }
    }
    None
}

fn bad_path(path: &str, reason: &str, hint: &str) -> Violation {
    Violation {
        code: "bad_path",
        path: path.to_string(),
        message: reason.to_string(),
        hint: hint.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tree() -> Vec<(String, String)> {
        let mut f: Vec<(String, String)> = REQUIRED_DOCS
            .iter()
            .map(|d| (format!("docs/f/{d}"), "# doc\n\nbody\n".to_string()))
            .collect();
        f.push((
            "docs/f/index.md".into(),
            "# root\n\n- [overview](overview.md)\n".into(),
        ));
        f
    }

    #[test]
    fn accepts_a_complete_tree() {
        assert!(validate_tree("f", &tree()).is_ok());
    }

    #[test]
    fn rejects_missing_index_and_required_docs() {
        let mut files = tree();
        files.retain(|(p, _)| p != "docs/f/index.md" && p != "docs/f/overview.md");
        let errs = validate_tree("f", &files).unwrap_err();
        assert!(errs.iter().any(|e| e.code == "missing_index"));
        assert!(errs.iter().any(|e| e.code == "missing_required"));
    }

    #[test]
    fn rejects_path_traversal_and_reserved_names() {
        let files = vec![
            (
                "docs/f/../secret.md".to_string(),
                "# x\n\nbody\n".to_string(),
            ),
            (
                "docs/f/_changelog/a.md".to_string(),
                "# x\n\nbody\n".to_string(),
            ),
        ];
        let errs = validate_tree("f", &files).unwrap_err();
        assert!(errs.iter().filter(|e| e.code == "bad_path").count() >= 2);
    }

    #[test]
    fn rejects_oversized_markdown_and_bad_chain() {
        let long: String = (0..401).map(|i| format!("l{i}\n")).collect();
        let mut files = tree();
        files.retain(|(p, _)| p != "docs/f/modules/index.md");
        files.push(("docs/f/modules/a/chain.json".into(), "{}".into()));
        files.push(("docs/f/modules/a.md".into(), long));
        files.push(("docs/f/modules/index.md".into(), "# m\n".into()));
        files.push(("docs/f/modules/a/index.md".into(), "# a\n".into()));
        let errs = validate_tree("f", &files).unwrap_err();
        assert!(errs.iter().any(|e| e.code == "too_many_lines"));
        assert!(errs.iter().any(|e| e.code == "invalid_chain"));
    }

    #[test]
    fn rejects_index_with_too_many_objects() {
        let rows: String = (0..11).map(|i| format!("- [t{i}](t{i}.md)\n")).collect();
        let mut files = tree();
        files.retain(|(p, _)| p != "docs/f/modules/index.md");
        files.push(("docs/f/modules/index.md".into(), format!("# m\n\n{rows}")));
        files.push(("docs/f/modules/chain.json".into(), "{}".into()));
        let errs = validate_tree("f", &files).unwrap_err();
        assert!(errs.iter().any(|e| e.code == "too_many_objects"));
    }
}
