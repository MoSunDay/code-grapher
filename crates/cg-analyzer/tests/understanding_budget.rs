//! Prompt-size budget: each document prompt must fit the local model's window
//! (`digest::caps`); Ollama truncates over-long prompts from the front.

use cg_analyzer::understanding::digest::{self, caps};
use cg_analyzer::understanding::prompts;
use cg_analyzer::understanding::render;

/// Digest with every cap exhausted: code-like ASCII for symbols/edges (the
/// cheap case) and CJK prose for README/manifest (the expensive case).
fn worst_case_digest() -> digest::RepoDigest {
    let symbols = |n: usize, prefix: &str| {
        (0..n)
            .map(|i| digest::SymbolBrief {
                kind: "function".into(),
                name: format!("{prefix}_symbol_{i}"),
                qual_path: format!(
                    "crates/cg_example/src/module_{i}/handlers::{prefix}_symbol_{i}"
                ),
                file: format!("crates/cg_example/src/module_{i}/handlers.rs"),
                line: i as i64 * 7,
                is_pub: true,
            })
            .collect()
    };
    digest::RepoDigest {
        repo_name: "demo".into(),
        git_url: Some("github.com/example/demo".into()),
        file_count: 300,
        loc_total: 120_000,
        symbol_total: 4_000,
        edge_total: 9_000,
        languages: vec![("rust".into(), 200), ("typescript".into(), 100)],
        symbol_kinds: vec![("function".into(), 2000), ("struct".into(), 600)],
        modules: (0..caps::MODULES)
            .map(|i| digest::ModuleBrief {
                name: format!("crates/cg_module_{i}"),
                files: 12,
                loc: 4_000 + i as i64,
                sample: (0..3)
                    .map(|j| format!("crates/cg_module_{i}/src/part_{j}.rs"))
                    .collect(),
            })
            .collect(),
        key_symbols: symbols(caps::KEY_SYMBOLS, "key"),
        entry_points: symbols(caps::ENTRY_POINTS, "entry"),
        top_files: (0..caps::TOP_FILES)
            .map(|i| digest::FileBrief {
                path: format!("crates/cg_module_{i}/src/deeply/nested/handler_{i}.rs"),
                loc: 1_200 + i as i64,
                lang: Some("rust".into()),
                symbols: 40,
            })
            .collect(),
        call_edges: (0..caps::EDGES as usize)
            .map(|i| {
                (
                    format!("crates/cg_module_{i}/src/lib::caller_{i}"),
                    format!("callee_{i}"),
                    "call".into(),
                )
            })
            .collect(),
        readme:
            "这是一段中文说明，描述项目背景、目标用户与核心能力，用于模拟真实 README 的语言密度。"
                .repeat(40),
        manifest: "[package]\nname = \"demo\"\nversion = \"0.1.0\"\n".repeat(10),
        samples: (0..caps::SAMPLE_FILES)
            .map(|i| (format!("src/sample_{i}.rs"), "// fn body\n".repeat(200)))
            .collect(),
    }
}

/// Per document: (path, digest tokens, full prompt tokens, truncated sections, lead section kept).
fn sizes(d: &digest::RepoDigest) -> Vec<(&'static str, usize, usize, usize, bool)> {
    prompts::SPECS
        .iter()
        .map(|spec| {
            let sections = prompts::sections_for(spec);
            let body = render::render(d, sections, prompts::DIGEST_TOKEN_BUDGET);
            let prompt = prompts::build(spec, &body, "demo");
            let trimmed = body.matches("已达上下文预算").count();
            let lead_kept = body.contains(&format!(
                "\n## {}",
                heading(sections[0]).unwrap_or_default()
            ));
            (
                spec.path,
                render::estimate_tokens(&body),
                render::estimate_tokens(&prompt),
                trimmed,
                lead_kept,
            )
        })
        .collect()
}

/// Heading text of a section, as rendered by `render::render`.
fn heading(s: render::Section) -> Option<&'static str> {
    match s {
        render::Section::Files => Some("Largest files"),
        render::Section::Symbols => Some("Key public symbols"),
        render::Section::Entries => Some("Entry points"),
        render::Section::Edges => Some("Call edges"),
        render::Section::Readme => Some("README excerpt"),
        render::Section::Manifest => Some("Manifest excerpt"),
        render::Section::Samples => Some("Source samples"),
    }
}

fn print_rows(rows: &[(&'static str, usize, usize, usize, bool)]) {
    for (path, body, prompt, trimmed, lead_kept) in rows {
        println!("{path:<16} digest ~{body:>4} tokens | prompt ~{prompt:>4} tokens | trimmed: {trimmed} | lead section kept: {lead_kept}");
    }
}

fn assert_within_budget(rows: &[(&'static str, usize, usize, usize, bool)]) {
    for (path, body, prompt, _, _) in rows {
        assert!(
            body <= &prompts::DIGEST_TOKEN_BUDGET,
            "{path} digest is ~{body} tokens (budget {})",
            prompts::DIGEST_TOKEN_BUDGET
        );
        assert!(
            prompt <= &prompts::PROMPT_TOKEN_BUDGET,
            "{path} prompt is ~{prompt} tokens (budget {})",
            prompts::PROMPT_TOKEN_BUDGET
        );
    }
}

#[test]
fn every_prompt_stays_within_budget() {
    let rows = sizes(&worst_case_digest());
    print_rows(&rows);
    assert_within_budget(&rows);
    // The highest-priority section of every document must survive the trim.
    assert!(
        rows.iter().all(|(_, _, _, _, lead_kept)| *lead_kept),
        "lead section dropped: {rows:?}"
    );
}

/// Prints real per-document prompt sizes (estimated tokens) for a live DB (read-only):
/// `CG_BUDGET_DB=/path/code-grapher.db CG_BUDGET_REPO=1 cargo test -p cg-analyzer --test understanding_budget -- --ignored --nocapture`
/// With `CG_BUDGET_DUMP=<dir>` the full prompts are written there for inspection.
#[tokio::test]
#[ignore]
async fn print_real_prompt_sizes() {
    let (Ok(db), Ok(repo_id)) = (
        std::env::var("CG_BUDGET_DB"),
        std::env::var("CG_BUDGET_REPO"),
    ) else {
        return;
    };
    let conn = cg_db::open_local(std::path::Path::new(&db))
        .await
        .expect("open db");
    let repo = cg_db::repos::get(&conn, repo_id.parse().expect("repo id"))
        .await
        .expect("repo")
        .expect("repo exists");
    let d = digest::build(&conn, &repo).await.expect("digest");
    println!(
        "digest: {} modules, {} key symbols, {} entries, {} edges, readme {} chars, samples {}",
        d.modules.len(),
        d.key_symbols.len(),
        d.entry_points.len(),
        d.call_edges.len(),
        d.readme.chars().count(),
        d.samples.len()
    );
    let dump = std::env::var("CG_BUDGET_DUMP").ok();
    for spec in prompts::SPECS {
        let body = render::render(
            &d,
            prompts::sections_for(spec),
            prompts::DIGEST_TOKEN_BUDGET,
        );
        let prompt = prompts::build(spec, &body, &repo.name);
        if let Some(dir) = &dump {
            let _ = std::fs::create_dir_all(dir);
            let _ = std::fs::write(
                std::path::Path::new(dir).join(format!("{}.prompt.md", spec.path)),
                &prompt,
            );
        }
    }
    let rows = sizes(&d);
    print_rows(&rows);
    assert_within_budget(&rows);
}
