//! Unit tests of `report.rs`: the typed view of a staged report (`parse`
//! only accepts the path derived from the module), the placeholder of a
//! failed review, and the aggregate documents (`review/index.md` table with
//! the per-module relation column, byte-stable `review.json`).

use super::*;

/// The report path the gateway derives from `module` (`review/<slug>.json`).
fn path_of(module: &str) -> String {
    crate::understanding::tools::report::report_path(module).unwrap()
}

/// File name of a report path: the link target of an index row.
fn file_of(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

fn sample(module: &str) -> Value {
    json!({
        "schema": REPORT_SCHEMA,
        "module": module,
        "verdict": "confirmed",
        "verdicts": [{
            "caller_qual": "run", "callee_name": "helper",
            "verdict": "confirmed", "note": "run calls helper at src/lib.rs:2"
        }, {
            "relation": "run -> ghost", "verdict": "unverified",
            "note": "comment only; no source evidence"
        }],
        "summary": "flows match",
        "dynamic_facts": [{
            "kind": "callback", "subject": "run", "object": "visit",
            "confidence": 0.9, "evidence": "src/lib.rs:2"
        }],
        "edges": [{
            "caller_qual": "run", "callee_name": "helper", "kind": "direct_fn",
            "confidence": 0.9, "evidence": "src/lib.rs:2", "line": 2
        }, {
            "caller_qual": "run", "callee_name": "ghost",
            "kind": "direct_fn", "confidence": 0.5
        }],
        "missing": ["web/src 文档缺失"]
    })
}

#[test]
fn parse_accepts_gateway_valid_reports_and_rejects_the_rest() {
    let ok = parse("review/src.json", &sample("src").to_string()).unwrap();
    assert_eq!(ok.report.module, "src");
    assert_eq!(ok.path, "review/src.json");
    assert_eq!(ok.report.edges.len(), 2);
    assert_eq!(ok.report.edges[0].callee_name, "helper");
    assert!(has_evidence(&ok.report.edges[0]) && !has_evidence(&ok.report.edges[1]));
    // the original per-relation verdict contract is preserved verbatim
    assert_eq!(ok.report.verdicts.len(), 2);
    assert_eq!(ok.report.verdicts[0].relation, "run -> helper");
    assert_eq!(ok.report.verdicts[0].verdict, "confirmed");
    assert_eq!(
        ok.report.verdicts[0].note.as_deref(),
        Some("run calls helper at src/lib.rs:2")
    );
    assert_eq!(ok.report.verdicts[1].verdict, "unverified");
    assert_eq!(ok.report.verdicts[1].relation, "run -> ghost");

    let bad = parse("review/src.json", "{\"schema\":\"x\"}");
    assert!(bad.unwrap_err().to_string().contains("schema must be"));
    assert!(parse("review/src.json", "not json").is_err());
    assert!(parse("modules/x.md", &sample("src").to_string()).is_err());
    // the report of another module is not accepted under `review/src.json`
    assert!(parse("review/src.json", &sample("other").to_string()).is_err());
}

#[test]
fn parse_requires_the_path_derived_from_the_module() {
    // A name without a plain slug (`|`) has the hashed file, and only that
    // one parses; a stale plain name is rejected by the gateway validator.
    let slug = crate::understanding::tools::slug::slug_of("a|x").unwrap();
    assert!(slug.starts_with('u') && slug.len() == 17, "{slug}");
    assert_eq!(path_of("a|x"), format!("review/{slug}.json"));
    let content = sample("a|x").to_string();
    assert!(
        parse("review/a.json", &content).is_err(),
        "a stale file name"
    );
    assert!(
        parse("review/a-x.json", &content).is_err(),
        "a mangled name"
    );
    let ok = parse(&path_of("a|x"), &content).unwrap();
    assert_eq!(ok.path, path_of("a|x"));
    assert_eq!(ok.report.module, "a|x");
    // The placeholder of such a module parses under the same hashed path.
    let p = parse(&path_of("a|x"), &to_json(&placeholder("a|x", "blocked"))).unwrap();
    assert_eq!(p.report.verdict, UNVERIFIED);
}

#[test]
fn placeholder_is_a_valid_unverified_report_with_the_reason() {
    let p = placeholder("src", "  blocked: no time  ");
    assert_eq!(p.verdict, UNVERIFIED);
    assert_eq!(p.missing, vec!["blocked: no time".to_string()]);
    assert!(p.edges.is_empty() && p.dynamic_facts.is_empty());
    let parsed = parse("review/src.json", &to_json(&p)).unwrap();
    assert_eq!(parsed.report, p);
    let long = placeholder("src", &"x".repeat(1000));
    assert_eq!(long.missing[0].chars().count(), report::MAX_TEXT);
    assert!(long.missing[0].ends_with('…'));
    assert_eq!(placeholder("m", "").missing, vec!["unknown reason"]);
}

#[test]
fn summarize_sorts_modules_and_counts_verdicts() {
    let reports = vec![
        parse("review/b.json", &sample("b").to_string()).unwrap(),
        parse(&path_of("a|x"), &to_json(&placeholder("a|x", "blocked"))).unwrap(),
        parse("review/c.json", &sample("c").to_string()).unwrap(),
    ];
    let s = summarize(&reports);
    assert_eq!(s.schema, SUMMARY_SCHEMA);
    assert_eq!(
        s.modules
            .iter()
            .map(|m| m.module.as_str())
            .collect::<Vec<_>>(),
        ["a|x", "b", "c"]
    );
    assert_eq!(
        s.counts,
        Counts {
            modules: 3,
            confirmed: 2,
            incorrect: 0,
            unverified: 1,
            relations: RelationCounts {
                confirmed: 2,
                incorrect: 0,
                unverified: 2,
            },
            dynamic_facts: 2,
            edges: 4,
        }
    );
    assert_eq!(s.modules[0].report, path_of("a|x"));
    assert_eq!(
        s.modules[0].relations,
        RelationCounts::default(),
        "a placeholder has no relation verdicts"
    );
    assert_eq!(
        s.modules[1].relations,
        RelationCounts {
            confirmed: 1,
            incorrect: 0,
            unverified: 1,
        }
    );
    assert_eq!(s.modules[1].missing, vec!["web/src 文档缺失".to_string()]);
}

#[test]
fn index_is_a_table_without_list_rows_and_json_is_byte_stable() {
    let a_path = path_of("a|x");
    let a_file = file_of(&a_path).to_string();
    let reports = vec![
        parse("review/src.json", &sample("src").to_string()).unwrap(),
        parse(
            &a_path,
            &to_json(&placeholder("a|x", "blocked: | no\ntime")),
        )
        .unwrap(),
    ];
    let summary = summarize(&reports);
    assert_eq!(
        summary.counts.relations,
        RelationCounts {
            confirmed: 1,
            incorrect: 0,
            unverified: 1,
        }
    );
    let index = render_index(&summary);
    assert!(index.starts_with(
        "# 模块评审\n\n共 2 个模块：confirmed 1 · incorrect 0 · unverified 1；\
关系结论 confirmed 1 · incorrect 0 · unverified 1。动态事实 1 · 补全边 2。\
机器可读摘要在 [`review.json`](../review.json)。\n\n\
| 模块 | 报告 | 结论 | 关系 (c/i/u) | 动态事实 | 补全边 | 缺失 |\n\
| --- | --- | --- | --- | --- | --- | --- |\n"
    ));
    // The hashed file name is the link target; the cell escapes `|`.
    assert!(index.contains(&format!(
        "| `a\\|x` | [{a_file}]({a_file}) | unverified | 0/0/0 | 0 | 0 | 1：blocked: \\| no time |\n"
    )));
    assert!(index.contains(
        "| `src` | [src.json](src.json) | confirmed | 1/0/1 | 1 | 2 | 1：web/src 文档缺失 |\n"
    ));
    assert_eq!(index.lines().filter(|l| l.starts_with("| `")).count(), 2);
    assert!(
        !index.contains("\n- ["),
        "no list rows in a directory index"
    );
    let json = render_json(&summary);
    assert!(json.contains("\"schema\": \"code-grapher/understanding/review/1\""));
    assert!(json.contains("\"relations\": {"));
    assert_eq!(json, render_json(&summarize(&reports)));
    assert!(!json.contains("session"), "no session ids in the document");
}
