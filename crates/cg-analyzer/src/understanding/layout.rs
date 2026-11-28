//! Document layout rules: the 400-line limit, the 10-objects-per-directory
//! limit, deterministic module paths and `index.md` rendering.

use serde::Serialize;

/// Hard line limit for a single generated markdown document.
pub const MAX_LINES: usize = 400;
/// Maximum number of objects listed in one directory `index.md`.
pub const MAX_OBJECTS: usize = 10;
/// Extension of generated prose documents.
pub const DOC_EXT: &str = "md";
/// Name of the per-directory navigation document.
pub const INDEX_FILE: &str = "index.md";

/// One file of the generated tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Artifact {
    pub path: String,
    pub content: String,
}

/// One row of a directory index.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct IndexEntry {
    pub title: String,
    pub href: String,
    pub summary: String,
}

/// Result of splitting an over-long document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SplitResult {
    pub parts: Vec<Artifact>,
    pub split: bool,
}

/// Module name derived from a repository-relative path (same rule as the
/// digest): `crates/<b>/...` -> `crates/<b>`, `web/src|public/...` -> `web/<b>`,
/// otherwise the first path segment.
pub fn module_of(path: &str) -> String {
    let parts: Vec<&str> = path.split('/').filter(|p| !p.is_empty()).collect();
    match parts.as_slice() {
        ["crates", b, ..] => format!("crates/{b}"),
        ["web", b @ ("src" | "public"), ..] => format!("web/{b}"),
        [first, ..] => (*first).to_string(),
        [] => "root".to_string(),
    }
}

/// Number of lines in `content` (a trailing newline does not add a line).
pub fn count_lines(content: &str) -> usize {
    if content.is_empty() {
        return 0;
    }
    let mut n = content.lines().count();
    if content.ends_with('\n') {
        n = content.trim_end_matches('\n').lines().count();
    }
    n.max(1)
}

/// Split `content` so every part fits [`MAX_LINES`], cutting at H2, then H3,
/// then paragraph boundaries. Part 1 keeps `path`; the others get a `-N` suffix.
pub fn split_markdown(path: &str, content: &str) -> SplitResult {
    if count_lines(content) <= MAX_LINES {
        return SplitResult {
            parts: vec![Artifact {
                path: path.to_string(),
                content: content.to_string(),
            }],
            split: false,
        };
    }
    let chunks = chunk_lines(&content.lines().map(str::to_string).collect::<Vec<_>>());
    let parts = chunks
        .into_iter()
        .enumerate()
        .map(|(i, lines)| Artifact {
            path: part_path(path, i),
            content: lines.join("\n") + "\n",
        })
        .collect();
    SplitResult { parts, split: true }
}

fn part_path(path: &str, index: usize) -> String {
    if index == 0 {
        return path.to_string();
    }
    let (stem, ext) = match path.rsplit_once('.') {
        Some((s, e)) => (s, e),
        None => (path, DOC_EXT),
    };
    format!("{stem}-{}.{ext}", index + 1)
}

/// Greedy 400-line chunking with heading/paragraph preferences.
fn chunk_lines(lines: &[String]) -> Vec<Vec<String>> {
    let mut out: Vec<Vec<String>> = Vec::new();
    let mut rest = lines;
    while rest.len() > MAX_LINES {
        let window = &rest[..=MAX_LINES];
        // Prefer cutting right before an H2, then an H3, then a blank line.
        let cut = [2u8, 3]
            .iter()
            .find_map(|level| heading_cut(window, *level))
            .or_else(|| paragraph_cut(window))
            .unwrap_or(MAX_LINES);
        out.push(rest[..cut].to_vec());
        rest = &rest[cut..];
    }
    if !rest.is_empty() {
        out.push(rest.to_vec());
    }
    out
}

fn heading_cut(window: &[String], level: u8) -> Option<usize> {
    let prefix = format!("{} ", "#".repeat(level as usize));
    window
        .iter()
        .rposition(|l| l.starts_with(&prefix))
        .filter(|&i| i >= MAX_LINES / 4)
}

fn paragraph_cut(window: &[String]) -> Option<usize> {
    window
        .iter()
        .rposition(|l| l.trim().is_empty())
        .filter(|&i| i >= MAX_LINES / 4)
}

/// Deterministic document path for `base/<name>.md`, bucketing into `gNN/`
/// sub-directories when a directory would list more than [`MAX_OBJECTS`].
pub fn suggest_paths(names: &[String], base: &str) -> Vec<(String, String)> {
    let mut sorted = names.to_vec();
    sorted.sort();
    let groups = sorted.len().div_ceil(MAX_OBJECTS).max(1);
    sorted
        .into_iter()
        .enumerate()
        .map(|(i, name)| {
            let group = i / MAX_OBJECTS;
            let path = if groups <= 1 {
                format!("{base}/{name}.{DOC_EXT}")
            } else {
                format!("{base}/g{group:02}/{name}.{DOC_EXT}")
            };
            (name, path)
        })
        .collect()
}

/// Directories of a document tree, deepest first, including the root `""`.
pub fn directories(paths: &[String]) -> Vec<String> {
    let mut dirs: Vec<String> = Vec::new();
    for path in paths {
        let mut current: &str = path.as_str();
        while let Some((parent, _)) = current.rsplit_once('/') {
            if !dirs.iter().any(|d| d == parent) {
                dirs.push(parent.to_string());
            }
            current = parent;
        }
    }
    if !dirs.iter().any(|d| d.is_empty()) {
        dirs.push(String::new());
    }
    dirs.sort_by_key(|d| std::cmp::Reverse(d.matches('/').count()));
    dirs
}

/// Render one `index.md`, listing at most [`MAX_OBJECTS`] entries per section.
pub fn render_index_md(dir: &str, entries: &[IndexEntry]) -> String {
    let title = if dir.is_empty() {
        "文档导航".to_string()
    } else {
        dir.rsplit('/').next().unwrap_or(dir).to_string()
    };
    let mut out = format!("# {title}\n\n");
    if !dir.is_empty() {
        out.push_str("- [返回上级](../index.md)\n\n");
    }
    out.push_str(&format!(
        "本目录共 {} 个对象（上限 {MAX_OBJECTS}）。\n\n",
        entries.len()
    ));
    for entry in entries.iter().take(MAX_OBJECTS) {
        let summary = if entry.summary.is_empty() {
            String::new()
        } else {
            format!(" — {}", entry.summary)
        };
        out.push_str(&format!("- [{}]({}){summary}\n", entry.title, entry.href));
    }
    if entries.len() > MAX_OBJECTS {
        out.push_str(&format!(
            "\n> 还有 {} 个对象未列出，请按目录分组（每组 ≤{MAX_OBJECTS}）。\n",
            entries.len() - MAX_OBJECTS
        ));
    }
    out
}

/// Extract a short summary: first non-empty, non-heading line, bounded.
pub fn summarize(content: &str, max_chars: usize) -> String {
    let line = content
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty() && !l.starts_with('#') && !l.starts_with("```"))
        .unwrap_or("");
    let mut s: String = line.chars().take(max_chars).collect();
    if line.chars().count() > max_chars {
        s.push('…');
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_document_is_not_split() {
        let r = split_markdown("a.md", "# t\n\nbody\n");
        assert!(!r.split);
        assert_eq!(r.parts.len(), 1);
        assert_eq!(r.parts[0].path, "a.md");
    }

    #[test]
    fn long_document_splits_on_headings_and_fits() {
        let mut text = String::from("# top\n\n");
        for i in 0..12 {
            text.push_str(&format!("## section {i}\n\n"));
            for j in 0..40 {
                text.push_str(&format!("line {i}-{j} with some text\n"));
            }
        }
        let r = split_markdown("docs/x/modules/m.md", &text);
        assert!(r.split);
        assert!(r.parts.len() >= 2);
        assert!(r.parts.iter().all(|p| count_lines(&p.content) <= MAX_LINES));
        assert_eq!(r.parts[0].path, "docs/x/modules/m.md");
        assert_eq!(r.parts[1].path, "docs/x/modules/m-2.md");
        assert!(r.parts[1].content.starts_with("## "));
    }

    #[test]
    fn exact_limit_is_kept() {
        let text: String = (0..MAX_LINES).map(|i| format!("l{i}\n")).collect();
        assert_eq!(count_lines(&text), MAX_LINES);
        assert!(!split_markdown("a.md", &text).split);
    }

    #[test]
    fn suggested_paths_bucket_large_sets() {
        let names: Vec<String> = (0..25).map(|i| format!("m{i:02}")).collect();
        let paths = suggest_paths(&names, "modules");
        assert_eq!(paths.len(), 25);
        assert!(paths
            .iter()
            .all(|(n, p)| p.starts_with("modules/g") && p.ends_with(&format!("{n}.md"))));
        let small = suggest_paths(&names[..3], "modules");
        assert_eq!(small[0].1, "modules/m00.md");
    }

    #[test]
    fn index_lists_at_most_ten_objects() {
        let entries: Vec<IndexEntry> = (0..14)
            .map(|i| IndexEntry {
                title: format!("t{i}"),
                href: format!("t{i}.md"),
                summary: String::new(),
            })
            .collect();
        let md = render_index_md("modules", &entries);
        assert!(md.starts_with("# modules"));
        assert!(md.contains("本目录共 14 个对象"));
        assert!(md.contains("t9.md"));
        assert!(!md.contains("t10.md"));
        assert!(md.contains("还有 4 个对象未列出"));
    }

    #[test]
    fn directories_include_all_ancestors() {
        let dirs = directories(&["docs/f/a/b.md".into(), "docs/f/index.md".into()]);
        assert!(dirs.contains(&"docs/f/a".to_string()));
        assert!(dirs.contains(&"docs/f".to_string()));
        assert!(dirs.contains(&"docs".to_string()));
        assert!(dirs.iter().any(|d| d.is_empty()));
    }
}
