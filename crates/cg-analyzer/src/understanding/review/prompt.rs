//! Review task prompt: the six-line machine header of the document tasks
//! (`tasks::build`) carrying the **review** token, a `MODULE:` line, the
//! staged documents to check and an inline summary of the module's AST
//! baseline — so the reviewer needs fewer `read_ast_baseline` calls.

use crate::understanding::baseline::BaselineModule;

/// `TASK:` id of every review prompt (the simulated reviewer dispatches on it).
pub const TASK_ID: &str = "review";
/// Rows of the inline flows / external / dynamic-edge lists.
const MAX_ROWS: usize = 20;

/// Run-specific facts of one review prompt.
#[derive(Debug, Clone, PartialEq)]
pub struct ReviewTask<'a> {
    /// Module path exactly as `list_modules` returns it.
    pub module: &'a str,
    /// Report path relative to `docs/<feature>/` (`review/<slug>.json`).
    pub path: &'a str,
    pub feature: &'a str,
    /// Gateway base URL; the agent posts to `<base>/api/tools/<name>`.
    pub base_url: &'a str,
    /// Session token of the review role (`ToolRole::Review`).
    pub token: &'a str,
    pub repo_name: &'a str,
    /// Staged documents to check, relative to `docs/<feature>/`.
    pub docs: &'a [String],
    /// The module's baseline entry, inlined as a summary.
    pub baseline: &'a BaselineModule,
}

/// Build the review prompt: header, title + brief, documents, baseline
/// summary, constraints.
pub fn build(task: &ReviewTask<'_>) -> String {
    let base = task.base_url.trim_end_matches('/');
    let docs: String = task.docs.iter().map(|d| format!("- {d}\n")).collect();
    format!(
        "TASK: {TASK_ID}\n\
PATH: {}\n\
FEATURE: {}\n\
TOOLS: {base}/api/tools\n\
TOKEN: {}\n\
REPO: {}\n\
MODULE: {}\n\
\n\
# 评审模块 {}\n\
\n\
{}\n\
\n\
## 待评审文档\n\
{docs}\
\n\
## 基线摘要\n\
\n\
{}\
\n\
## 约束\n\
\n\
- 只调用你自己的 `tools/manifest.json` 列出的工具；`TOKEN` 是评审令牌，被拒绝的调用记入 `missing`，不要换令牌。\n\
- 报告只写 `PATH`（`{}`），用 `write_review_report` 写入；动态事实与补全边每条都要有 `path:line` 证据，\
没有证据的关系写入 `missing`，不要写成边。\n\
- 结束时只回复一行：`DONE {}` 或 `BLOCKED <原因>`。\n",
        task.path,
        task.feature,
        task.token,
        task.repo_name,
        task.module,
        task.module,
        brief(task.module),
        baseline_summary(task.baseline),
        task.path,
        task.path,
    )
}

fn brief(module: &str) -> String {
    format!(
        "核对 `{module}` 的模块文档与 `chain.json` 所述调用关系是否与源码一致，给出模块结论：\
`confirmed`（核对的关系均与源码一致）、`incorrect`（源码否定至少一条关系，写明反例）或 `unverified`（证据不足）。\
记录 AST 看不出的动态事实（`dynamic_facts`）与有源码证据的补全边（`edges`），无法核验或缺失的内容写入 `missing`。\
下方基线摘要就是 `read_ast_baseline {{\"module\": \"{module}\"}}` 的内容，需要更多细节时再调用工具取证。"
    )
}

/// Inline, bounded view of one module's baseline: counts, layers, flows,
/// external callees and dynamic edges (pure; deterministic order).
pub fn baseline_summary(m: &BaselineModule) -> String {
    let mut out = format!(
        "统计：文件 {} · LOC {} · 符号 {} · 边 {} · 入口点 {} · 外部调用 {}{}\n",
        m.files,
        m.loc,
        m.symbols,
        m.edges,
        m.entry_points,
        m.external_calls,
        if m.truncated {
            "（基线已截断）"
        } else {
            ""
        }
    );
    let layers: Vec<&str> = m.layers.iter().map(|l| l.name.as_str()).collect();
    if !layers.is_empty() {
        out.push_str(&format!("分层：{}\n", layers.join("、")));
    }
    out.push_str(&format!(
        "调用流（共 {} 条{}）：\n",
        m.flows.len(),
        rows_note(m.flows.len())
    ));
    for f in m.flows.iter().take(MAX_ROWS) {
        let sources: Vec<String> = f.sources.iter().map(|(s, n)| format!("{s}={n}")).collect();
        out.push_str(&format!(
            "- `{}` → `{}` [{} ×{}; {}]\n",
            f.from,
            f.to,
            f.kind,
            f.count,
            sources.join(", ")
        ));
    }
    if !m.external.is_empty() {
        out.push_str(&format!("外部依赖（{}）：", m.external.len()));
        out.push_str(
            &m.external
                .iter()
                .map(|e| format!("`{e}`"))
                .collect::<Vec<_>>()
                .join("、"),
        );
        out.push('\n');
    }
    out.push_str(&format!(
        "动态边（共 {} 条{}）：\n",
        m.dynamic_edge_total,
        rows_note(m.dynamic_edges.len())
    ));
    for e in m.dynamic_edges.iter().take(MAX_ROWS) {
        let at = match (&e.from_file, e.line) {
            (Some(file), Some(line)) => format!(" {file}:{line}"),
            (Some(file), None) => format!(" {file}"),
            _ => String::new(),
        };
        out.push_str(&format!(
            "- `{}` → `{}` [{}, {}]{at}\n",
            e.from, e.to, e.kind, e.source
        ));
    }
    out
}

/// `(列出前 N 条)` when the list was cut for the prompt.
fn rows_note(listed: usize) -> String {
    if listed > MAX_ROWS {
        format!("，列出前 {MAX_ROWS} 条")
    } else {
        String::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::understanding::baseline::{BaselineEdge, BaselineModule};
    use crate::understanding::chain::{ChainFlow, ChainLayer};
    use crate::understanding::tasks::{self, TaskContext};
    use crate::understanding::ToolEndpoint;
    use std::collections::BTreeMap;

    fn baseline(flows: usize) -> BaselineModule {
        BaselineModule {
            module: "src".into(),
            files: 1,
            loc: 2,
            symbols: 3,
            edges: 4,
            entry_points: 1,
            external_calls: 2,
            layers: vec![ChainLayer {
                name: "lib.rs".into(),
                files: 1,
                loc: 2,
                symbols: 3,
            }],
            flows: (0..flows)
                .map(|i| ChainFlow {
                    from: "run".into(),
                    to: format!("step{i}"),
                    kind: "direct_fn".into(),
                    count: 1,
                    sources: BTreeMap::from([("ast".to_string(), 1)]),
                })
                .collect(),
            external: vec!["Config".into()],
            truncated: false,
            dynamic_edge_total: 1,
            dynamic_edges: vec![BaselineEdge {
                from: "run".into(),
                from_file: Some("src/lib.rs".into()),
                to: "(external) visit".into(),
                callee_name: "visit".into(),
                kind: "callback".into(),
                source: "llm".into(),
                line: Some(7),
                confidence: 0.8,
            }],
        }
    }

    fn task<'a>(
        endpoint: &'a ToolEndpoint,
        baseline: &'a BaselineModule,
        docs: &'a [String],
    ) -> ReviewTask<'a> {
        ReviewTask {
            module: "src",
            path: "review/src.json",
            feature: "仓库理解",
            base_url: "http://127.0.0.1:7800/",
            token: endpoint.review_token.as_deref().unwrap(),
            repo_name: "demo",
            docs,
            baseline,
        }
    }

    #[test]
    fn review_prompt_carries_the_review_token_where_tasks_carry_the_production_one() {
        let endpoint = ToolEndpoint {
            base_url: "http://127.0.0.1:7800/".into(),
            session: "s1".into(),
            token: "production-token".into(),
            review_token: Some("review-token".into()),
        };
        let docs = ["modules/src/index.md".to_string()];
        let prompt = build(&task(&endpoint, &baseline(1), &docs));
        let header: Vec<&str> = prompt.lines().take(7).collect();
        assert_eq!(
            header,
            [
                "TASK: review",
                "PATH: review/src.json",
                "FEATURE: 仓库理解",
                "TOOLS: http://127.0.0.1:7800/api/tools",
                "TOKEN: review-token",
                "REPO: demo",
                "MODULE: src",
            ]
        );
        assert!(prompt.contains("TOKEN: review-token\n"));
        assert!(
            !prompt.contains("production-token"),
            "never the production token"
        );
        assert!(prompt.contains("# 评审模块 src\n"));
        assert!(prompt.contains("\n## 待评审文档\n- modules/src/index.md\n"));
        assert!(prompt.contains("`DONE review/src.json`") && prompt.contains("`BLOCKED <原因>`"));

        // The document tasks keep the production token: same header shape,
        // different token — the only difference a reviewer must rely on.
        let ctx = TaskContext {
            repo_name: "demo",
            feature: "仓库理解",
            session: "s1",
            endpoint: &endpoint,
            modules: &[],
        };
        let doc_prompt = tasks::build(&tasks::TASKS[0], &ctx);
        assert!(doc_prompt.contains("TOKEN: production-token\n"));
        assert!(!doc_prompt.contains("review-token"));
        assert!(!doc_prompt.contains("MODULE: "));
    }

    #[test]
    fn baseline_summary_is_bounded_and_lists_flows_and_dynamic_edges() {
        let text = baseline_summary(&baseline(25));
        assert!(text.contains("调用流（共 25 条，列出前 20 条）"));
        assert_eq!(text.matches("- `run` → `step").count(), 20);
        assert!(!text.contains("step24"));
        assert!(text.contains("[direct_fn ×1; ast=1]"));
        assert!(text.contains("外部依赖（1）：`Config`"));
        assert!(text.contains("动态边（共 1 条）："));
        assert!(text.contains("`run` → `(external) visit` [callback, llm] src/lib.rs:7"));
        assert!(text.starts_with("统计：文件 1 · LOC 2 · 符号 3 · 边 4 · 入口点 1 · 外部调用 2\n"));
        assert!(text.contains("分层：lib.rs"));
        let small = baseline_summary(&baseline(2));
        assert!(small.contains("调用流（共 2 条）：") && !small.contains("列出前"));
    }
}
