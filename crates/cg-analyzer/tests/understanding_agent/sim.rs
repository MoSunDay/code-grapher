//! Simulated `cg-repo-understanding` agent: parses the task prompt built by
//! `tasks::build` and answers it through the real tool gateway (`dispatch`),
//! the way the production agent does over HTTP (bash + curl + bearer token).
//! Review prompts are handed to the simulated reviewer (`review_sim.rs`).

use super::review_sim::{self, ReviewBehavior};
use cg_analyzer::understanding::layout;
use cg_analyzer::understanding::tasks;
use cg_analyzer::understanding::tools::{
    self, artifact, ToolContext, ToolError, ToolRequest, ToolScope,
};
use cg_core::Repo;
use libsql::Connection;
use serde_json::{json, Value};
use std::path::PathBuf;

/// How the simulated agent answers the six document task prompts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Behavior {
    /// Writes every document; after the last one it creates the missing
    /// `index.md` files and calls `finalize_artifacts` once (the skill's
    /// closing step), so the orchestrator's own finalize runs on a tree that
    /// is already mirrored.
    Write,
    /// Writes everything except `symbols.md`, for which it claims `DONE`
    /// without writing anything, and blocks `glossary.md`.
    Partial,
    /// Blocks every task without touching the staging area.
    BlockAll,
}

/// Owned material of a `ToolContext`. The context borrows from it, so it is
/// rebuilt inside every async task that needs one.
pub struct SimEnv {
    pub conn: Connection,
    pub repo: Repo,
    pub repo_root: PathBuf,
    pub feature_root: PathBuf,
    pub feature: String,
    pub staging: PathBuf,
    pub scope: ToolScope,
}

/// Header of a task prompt (`TASK:` … `REPO:`, plus `MODULE:` of review
/// prompts), its title and the rows of its list sections.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct TaskHeader {
    pub task: String,
    pub path: String,
    pub feature: String,
    pub tools: String,
    pub token: String,
    pub repo: String,
    /// `MODULE:` — only review prompts carry it.
    pub module: Option<String>,
    pub title: String,
    /// `- <module> → <doc path>` rows of `## 模块清单`.
    pub modules: Vec<(String, String)>,
    /// `- <path>` rows of `## 待评审文档` (review prompts).
    pub docs: Vec<String>,
}

impl TaskHeader {
    /// A review prompt (`TASK: review`, see `review::prompt::TASK_ID`).
    pub fn is_review(&self) -> bool {
        self.task == cg_analyzer::understanding::review::prompt::TASK_ID
    }
}

/// What the simulated agent did with one prompt.
#[derive(Debug, Default)]
pub struct SimStep {
    /// Closing `DONE` / `BLOCKED` line.
    pub reply: String,
    /// Result of `finalize_artifacts` when the agent ran it; `Err` carries
    /// the gateway error text (`<error> (<code>)`).
    pub finalize: Option<Result<Value, String>>,
}

/// Extract the header lines, the `# <title>` line and the list rows; the
/// brief and the facts/constraints/baseline sections are prose and stay unread.
pub fn parse_header(prompt: &str) -> TaskHeader {
    let mut header = TaskHeader::default();
    let mut section: Option<&str> = None;
    for line in prompt.lines() {
        if let Some(heading) = line.strip_prefix("## ") {
            section = Some(heading.trim());
            continue;
        }
        if let Some(title) = line.strip_prefix("# ") {
            header.title = title.trim().to_string();
            continue;
        }
        if let Some(row) = line.strip_prefix("- ") {
            let row = row.trim();
            match section {
                Some("模块清单") => {
                    if let Some((module, doc)) = row.split_once(" → ") {
                        header
                            .modules
                            .push((module.trim().to_string(), doc.trim().to_string()));
                    }
                }
                Some("待评审文档") => header.docs.push(row.to_string()),
                _ => {}
            }
            continue;
        }
        if section.is_some() {
            continue;
        }
        if let Some((key, value)) = line.split_once(": ") {
            let value = value.trim();
            match key {
                "TASK" => header.task = value.to_string(),
                "PATH" => header.path = value.to_string(),
                "FEATURE" => header.feature = value.to_string(),
                "TOOLS" => header.tools = value.to_string(),
                "TOKEN" => header.token = value.to_string(),
                "REPO" => header.repo = value.to_string(),
                "MODULE" => header.module = Some(value.to_string()),
                _ => {}
            }
        }
    }
    header
}

/// Answer one task prompt: run the tools against the session staging area and
/// produce the closing status line. Review prompts go to the simulated
/// reviewer (`review_sim`, review role), everything else to the document agent.
pub async fn run_task(
    env: &SimEnv,
    behavior: Behavior,
    review: ReviewBehavior,
    prompt: &str,
) -> SimStep {
    let header = parse_header(prompt);
    if header.is_review() {
        return review_sim::run(env, review, &header).await;
    }
    let ctx = ToolContext {
        conn: &env.conn,
        repo: &env.repo,
        repo_root: &env.repo_root,
        feature_root: &env.feature_root,
        feature: &env.feature,
        staging: &env.staging,
        scope: &env.scope,
    };
    let is_last = tasks::TASKS.last().map(|t| t.path) == Some(header.path.as_str());
    let blocked = |reason: &str| SimStep {
        reply: format!("BLOCKED {reason}"),
        finalize: None,
    };
    match behavior {
        Behavior::BlockAll => return blocked("模拟 agent 被配置为拒绝所有任务"),
        Behavior::Partial if header.path == "symbols.md" => {
            // Claims success without staging the document.
            return SimStep {
                reply: "DONE symbols.md".into(),
                finalize: None,
            };
        }
        Behavior::Partial if header.path == "glossary.md" => return blocked("缺少领域信息"),
        _ => {}
    }
    let mut step = write_document(&ctx, &header).await;
    if behavior == Behavior::Write && is_last {
        step.finalize = Some(finalize(&ctx).await);
    }
    step
}

/// Write the task document (plus one page per listed module) and report.
async fn write_document(ctx: &ToolContext<'_>, header: &TaskHeader) -> SimStep {
    let mut writes: Vec<(String, String)> = header
        .modules
        .iter()
        .map(|(module, doc)| (doc.clone(), document(&format!("模块 {module}"), doc)))
        .collect();
    let main = if header.modules.is_empty() {
        document(&header.title, &header.path)
    } else {
        module_index(header)
    };
    writes.push((header.path.clone(), main));
    for (path, content) in writes {
        let args = json!({ "path": path, "content": content });
        if let Err(e) = call(ctx, "write_artifact", args).await {
            return SimStep {
                reply: format!("BLOCKED write_artifact failed: {e}"),
                finalize: None,
            };
        }
    }
    SimStep {
        reply: format!("DONE {}", header.path),
        finalize: None,
    }
}

/// Closing step of the skill: every directory gets its `index.md`, then the
/// tree is validated and mirrored once by the agent itself.
async fn finalize(ctx: &ToolContext<'_>) -> Result<Value, String> {
    let staged = artifact::read_staging(ctx.staging, ctx.feature).map_err(|e| e.to_string())?;
    let prefix = format!("{}/{}/", artifact::DOCS_DIR, ctx.feature);
    let paths: Vec<String> = staged
        .iter()
        .filter_map(|(p, _)| p.strip_prefix(&prefix).map(str::to_string))
        .collect();
    for dir in layout::directories(&paths) {
        call(ctx, "ensure_index_md", json!({ "dir": dir }))
            .await
            .map_err(|e| e.to_string())?;
    }
    call(ctx, "finalize_artifacts", json!({}))
        .await
        .map_err(|e| e.to_string())
}

/// One gateway invocation through the production router.
pub(super) async fn call(
    ctx: &ToolContext<'_>,
    name: &str,
    args: Value,
) -> Result<Value, ToolError> {
    tools::dispatch(
        ctx,
        &ToolRequest {
            name: name.to_string(),
            args,
        },
    )
    .await
}

/// Shared body: long enough to never read as a placeholder and marked so the
/// test can tell agent output from the digest fallback.
const BODY: &str = "这段正文由测试中的模拟 agent 通过工具网关 `write_artifact` 写入会话暂存区，\
再由 `finalize_artifacts` 镜像到 mr 草稿分支。内容本身并不重要，但必须足够长、非空，\
并且带有可识别的标记，以便断言文档确实来自 agent 而不是 digest 回退占位。";

fn document(title: &str, path: &str) -> String {
    format!(
        "# {title}\n\n{BODY}\n\n## 说明\n\n- 文档路径：`{path}`\n- 来源：模拟 agent（`write_artifact`）\n"
    )
}

/// `modules/index.md`: the directory page linking every module document.
fn module_index(header: &TaskHeader) -> String {
    let mut out = format!("# {}\n\n{BODY}\n\n## 模块\n\n", header.title);
    for (module, doc) in &header.modules {
        let href = doc.strip_prefix("modules/").unwrap_or(doc);
        out.push_str(&format!("- [{module}]({href}) — 模块 `{module}` 的说明\n"));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use cg_analyzer::understanding::baseline::{BaselineEdge, BaselineModule};
    use cg_analyzer::understanding::review::prompt::{
        build as build_review, ReviewTask, TASK_ID as REVIEW_TASK,
    };

    #[test]
    fn header_parser_reads_lines_title_and_module_list() {
        let prompt =
            "TASK: modules\nPATH: modules/index.md\nFEATURE: f\nTOOLS: http://x/api/tools\n\
TOKEN: t0k\nREPO: demo\n\n# 模块说明\n\n写文档。\n\n## 可用事实\n- `list_modules` — 清单\n\
\n## 模块清单\n- src → modules/src/index.md\n- web → modules/web/index.md\n\
每个模块文档写入其 `<模块目录>/index.md`。\n\n## 约束\n\n- REPO: 不是头部\n";
        let h = parse_header(prompt);
        assert_eq!(h.task, "modules");
        assert_eq!(h.path, "modules/index.md");
        assert_eq!(h.feature, "f");
        assert_eq!(h.tools, "http://x/api/tools");
        assert_eq!(h.token, "t0k");
        assert_eq!(h.repo, "demo");
        assert_eq!(h.title, "模块说明");
        assert_eq!(
            h.modules,
            vec![
                ("src".to_string(), "modules/src/index.md".to_string()),
                ("web".to_string(), "modules/web/index.md".to_string())
            ]
        );
        assert_eq!(
            parse_header("TASK: overview\nPATH: overview.md\n").modules,
            Vec::new()
        );
        assert!(!h.is_review() && h.module.is_none() && h.docs.is_empty());
    }

    #[test]
    fn header_parser_reads_review_prompts_and_ignores_baseline_rows() {
        let mut baseline = BaselineModule {
            module: "src".into(),
            files: 1,
            loc: 2,
            symbols: 3,
            edges: 1,
            entry_points: 2,
            external_calls: 1,
            layers: Vec::new(),
            flows: Vec::new(),
            external: vec!["Config".into()],
            truncated: false,
            dynamic_edge_total: 1,
            dynamic_edges: Vec::new(),
        };
        baseline.dynamic_edges.push(BaselineEdge {
            from: "run".into(),
            from_file: Some("src/lib.rs".into()),
            to: "(external) visit".into(),
            callee_name: "visit".into(),
            kind: "callback".into(),
            source: "llm".into(),
            line: Some(2),
            confidence: 0.8,
        });
        let docs = vec![
            "modules/src/index.md".to_string(),
            "modules/src/chain.json".to_string(),
        ];
        let prompt = build_review(&ReviewTask {
            module: "src",
            path: "review/src.json",
            feature: "f",
            base_url: "http://x/",
            token: "review-token",
            repo_name: "demo",
            docs: &docs,
            baseline: &baseline,
        });
        let h = parse_header(&prompt);
        assert!(h.is_review());
        assert_eq!(h.task, REVIEW_TASK);
        assert_eq!(h.path, "review/src.json");
        assert_eq!(h.module.as_deref(), Some("src"));
        assert_eq!(h.token, "review-token");
        assert_eq!(h.repo, "demo");
        assert_eq!(h.title, "评审模块 src");
        assert_eq!(h.docs, docs);
        assert!(
            h.modules.is_empty(),
            "baseline flow rows are not module rows: {:?}",
            h.modules
        );
    }
}
