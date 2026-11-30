//! Tool manifest of the gateway: the role lists, the per-role JSON manifest
//! registered on the opencoder control plane and the role check `dispatch`
//! applies before any handler runs.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

/// Which agent a session token was minted for. A role sees only its own
/// tool list; the gateway rejects every cross-role call before dispatch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolRole {
    /// The document-writing agent (`run.rs`): builds and finalizes docs.
    Production,
    /// The review agent: reads the baseline / staged artifacts and may only
    /// write `review/<slug>.json` reports.
    Review,
}

impl ToolRole {
    pub fn as_str(self) -> &'static str {
        match self {
            ToolRole::Production => "production",
            ToolRole::Review => "review",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "production" => Some(ToolRole::Production),
            "review" => Some(ToolRole::Review),
            _ => None,
        }
    }

    /// Tools this role may call (see [`PRODUCTION_TOOLS`] / [`REVIEW_TOOLS`]).
    pub fn tools(self) -> &'static [&'static str] {
        match self {
            ToolRole::Production => PRODUCTION_TOOLS,
            ToolRole::Review => REVIEW_TOOLS,
        }
    }
}

/// Tools of the production (document) agent.
pub const PRODUCTION_TOOLS: &[&str] = &[
    "repo_overview",
    "list_modules",
    "list_symbols",
    "call_chains",
    "read_file",
    "ensure_module_chain",
    "ensure_index_md",
    "write_artifact",
    "split_markdown",
    "finalize_artifacts",
];

/// Tools of the review agent: read-only graph access plus the baseline /
/// artifact readers and the single report writer.
pub const REVIEW_TOOLS: &[&str] = &[
    "repo_overview",
    "list_modules",
    "list_symbols",
    "call_chains",
    "read_file",
    "read_ast_baseline",
    "read_artifact",
    "write_review_report",
];

/// Every tool exposed by the gateway, in manifest order: the production
/// tools followed by the review-only ones (union of both role lists).
pub const TOOL_NAMES: &[&str] = &[
    "repo_overview",
    "list_modules",
    "list_symbols",
    "call_chains",
    "read_file",
    "ensure_module_chain",
    "ensure_index_md",
    "write_artifact",
    "split_markdown",
    "finalize_artifacts",
    "read_ast_baseline",
    "read_artifact",
    "write_review_report",
];

/// True when `role` may call `name`; unknown names are never allowed.
pub fn allowed(role: ToolRole, name: &str) -> bool {
    role.tools().contains(&name)
}

/// JSON manifest of the production agent (the default role); used for
/// registration and for the MCP bridge.
pub fn manifest() -> Value {
    manifest_for(ToolRole::Production)
}

/// JSON manifest listing only the tools of `role`, in manifest order.
pub fn manifest_for(role: ToolRole) -> Value {
    let tools: Vec<Value> = role
        .tools()
        .iter()
        .map(|name| json!({ "name": name, "description": describe(name) }))
        .collect();
    json!({
        "schema": "code-grapher/understanding/tools/1",
        "transport": "http",
        "role": role.as_str(),
        "tools": tools,
    })
}

fn describe(name: &str) -> &'static str {
    match name {
        "repo_overview" => "Bounded repository digest: size, languages, largest files.",
        "list_modules" => "Modules derived from indexed paths, with suggested doc paths.",
        "list_symbols" => "Symbols filtered by module, file, kind and keyword.",
        "call_chains" => "Call edges of one module or symbol.",
        "read_file" => "Bounded head (<=32 KiB) of an indexed file.",
        "ensure_module_chain" => "Deterministically write modules/<m>/chain.json.",
        "ensure_index_md" => "Write a directory index.md when it is missing.",
        "write_artifact" => "Write one markdown/JSON artifact into the staging area.",
        "split_markdown" => "Split an over-long document at the 400-line limit.",
        "finalize_artifacts" => "Validate the tree and mirror it to the feature draft.",
        "read_ast_baseline" => {
            "Persisted AST baseline of the repo (modules, flows, dynamic edges)."
        }
        "read_artifact" => "Bounded read of one file staged in this session.",
        "write_review_report" => "Write one module review report to review/<slug>.json.",
        _ => "",
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    fn names_of(manifest: &Value) -> Vec<&str> {
        manifest["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap())
            .collect()
    }

    #[test]
    fn manifest_defaults_to_the_production_role() {
        let m = manifest();
        assert_eq!(names_of(&m), PRODUCTION_TOOLS);
        assert_eq!(m["role"], "production");
        assert_eq!(m["schema"], "code-grapher/understanding/tools/1");
        for t in m["tools"].as_array().unwrap() {
            assert!(!t["description"].as_str().unwrap().is_empty());
        }
    }

    #[test]
    fn review_manifest_lists_only_review_tools() {
        let m = manifest_for(ToolRole::Review);
        assert_eq!(names_of(&m), REVIEW_TOOLS);
        assert_eq!(m["role"], "review");
        assert!(names_of(&m).contains(&"read_ast_baseline"));
        assert!(!names_of(&m).contains(&"write_artifact"));
    }

    #[test]
    fn tool_names_are_the_union_of_both_roles() {
        let mut union: Vec<&str> = PRODUCTION_TOOLS.to_vec();
        for n in REVIEW_TOOLS {
            if !union.contains(n) {
                union.push(n);
            }
        }
        assert_eq!(TOOL_NAMES, union.as_slice());
        let mut unique = std::collections::BTreeSet::new();
        for n in TOOL_NAMES {
            assert!(unique.insert(*n), "duplicate tool {n}");
        }
    }

    #[test]
    fn roles_are_disjoint_where_they_must_be() {
        assert!(allowed(ToolRole::Production, "write_artifact"));
        assert!(!allowed(ToolRole::Review, "write_artifact"));
        assert!(!allowed(ToolRole::Production, "write_review_report"));
        assert!(allowed(ToolRole::Review, "write_review_report"));
        for shared in ["read_file", "repo_overview", "list_symbols"] {
            assert!(allowed(ToolRole::Production, shared) && allowed(ToolRole::Review, shared));
        }
        assert!(!allowed(ToolRole::Production, "nope"));
        assert_eq!(ToolRole::parse(" Review "), Some(ToolRole::Review));
        assert_eq!(ToolRole::parse("bogus"), None);
        assert_eq!(ToolRole::Production.as_str(), "production");
    }
}
