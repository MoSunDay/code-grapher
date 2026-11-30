//! Domain model shared across code-grapher crates.
//! Plain data + enums + conversions only; no behaviour, no mutation.

use serde::{Deserialize, Serialize};

/// Repository lifecycle states (repositories.status column values).
pub mod repo_status {
    pub const CLONING: &str = "cloning";
    pub const READY: &str = "ready";
    pub const FAILED: &str = "failed";
}

fn default_repo_status() -> String {
    repo_status::READY.into()
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Hash)]
pub struct Repo {
    pub id: i64,
    pub path: String,
    pub name: String,
    pub git_url: Option<String>,
    pub created_at: String,
    /// Lifecycle: `cloning` (background git clone running) | `ready` | `failed`.
    #[serde(default = "default_repo_status")]
    pub status: String,
    /// Last clone/registration failure reason, when status = failed.
    #[serde(default)]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct FileRow {
    pub id: i64,
    pub repo_id: i64,
    pub path: String,
    pub lang: Option<String>,
    pub hash: Option<String>,
    pub mtime: i64,
    pub loc: i64,
    pub parsed_at: Option<String>,
    #[serde(default)]
    pub symbol_count: i64,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum SymbolKind {
    Function,
    Method,
    Closure,
    Struct,
    Enum,
    Trait,
    Type,
    Const,
    Static,
    Macro,
    Impl,
    Mod,
}

impl SymbolKind {
    pub fn as_str(self) -> &'static str {
        match self {
            SymbolKind::Function => "function",
            SymbolKind::Method => "method",
            SymbolKind::Closure => "closure",
            SymbolKind::Struct => "struct",
            SymbolKind::Enum => "enum",
            SymbolKind::Trait => "trait",
            SymbolKind::Type => "type",
            SymbolKind::Const => "const",
            SymbolKind::Static => "static",
            SymbolKind::Macro => "macro",
            SymbolKind::Impl => "impl",
            SymbolKind::Mod => "mod",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "function" => SymbolKind::Function,
            "method" => SymbolKind::Method,
            "closure" => SymbolKind::Closure,
            "struct" => SymbolKind::Struct,
            "enum" => SymbolKind::Enum,
            "trait" => SymbolKind::Trait,
            "type" => SymbolKind::Type,
            "const" => SymbolKind::Const,
            "static" => SymbolKind::Static,
            "macro" => SymbolKind::Macro,
            "impl" => SymbolKind::Impl,
            "mod" => SymbolKind::Mod,
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SymbolRow {
    pub id: i64,
    pub repo_id: i64,
    pub file_id: i64,
    pub kind: SymbolKind,
    pub name: String,
    pub qual_path: String,
    pub start_line: i64,
    pub end_line: i64,
    pub parent_id: Option<i64>,
    pub is_pub: bool,
    /// Joined from files table for convenience.
    #[serde(default)]
    pub file_path: Option<String>,
}

/// Symbol as produced by the parser, before DB insertion.
#[derive(Debug, Clone, PartialEq)]
pub struct ParsedSymbol {
    pub kind: SymbolKind,
    pub name: String,
    pub qual_path: String,
    pub start_line: i64,
    pub end_line: i64,
    /// Qual path of the enclosing symbol, if any.
    pub parent_qual: Option<String>,
    pub is_pub: bool,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum EdgeKind {
    DirectFn,
    DynamicMethod,
    Callback,
    FnPtr,
    Macro,
}

impl EdgeKind {
    pub fn as_str(self) -> &'static str {
        match self {
            EdgeKind::DirectFn => "direct_fn",
            EdgeKind::DynamicMethod => "dynamic_method",
            EdgeKind::Callback => "callback",
            EdgeKind::FnPtr => "fn_ptr",
            EdgeKind::Macro => "macro",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "direct_fn" => EdgeKind::DirectFn,
            "dynamic_method" => EdgeKind::DynamicMethod,
            "callback" => EdgeKind::Callback,
            "fn_ptr" => EdgeKind::FnPtr,
            "macro" => EdgeKind::Macro,
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum EdgeSource {
    Ast,
    Llm,
    /// Edge asserted during an understanding review (human or agent confirmed).
    Review,
}

impl EdgeSource {
    pub fn as_str(self) -> &'static str {
        match self {
            EdgeSource::Ast => "ast",
            EdgeSource::Llm => "llm",
            EdgeSource::Review => "review",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "ast" => EdgeSource::Ast,
            "llm" => EdgeSource::Llm,
            "review" => EdgeSource::Review,
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct EdgeRow {
    pub id: i64,
    pub repo_id: i64,
    pub caller_id: i64,
    pub callee_id: Option<i64>,
    pub callee_name: String,
    pub kind: EdgeKind,
    pub source: EdgeSource,
    pub confidence: f64,
    pub evidence: Option<String>,
    pub task_id: Option<i64>,
    /// 1-based source line of the call site, when known.
    #[serde(default)]
    pub line: Option<i64>,
}

/// Edge ready for insertion: caller already resolved to a symbol id.
#[derive(Debug, Clone, PartialEq)]
pub struct NewEdge {
    pub caller_id: i64,
    pub callee_name: String,
    pub kind: EdgeKind,
    pub source: EdgeSource,
    pub confidence: f64,
    pub evidence: Option<String>,
    pub task_id: Option<i64>,
    /// 1-based source line of the call site, when known.
    pub line: Option<i64>,
}

/// Call site as produced by the parser (caller referenced by qual path).
#[derive(Debug, Clone, PartialEq)]
pub struct ParsedCall {
    pub caller_qual: String,
    pub callee_name: String,
    pub kind: EdgeKind,
    pub line: i64,
    pub source: EdgeSource,
    pub confidence: f64,
    pub evidence: Option<String>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TaskStatus {
    Pending,
    Running,
    Done,
    Failed,
}

impl TaskStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            TaskStatus::Pending => "pending",
            TaskStatus::Running => "running",
            TaskStatus::Done => "done",
            TaskStatus::Failed => "failed",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "pending" => TaskStatus::Pending,
            "running" => TaskStatus::Running,
            "done" => TaskStatus::Done,
            "failed" => TaskStatus::Failed,
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TaskRow {
    pub id: i64,
    pub repo_id: i64,
    pub r#type: String,
    pub target_symbol_id: Option<i64>,
    pub payload: Option<String>,
    pub status: TaskStatus,
    pub attempts: i64,
    pub result: Option<String>,
    pub error: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct RunRow {
    pub id: i64,
    pub repo_id: i64,
    pub started_at: String,
    pub finished_at: Option<String>,
    pub trigger: String,
    pub files_changed: i64,
    pub symbols: i64,
    pub edges: i64,
    pub duration_ms: Option<i64>,
    pub status: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edge_source_as_str_roundtrips() {
        for s in [EdgeSource::Ast, EdgeSource::Llm, EdgeSource::Review] {
            assert_eq!(EdgeSource::parse(s.as_str()), Some(s));
        }
        assert_eq!(EdgeSource::Review.as_str(), "review");
        assert_eq!(EdgeSource::parse("Review"), None);
        assert_eq!(EdgeSource::parse(""), None);
    }

    #[test]
    fn edge_source_serializes_snake_case() {
        assert_eq!(
            serde_json::to_string(&EdgeSource::Review).unwrap(),
            "\"review\""
        );
        let back: EdgeSource = serde_json::from_str("\"review\"").unwrap();
        assert_eq!(back, EdgeSource::Review);
        let legacy: EdgeSource = serde_json::from_str("\"llm\"").unwrap();
        assert_eq!(legacy, EdgeSource::Llm);
    }

    #[test]
    fn edge_rows_carry_optional_line() {
        let edge = EdgeRow {
            id: 1,
            repo_id: 1,
            caller_id: 2,
            callee_id: None,
            callee_name: "g".into(),
            kind: EdgeKind::DirectFn,
            source: EdgeSource::Review,
            confidence: 0.9,
            evidence: None,
            task_id: None,
            line: Some(12),
        };
        let json = serde_json::to_value(&edge).unwrap();
        assert_eq!(json["line"], serde_json::json!(12));
        assert_eq!(json["source"], serde_json::json!("review"));
        // payloads produced before the column existed still deserialize
        let legacy = serde_json::json!({
            "id": 1, "repo_id": 1, "caller_id": 2, "callee_id": null,
            "callee_name": "g", "kind": "direct_fn", "source": "ast",
            "confidence": 1.0, "evidence": null, "task_id": null
        });
        let row: EdgeRow = serde_json::from_value(legacy).unwrap();
        assert_eq!(row.line, None);
    }
}
