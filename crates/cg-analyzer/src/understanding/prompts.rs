//! Document specs, prompt construction, and reply sanitising.

use crate::understanding::digest::{self, RepoDigest};
use crate::understanding::render::{self, Section};

/// Machine-readable summary file (deterministic, no LLM).
pub const INDEX_FILE: &str = "index.json";

/// Upper bound for one full prompt in estimated tokens: the per-document
/// slice of the `num_ctx 6144` window (see `digest::caps`).
pub const PROMPT_TOKEN_BUDGET: usize = 2400;
/// Estimated tokens of the fixed rules block in `build` (measured by the
/// `rules_block_fits_its_estimate` test, with margin for the repo name).
const RULES_TOKENS: usize = 300;
/// Token budget handed to the digest renderer.
pub const DIGEST_TOKEN_BUDGET: usize = PROMPT_TOKEN_BUDGET - RULES_TOKENS;
/// Largest accepted document, guarding against runaway model output.
const MAX_DOC_CHARS: usize = 64 * 1024;
/// Replies shorter than this are treated as failures and replaced by fallback.
const MIN_DOC_CHARS: usize = 80;

#[derive(Debug, Clone, Copy)]
pub struct DocSpec {
    /// File name inside `docs/<feature>/`.
    pub path: &'static str,
    pub title: &'static str,
    pub brief: &'static str,
}

/// The LLM-authored document set; `index.json` is generated separately.
pub const SPECS: &[DocSpec] = &[
    DocSpec {
        path: "overview.md",
        title: "项目概述",
        brief: "项目解决什么问题、面向谁、核心能力、技术栈与构建运行方式；最后给出目录导航",
    },
    DocSpec {
        path: "architecture.md",
        title: "架构与分层",
        brief: "模块划分与职责边界、依赖方向、关键抽象、数据流与运行时拓扑",
    },
    DocSpec {
        path: "modules.md",
        title: "模块说明",
        brief: "按模块逐一说明职责、关键文件、对外接口与值得注意的实现约束",
    },
    DocSpec {
        path: "symbols.md",
        title: "核心符号索引",
        brief: "按模块分组列出关键公共类型/函数/入口，含所在文件与用途",
    },
    DocSpec {
        path: "call-graph.md",
        title: "调用关系与关键链路",
        brief: "从入口函数出发的关键调用链、跨模块边界、回调/动态分发点",
    },
    DocSpec {
        path: "glossary.md",
        title: "领域术语与命名约定",
        brief: "领域词汇表、命名风格、错误处理与日志约定、常见缩写",
    },
];

/// Digest sections each document needs, highest priority first; the renderer
/// trims from the tail of this list when the token budget runs out.
pub fn sections_for(spec: &DocSpec) -> &'static [Section] {
    match spec.path {
        "overview.md" => &[Section::Readme, Section::Manifest],
        "architecture.md" => &[Section::Edges, Section::Manifest],
        "modules.md" => &[Section::Files, Section::Symbols],
        "symbols.md" => &[Section::Symbols, Section::Entries, Section::Files],
        "call-graph.md" => &[Section::Edges, Section::Entries, Section::Symbols],
        "glossary.md" => &[Section::Symbols, Section::Samples, Section::Readme],
        _ => render::ALL,
    }
}

/// Build the full prompt for one document.
pub fn build(spec: &DocSpec, digest_text: &str, repo_name: &str) -> String {
    format!(
        "你是资深代码架构师，正在为仓库 `{repo_name}` 撰写「{title}」文档。\n\
\n\
写作要求：\n\
- 只依据下面提供的仓库资料，不要臆造文件、符号或行为；资料不足时明确写出「资料不足」。\n\
- 使用简体中文，Markdown 格式，正文 60–150 行，结构清晰（二级/三级标题、列表、表格）。\n\
- 不要输出思考过程，不要输出代码围栏包裹的整篇文档，不要任何前言或结尾客套。\n\
- 不要调用任何工具，不要读取、搜索或修改文件；资料已全部给出，直接用一条纯文本消息回复。\n\
- 直接以 `# {title}` 开头输出正文。\n\
\n\
本篇重点：{brief}\n\
\n\
{DIGEST}\n\
\n\
---\n\
现在输出 `{path}` 的完整 Markdown 正文：",
        title = spec.title,
        brief = spec.brief,
        DIGEST = digest_text,
        path = spec.path,
    )
}

/// Normalise a model reply into document markdown. Returns `None` when the
/// reply is empty/ unusable so the caller can fall back deterministically.
pub fn sanitize(reply: &str) -> Option<String> {
    let mut text = strip_think(reply).trim().to_string();
    if text.starts_with('\u{feff}') {
        text.remove(0);
    }
    text = strip_outer_fence(&text);
    let text = text.trim();
    if text.chars().count() < MIN_DOC_CHARS || !text.contains('\n') {
        return None;
    }
    Some(take_chars(text, MAX_DOC_CHARS))
}

/// Deterministic document used when the model fails; keeps the draft useful
/// and makes the failure visible in review.
pub fn fallback(spec: &DocSpec, d: &RepoDigest) -> String {
    format!(
        "# {title}\n\n\
> 模型未返回有效内容（超时、空回复或格式不可用），本页为自动生成的占位摘要。\
再次点击「生成文档」可重试。\n\n\
{summary}\n\
\n\
## 自动摘要\n\n\
{digest_head}\n",
        title = spec.title,
        summary = render::summary(d),
        digest_head = digest::take_chars(&render::render(d, &[], 1000), 4000),
    )
}

/// Remove `<think>…</think>` reasoning blocks (also an unclosed opening tag).
fn strip_think(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find("<think>") {
        out.push_str(&rest[..start]);
        match rest[start..].find("</think>") {
            Some(end) => rest = &rest[start + end + "</think>".len()..],
            None => return out,
        }
    }
    out.push_str(rest);
    out
}

/// Drop a markdown fence that encloses the whole reply.
fn strip_outer_fence(text: &str) -> String {
    let lines: Vec<&str> = text.lines().collect();
    if lines.len() < 2 {
        return text.to_string();
    }
    let first = lines[0].trim_start();
    if !first.starts_with("```") {
        return text.to_string();
    }
    let last = lines[lines.len() - 1].trim();
    if last != "```" {
        return text.to_string();
    }
    lines[1..lines.len() - 1].join("\n")
}

fn take_chars(text: &str, max: usize) -> String {
    digest::take_chars(text, max)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::understanding::render::estimate_tokens;

    #[test]
    fn sanitize_strips_reasoning_and_fences() {
        let reply = "<think>internal reasoning</think>\n```markdown\n# 标题\n\n正文内容，\
足够长以便通过最小长度校验。这里继续补充一些文字，确保超过八十个字符的门槛。\
再加一句背景说明，让这段正文成为一段有意义的文档内容，而不是简单的测试字符串。\n```\n";
        let out = sanitize(reply).expect("usable");
        assert!(out.starts_with("# 标题"));
        assert!(!out.contains("internal reasoning"));
        assert!(!out.contains("```"));
    }

    #[test]
    fn sanitize_rejects_short_or_empty_replies() {
        assert!(sanitize("").is_none());
        assert!(sanitize("<think>only reasoning</think>").is_none());
        assert!(sanitize("too short").is_none());
    }

    #[test]
    fn every_spec_gets_a_bounded_section_set() {
        for spec in SPECS {
            assert_ne!(
                sections_for(spec),
                render::ALL,
                "{} must not carry the whole digest",
                spec.path
            );
        }
        assert_eq!(sections_for(&SPECS[0])[0], Section::Readme);
        assert_eq!(sections_for(&SPECS[4])[0], Section::Edges);
        assert_eq!(sections_for(&SPECS[3])[0], Section::Symbols);
        assert_eq!(
            sections_for(&DocSpec {
                path: "other.md",
                title: "t",
                brief: "b"
            }),
            render::ALL
        );
    }

    #[test]
    fn rules_block_fits_its_estimate() {
        for spec in SPECS {
            let fixed = estimate_tokens(&build(spec, "", "a-repository-name-that-is-rather-long"));
            assert!(
                fixed <= RULES_TOKENS,
                "{} rules block ~{fixed} tokens (estimate {RULES_TOKENS})",
                spec.path
            );
        }
    }

    #[test]
    fn prompt_contains_digest_and_rules() {
        let spec = &SPECS[0];
        let prompt = build(spec, "# digest\n- fact", "demo");
        assert!(prompt.contains("demo"));
        assert!(prompt.contains("# digest"));
        assert!(prompt.contains("不要臆造"));
        assert!(prompt.contains("不要调用任何工具"));
        assert!(prompt.contains(spec.path));
    }
}
