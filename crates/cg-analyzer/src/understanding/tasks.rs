//! Per-document task prompts for the agent mode. The agent's system prompt
//! and the skill carry the process; a task carries only the header it needs
//! (endpoint/token/paths) plus the document brief.

use super::{prompts, ToolEndpoint};

#[derive(Debug, Clone, Copy)]
pub struct Task {
    pub id: &'static str,
    /// Primary document, relative to `docs/<feature>/`.
    pub path: &'static str,
    pub title: &'static str,
    /// What the document must cover (2–4 sentences).
    pub brief: &'static str,
    /// Gateway tools worth using (listed under 可用事实).
    pub tools: &'static [&'static str],
    /// Deterministic document used when the agent session fails.
    pub fallback: &'static prompts::DocSpec,
}

const W: &str = "write_artifact";
const S: &str = "split_markdown";

/// One task per required document, in `validate::REQUIRED_DOCS` order.
pub const TASKS: &[Task] = &[
    Task {
        id: "overview",
        path: "overview.md",
        title: "项目概述",
        brief: "说明仓库解决什么问题、面向谁、核心能力、技术栈与构建运行方式，只依据 `repo_overview` 与 README 事实。\
结尾给出目录导航，链接 `architecture.md`、`modules/index.md`、`symbols.md`、`call-graph.md` 与 `glossary.md`。",
        tools: &["repo_overview", "read_file", "list_modules", W, S],
        fallback: &prompts::SPECS[0],
    },
    Task {
        id: "architecture",
        path: "architecture.md",
        title: "架构与分层",
        brief: "依据 `list_modules` 与各模块目录下 `chain.json` 的 `external` 依赖，说明模块划分与职责边界、依赖方向、\
关键抽象、数据流与运行时拓扑。跨模块调用只引用工具返回的边，不要臆造。",
        tools: &["list_modules", "call_chains", "read_file", W, S],
        fallback: &prompts::SPECS[1],
    },
    Task {
        id: "modules",
        path: "modules/index.md",
        title: "模块说明",
        brief: "为下方每个模块撰写一份模块文档（职责、关键文件、对外接口、实现约束），写入各自的模块目录 `index.md`。\
再写 `modules/index.md` 作为目录页，用 `- [标题](href) — 一句摘要` 列出模块；超过 10 个时按 `gNN/` 分组，\
每个目录的 `index.md` 最多 10 个对象。",
        tools: &["list_modules", "list_symbols", W, S, "ensure_index_md"],
        fallback: &prompts::SPECS[2],
    },
    Task {
        id: "symbols",
        path: "symbols.md",
        title: "核心符号索引",
        brief: "按模块分组列出关键公共类型/函数/入口，含所在文件与用途。\
每个模块调用 `list_symbols`（`module` 参数，`limit` 40）取事实，不要凭记忆补全符号。",
        tools: &["list_modules", "list_symbols", W, S],
        fallback: &prompts::SPECS[3],
    },
    Task {
        id: "call-graph",
        path: "call-graph.md",
        title: "调用关系与关键链路",
        brief: "从入口函数出发整理关键调用链、跨模块边界与回调/动态分发点。每条链路都引用模块目录下 `chain.json` 的\
`flows`（`{from, to, kind, count, sources}`）与 `entry_points`，不要手写链路数据；单个符号的边可用 `call_chains` 补充。",
        tools: &["list_modules", "call_chains", "list_symbols", W, S],
        fallback: &prompts::SPECS[4],
    },
    Task {
        id: "glossary",
        path: "glossary.md",
        title: "领域术语与命名约定",
        brief: "整理领域词汇表（中英文对照）、命名风格、错误处理与日志约定、常见缩写。\
术语只取自符号名、文件路径、README 与已索引文件的开头，不要写与仓库无关的通用说明。",
        tools: &["repo_overview", "list_symbols", "read_file", W, S],
        fallback: &prompts::SPECS[5],
    },
];

/// Run-specific facts of a task prompt (everything but the static `Task`).
#[derive(Debug, Clone, Copy)]
pub struct TaskContext<'a> {
    pub repo_name: &'a str,
    pub feature: &'a str,
    /// Diagnostics only: the token already carries the session scope.
    pub session: &'a str,
    pub endpoint: &'a ToolEndpoint,
    /// `(module name, module document path)` = `<chain dir>/index.md`.
    pub modules: &'a [(String, String)],
}

fn describe(tool: &str) -> &'static str {
    match tool {
        "repo_overview" => "仓库规模、语言分布与最大文件",
        "list_modules" => "模块清单（含建议文档路径）",
        "list_symbols" => "按模块/文件/关键字筛选符号（limit ≤100）",
        "call_chains" => "某模块或符号的调用边（≤50）",
        "read_file" => "已索引文件的开头（默认 4 KiB，最大 32 KiB）",
        "ensure_index_md" => "缺失时补目录 index.md",
        "write_artifact" => "写入一个 Markdown/JSON 文件",
        "split_markdown" => "超长文档按 400 行拆成分片",
        _ => "",
    }
}

/// Build the task prompt: header, title + brief, facts, constraints.
pub fn build(task: &Task, ctx: &TaskContext<'_>) -> String {
    let facts: String = task
        .tools
        .iter()
        .map(|t| format!("- `{t}` — {}\n", describe(t)))
        .collect();
    let modules = if task.path == "modules/index.md" {
        let mut list = String::from("\n## 模块清单\n");
        for (name, doc) in ctx.modules {
            list.push_str(&format!("- {name} → {doc}\n"));
        }
        list.push_str(
            "每个模块文档写入其 `<模块目录>/index.md`；该目录下的 `chain.json` 已生成，\
直接引用其 `flows` / `entry_points`，不要重写链路数据。\n",
        );
        list
    } else {
        String::new()
    };
    let base = ctx.endpoint.base_url.trim_end_matches('/');
    format!(
        "TASK: {}\n\
PATH: {}\n\
FEATURE: {}\n\
TOOLS: {base}/api/tools\n\
TOKEN: {}\n\
REPO: {}\n\
\n\
# {}\n\
\n\
{}\n\
\n\
## 可用事实\n\
{facts}\
{modules}\
\n\
## 约束\n\
\n\
- 每个文档 ≤400 行；超长用 `split_markdown` 拆分。每个 `index.md` 最多列 10 个对象。\n\
- 用 `write_artifact` / `split_markdown` 写入，路径相对于 `docs/<feature>/`；\
每个目录都要有 `index.md`（缺失时调用 `ensure_index_md`）。\n\
- 结束时只回复一行：`DONE {}` 或 `BLOCKED <原因>`。\n",
        task.id,
        task.path,
        ctx.feature,
        ctx.endpoint.token,
        ctx.repo_name,
        task.title,
        task.brief,
        task.path,
    )
}

/// Agent's closing line: the last line starting with `DONE` / `BLOCKED`
/// (case-insensitive, followed by `:` or whitespace or nothing); the text
/// after the keyword is the argument.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reply {
    Done(String),
    Blocked(String),
    Unknown,
}

/// Length of the status keyword at the start of `line`, or `None` when the
/// line does not start with one (`DONEXYZ` is prose, `done: x` is a status).
fn status_len(line: &str) -> Option<usize> {
    let upper = line.to_ascii_uppercase();
    ["BLOCKED", "DONE"].iter().find_map(|kw| {
        let rest = upper.strip_prefix(kw)?;
        let boundary = rest.is_empty()
            || rest.starts_with([':', '：', '`'])
            || rest.starts_with(char::is_whitespace);
        boundary.then_some(kw.len())
    })
}

pub fn parse_reply(reply: &str) -> Reply {
    // The closing line is the last status line; earlier ones may be prose
    // the model wrote while narrating its progress.
    let Some((len, line)) = reply
        .lines()
        .map(str::trim)
        .filter_map(|line| status_len(line).map(|len| (len, line)))
        .next_back()
    else {
        return Reply::Unknown;
    };
    let arg = line[len..]
        .trim_matches(|c: char| matches!(c, ':' | '：' | '`' | '-' | ' ' | '\t'))
        .to_string();
    if line.to_ascii_uppercase().starts_with("BLOCKED") {
        Reply::Blocked(arg)
    } else {
        Reply::Done(arg)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::understanding::validate;

    macro_rules! head {
        ($($arg:expr),* $(,)?) => {
            format!("TASK: {}\nPATH: {}\nFEATURE: 仓库理解\nTOOLS: http://127.0.0.1:7800/api/tools\nTOKEN: tok\nREPO: demo\n\n# {}", $($arg),*)
        };
    }

    #[test]
    fn header_is_machine_readable_and_tasks_match_required_docs() {
        let paths: Vec<&str> = TASKS.iter().map(|t| t.path).collect();
        assert_eq!(paths, validate::REQUIRED_DOCS);
        let endpoint = ToolEndpoint {
            base_url: "http://127.0.0.1:7800/".into(),
            session: "s1".into(),
            token: "tok".into(),
            review_token: None,
        };
        let modules = vec![("m".to_string(), "modules/m/index.md".to_string())];
        let ctx = TaskContext {
            repo_name: "demo",
            feature: "仓库理解",
            session: "s1",
            endpoint: &endpoint,
            modules: &modules,
        };
        for task in TASKS {
            let prompt = build(task, &ctx);
            let expected = head!(task.id, task.path, task.title);
            let header = prompt.lines().take(8).collect::<Vec<_>>().join("\n");
            assert_eq!(header, expected);
            assert!(prompt.contains("\n## 可用事实\n") && prompt.contains("\n## 约束\n"));
            assert!(prompt.contains(&format!("`DONE {}`", task.path)));
        }
        let modules_prompt = build(&TASKS[2], &ctx);
        assert!(modules_prompt.contains("- m → modules/m/index.md\n"));
        assert!(modules_prompt.contains("chain.json"));
        assert!(!build(&TASKS[0], &ctx).contains("## 模块清单"));
        assert!(build(&TASKS[3], &ctx).contains("`limit` 40"));
    }

    #[test]
    fn parse_reply_takes_the_last_status_line() {
        let cases: [(&str, Reply); 10] = [
            ("DONE overview.md", Reply::Done("overview.md".into())),
            ("  done: overview.md ", Reply::Done("overview.md".into())),
            ("DONE `overview.md`", Reply::Done("overview.md".into())),
            ("已写入。\nblocked: xxx", Reply::Blocked("xxx".into())),
            ("blocked - b\nDONE later.md", Reply::Done("later.md".into())),
            ("", Reply::Unknown),
            ("all good, nothing to report", Reply::Unknown),
            ("DONEXYZ is not a status", Reply::Unknown),
            ("BLOCKED：缺 token", Reply::Blocked("缺 token".into())),
            ("DONE", Reply::Done(String::new())),
        ];
        for (text, expected) in cases {
            assert_eq!(parse_reply(text), expected, "{text:?}");
        }
    }
}
