//! Digest rendering: token estimation, budget-bounded prompt text and the
//! deterministic `index.json` companion.

use crate::understanding::digest::{RepoDigest, SymbolBrief};
use std::fmt::Write as _;

/// Digest section. In a slice, the order is also the priority: lower-priority
/// sections are the first to be trimmed when the token budget runs out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Section {
    Files,
    Symbols,
    Entries,
    Edges,
    Readme,
    Manifest,
    Samples,
}

/// Every section, in default priority; also the fallback for unknown specs.
pub const ALL: &[Section] = &[
    Section::Entries,
    Section::Edges,
    Section::Symbols,
    Section::Files,
    Section::Readme,
    Section::Manifest,
    Section::Samples,
];

/// Smallest useful slice of a section (heading + two short lines), in tokens.
const MIN_SECTION_TOKENS: usize = 24;
/// Share of the budget the module list may take on top of the fixed header.
const HEADER_SHARE: usize = 4; // of 10
/// Entries per `k×v` list in the header.
const MAX_COUNTS: usize = 8;
/// Truncation marker closing a trimmed list; its cost is reserved before a
/// line is admitted so the marker itself never pushes past the budget.
const TRUNC_MARK: &str = "- …（已达上下文预算，后续条目省略）\n";

fn is_cjk(ch: char) -> bool {
    matches!(ch, '\u{3000}'..='\u{9fff}' | '\u{ff00}'..='\u{ffef}')
}

/// Per-character cost in thirds of a token: CJK ≈ 1 token, the rest ≈ 1/3 token
/// (conservative for qwen-style tokenizers on identifiers and paths).
fn char_cost(ch: char) -> usize {
    if is_cjk(ch) {
        3
    } else {
        1
    }
}

fn cost_units(text: &str) -> usize {
    text.chars().map(char_cost).sum::<usize>() + 3 // newline/whitespace slack
}

/// Rough token estimate for mixed CJK/code text.
pub fn estimate_tokens(text: &str) -> usize {
    text.chars().map(char_cost).sum::<usize>().div_ceil(3)
}

/// One-paragraph summary used as an LLM fallback and in progress messages.
pub fn summary(d: &RepoDigest) -> String {
    let mut out = String::new();
    let _ = writeln!(
        out,
        "- 仓库：{}（{}）",
        d.repo_name,
        d.git_url.as_deref().unwrap_or("未知 git_url")
    );
    let _ = writeln!(
        out,
        "- 规模：{} 个文件 / {} 行代码 / {} 个符号 / {} 条调用边",
        d.file_count,
        d.loc_total,
        // Totals, like the digest body and the JSON stats: `key_symbols` and
        // `call_edges` are capped samples, not repository-wide counts.
        d.symbol_total,
        d.edge_total
    );
    let langs = d
        .languages
        .iter()
        .map(|(k, v)| format!("{k}×{v}"))
        .collect::<Vec<_>>()
        .join("、");
    let _ = writeln!(out, "- 语言：{langs}");
    let mods = d
        .modules
        .iter()
        .map(|m| format!("{}（{} 文件）", m.name, m.files))
        .collect::<Vec<_>>()
        .join("、");
    let _ = write!(out, "- 模块：{mods}");
    out
}

/// Header every prompt carries: stats, languages and the module list. The
/// fixed lines (~60 tokens) are the floor of any prompt; the module list may
/// take `HEADER_SHARE` tenths of whatever budget they leave.
fn header(d: &RepoDigest, max_units: usize) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "# Repository digest: {}", d.repo_name);
    let _ = writeln!(
        out,
        "- git_url: {}",
        d.git_url.as_deref().unwrap_or("unknown")
    );
    let _ = writeln!(
        out,
        "- files: {} | loc: {} | symbols: {} | call edges: {}",
        d.file_count, d.loc_total, d.symbol_total, d.edge_total
    );
    let _ = writeln!(out, "- languages: {}", count_list(&d.languages));
    let _ = writeln!(out, "- symbol kinds: {}", count_list(&d.symbol_kinds));
    let _ = writeln!(out, "\n## Modules");
    let fixed = cost_units(&out);
    let cap = fixed + (max_units.saturating_sub(fixed)) * HEADER_SHARE / 10;
    let mark = cost_units(TRUNC_MARK);
    let mut used = fixed;
    for m in &d.modules {
        let line = format!(
            "- {} ({} files, {} loc): {}\n",
            m.name,
            m.files,
            m.loc,
            m.sample.join(", ")
        );
        let cost = cost_units(&line);
        if used + cost + mark > cap {
            out.push_str(TRUNC_MARK);
            break;
        }
        out.push_str(&line);
        used += cost;
    }
    out
}

/// `k×v` list capped at `MAX_COUNTS` entries.
fn count_list(items: &[(String, i64)]) -> String {
    let shown = items
        .iter()
        .take(MAX_COUNTS)
        .map(|(k, v)| format!("{k}×{v}"))
        .collect::<Vec<_>>()
        .join(", ");
    if items.len() > MAX_COUNTS {
        format!("{shown}, …")
    } else {
        shown
    }
}

/// Heading plus body lines of one section; `None` when the digest lacks it.
fn section(d: &RepoDigest, s: Section) -> Option<(String, Vec<String>)> {
    let brief =
        |s: &SymbolBrief| format!("- `{}` ({} @ {}:{})\n", s.qual_path, s.kind, s.file, s.line);
    let (heading, lines): (String, Vec<String>) = match s {
        Section::Files if !d.top_files.is_empty() => (
            "\n## Largest files".into(),
            d.top_files
                .iter()
                .map(|f| {
                    format!(
                        "- {} ({} loc, {} symbols, {})\n",
                        f.path,
                        f.loc,
                        f.symbols,
                        f.lang.as_deref().unwrap_or("-")
                    )
                })
                .collect(),
        ),
        Section::Symbols if !d.key_symbols.is_empty() => (
            "\n## Key public symbols".into(),
            d.key_symbols.iter().map(brief).collect(),
        ),
        Section::Entries if !d.entry_points.is_empty() => (
            "\n## Entry points".into(),
            d.entry_points.iter().map(brief).collect(),
        ),
        Section::Edges if !d.call_edges.is_empty() => (
            "\n## Call edges (caller -> callee [kind])".into(),
            d.call_edges
                .iter()
                .map(|(c, e, k)| format!("- `{}` -> `{}` [{}]\n", c, e, k))
                .collect(),
        ),
        Section::Readme if !d.readme.is_empty() => ("\n## README excerpt".into(), Vec::new()),
        Section::Manifest if !d.manifest.is_empty() => ("\n## Manifest excerpt".into(), Vec::new()),
        Section::Samples if !d.samples.is_empty() => ("\n## Source samples".into(), Vec::new()),
        _ => return None,
    };
    let lines = if lines.is_empty() {
        prose_lines(d, s)
    } else {
        lines
    };
    if lines.is_empty() {
        None
    } else {
        Some((heading, lines))
    }
}

/// Prose sections rendered as lines so they trim at line granularity.
fn prose_lines(d: &RepoDigest, s: Section) -> Vec<String> {
    match s {
        Section::Readme => d.readme.lines().map(|l| format!("{l}\n")).collect(),
        Section::Manifest => d.manifest.lines().map(|l| format!("{l}\n")).collect(),
        Section::Samples => d
            .samples
            .iter()
            .flat_map(|(p, b)| {
                std::iter::once(format!("\n### {p}\n")).chain(b.lines().map(|l| format!("{l}\n")))
            })
            .collect(),
        _ => Vec::new(),
    }
}

/// Render the selected sections in priority order, keeping the result within
/// `max_tokens` (estimated; the fixed header is the floor): lists take as many
/// leading items as fit, prose trims at line granularity, and a marker notes
/// any truncation.
pub fn render(d: &RepoDigest, sections: &[Section], max_tokens: usize) -> String {
    let max_units = max_tokens * 3;
    let mark = cost_units(TRUNC_MARK);
    let mut out = header(d, max_units);
    let mut used = cost_units(&out);
    for s in sections {
        let Some((heading, lines)) = section(d, *s) else {
            continue;
        };
        let head_cost = cost_units(&heading);
        // Admit a section only with room for the marker and two short lines.
        if used + head_cost + mark + MIN_SECTION_TOKENS * 3 > max_units {
            continue;
        }
        out.push_str(&heading);
        out.push('\n');
        used += head_cost;
        let mut truncated = false;
        for line in lines {
            let cost = cost_units(&line);
            if used + cost + mark > max_units {
                truncated = true;
                break;
            }
            out.push_str(&line);
            used += cost;
        }
        if truncated {
            out.push_str(TRUNC_MARK);
            break;
        }
    }
    out
}

/// Machine-readable companion document (`index.json`) written alongside the
/// LLM-authored markdown files.
pub fn render_index(d: &RepoDigest) -> Result<String, serde_json::Error> {
    let value = serde_json::json!({
        "schema": "code-grapher/understanding/1",
        "repo": { "name": d.repo_name, "git_url": d.git_url },
        "stats": { "files": d.file_count, "loc": d.loc_total, "symbols": d.symbol_total, "call_edges": d.edge_total },
        "languages": d.languages,
        "symbol_kinds": d.symbol_kinds,
        "modules": d.modules,
        "key_symbols": d.key_symbols,
        "entry_points": d.entry_points,
        "top_files": d.top_files,
    });
    serde_json::to_string_pretty(&value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn estimate_weighs_cjk_heavier_than_ascii() {
        assert_eq!(estimate_tokens("abcdef"), 2);
        assert_eq!(estimate_tokens("六七八"), 3);
    }

    /// Test symbol with a deterministic qualified path.
    fn symbol(name: String, line: i64) -> SymbolBrief {
        SymbolBrief {
            kind: "function".into(),
            name: name.clone(),
            qual_path: format!("a::b::{name}"),
            file: "x.rs".into(),
            line,
            is_pub: true,
        }
    }

    /// Digest with more entries than every cap, so the header has to bound it.
    fn digest_fixture() -> RepoDigest {
        RepoDigest {
            repo_name: "demo".into(),
            git_url: None,
            file_count: 2,
            loc_total: 10,
            symbol_total: 2,
            edge_total: 1,
            languages: (0..30)
                .map(|i| (format!("lang_{i}"), 100 - i as i64))
                .collect(),
            symbol_kinds: (0..30)
                .map(|i| (format!("kind_{i}"), 100 - i as i64))
                .collect(),
            modules: (0..40)
                .map(|i| crate::understanding::digest::ModuleBrief {
                    name: format!("crates/cg_module_{i}"),
                    files: 12,
                    loc: 4_000,
                    sample: (0..3)
                        .map(|j| format!("crates/cg_module_{i}/src/part_{j}.rs"))
                        .collect(),
                })
                .collect(),
            top_files: vec![],
            readme: String::new(),
            manifest: String::new(),
            samples: vec![],
            key_symbols: vec![],
            entry_points: vec![],
            call_edges: vec![],
        }
    }

    #[test]
    fn summary_reports_totals_not_the_key_symbol_sample() {
        let mut d = digest_fixture();
        d.symbol_total = 2067;
        d.edge_total = 9504;
        d.key_symbols = vec![symbol("a".into(), 1), symbol("b".into(), 2)];
        d.call_edges = vec![("a".into(), "b".into(), "call".into())];
        let text = summary(&d);
        assert!(text.contains("/ 2067 个符号 / 9504 条调用边"), "{text}");
        assert!(!text.contains("2 个符号"), "{text}");
    }

    #[test]
    fn header_is_bounded_and_is_the_floor() {
        let mut d = digest_fixture();
        let head = header(&d, 2180 * 3);
        assert!(
            estimate_tokens(&head) <= 2180,
            "header {} tokens",
            estimate_tokens(&head)
        );
        assert!(
            head.contains("lang_7×93, …") && head.contains("kind_7×93, …"),
            "{head}"
        );
        let modules = head.lines().filter(|l| l.starts_with("- crates/")).count();
        assert!(
            modules < 40 && head.contains("后续条目省略"),
            "{modules} modules kept\n{head}"
        );
        // Tiny budget: nothing but the fixed header survives.
        d.languages.clear();
        d.symbol_kinds.clear();
        d.modules.clear();
        d.key_symbols = (0..50).map(|i| symbol(format!("s{i}"), i)).collect();
        let floor = estimate_tokens(&header(&d, 0));
        let out = render(&d, &[Section::Symbols], floor);
        assert!(estimate_tokens(&out) <= floor, "{}", estimate_tokens(&out));
        assert!(!out.contains("## Key public symbols"));
    }

    #[test]
    fn render_trims_lowest_priority_sections_first() {
        let d = RepoDigest {
            repo_name: "demo".into(),
            git_url: None,
            file_count: 2,
            loc_total: 10,
            symbol_total: 2,
            edge_total: 1,
            languages: vec![],
            symbol_kinds: vec![],
            modules: vec![],
            top_files: vec![],
            readme: String::new(),
            manifest: String::new(),
            samples: vec![],
            key_symbols: (0..50).map(|i| symbol(format!("s{i}"), i)).collect(),
            entry_points: vec![symbol("main".into(), 1)],
            call_edges: vec![("a".into(), "b".into(), "call".into())],
        };
        let out = render(
            &d,
            &[Section::Entries, Section::Edges, Section::Symbols],
            200,
        );
        assert!(estimate_tokens(&out) <= 200, "{}", estimate_tokens(&out));
        assert!(out.contains("## Entry points") && out.contains("## Call edges"));
        assert!(!out.contains("s49"), "symbols should be trimmed: {out}");
        assert!(out.contains("已达上下文预算"));
    }
}
