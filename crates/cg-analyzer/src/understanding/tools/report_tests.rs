//! Pure validator tests of `report.rs`: argument validation, path rules and
//! schema violations. No database and no staging area are involved.

use super::*;
use serde_json::json;

#[test]
fn report_validation() {
    let (path, typed) = validate_report(&json!({ "report": sample_report() })).unwrap();
    assert_eq!(path, "review/crates-cg--core.json");
    let typed_json = serde_json::to_value(&typed).unwrap();
    assert_eq!(typed.verdict, "confirmed");
    assert_eq!(typed.dynamic_facts[0].line, Some(42));
    assert!(typed.edges[0].evidence.is_none());
    assert!(typed_json["edges"][0].get("evidence").is_none());
    // `content` + the derived path is accepted; any other well-formed
    // `review/<slug>.json` is an `invalid_report` naming the derived path
    let content = sample_report().to_string();
    let args = json!({ "content": content, "path": "review/crates-cg--core.json" });
    assert_eq!(
        validate_report(&args).unwrap().0,
        "review/crates-cg--core.json"
    );
    let args = json!({ "content": content, "path": "review/x.json" });
    let err = validate_report(&args).unwrap_err();
    assert_eq!(err.code, "invalid_report", "{err}");
    let msg = err.error;
    assert!(
        msg.contains("path must be") && msg.contains("review/crates-cg--core.json"),
        "{msg}"
    );
}

#[test]
fn report_path_rules() {
    assert_eq!(report_path("web/src").unwrap(), "review/web-src.json");
    // A name without a plain slug gets the hashed slug, never an error
    let hashed = report_path("../etc").unwrap();
    assert!(
        hashed.starts_with("review/u") && hashed.ends_with(".json"),
        "{hashed}"
    );
    assert_eq!(hashed.len(), "review/u".len() + 16 + ".json".len());
    assert_eq!(validate_report_path(&hashed).unwrap(), hashed);
    assert!(report_path("").is_err());
    for bad in [
        "overview.md",
        "docs/f/review/a.json",
        "review/a/b.json",
        "review/.json",
        "review/a.txt",
        "review/../a.json",
        "review/a",
        "/review/a.json",
        "review/..-etc.json",
        "review/a.json.json",
    ] {
        assert!(validate_report_path(bad).is_err(), "{bad} must be rejected");
    }
    // `_` and a doubled `-` (the literal `-` of `crates/cg-core`) are plain slugs
    for good in ["review/mod_1.json", "review/crates-cg--core.json"] {
        assert_eq!(validate_report_path(good).unwrap(), good, "{good}");
    }
}

#[test]
fn schema_violations_are_invalid_report() {
    let base = sample_report();
    let case = |v: Value| json!({ "report": v });
    let mut cases: Vec<(Value, &str)> = Vec::new();
    let mut v = base.clone();
    v["schema"] = json!("code-grapher/understanding/review-report/2");
    cases.push((case(v), "schema must be"));
    let mut v = base.clone();
    v["verdict"] = json!("maybe");
    cases.push((case(v), "verdict must be one of"));
    let mut v = base.clone();
    v["dynamic_facts"][0]["kind"] = json!("direct_fn");
    cases.push((case(v), "fact kind must be one of"));
    let mut v = base.clone();
    v["dynamic_facts"][0]["confidence"] = json!(1.5);
    cases.push((case(v), "confidence must be within"));
    let mut v = base.clone();
    v["dynamic_facts"][0]["confidence"] = json!("high");
    cases.push((case(v), "confidence must be a number"));
    let mut v = base.clone();
    v["dynamic_facts"][0]["evidence"] = json!(42);
    cases.push((case(v), "evidence must be a string"));
    let mut v = base.clone();
    v["edges"][0]["line"] = json!(0);
    cases.push((case(v), "line must be a positive"));
    let mut v = base.clone();
    v["edges"][0]["kind"] = json!("guess");
    cases.push((case(v), "edge kind must be an edge kind"));
    let mut v = base.clone();
    v["extra"] = json!(1);
    cases.push((case(v), "unknown field \"extra\""));
    let mut v = base.clone();
    v["missing"] = json!(["ok", ""]);
    cases.push((case(v), "missing entries must be non-empty"));
    let mut v = base.clone();
    v.as_object_mut().unwrap().remove("module");
    cases.push((case(v), "module is required"));
    cases.push((
        json!({ "report": base.clone(), "path": "modules/a/index.md" }),
        "path must be review/<slug>.json",
    ));
    cases.push((json!({ "report": "not json" }), "not valid JSON"));
    for (args, expect) in cases {
        let err = validate_report(&args).unwrap_err();
        assert_eq!(err.code, "invalid_report", "{args}: {err}");
        assert!(err.error.contains(expect), "{args}: {err}");
    }
    assert_eq!(validate_report(&json!({})).unwrap_err().code, "bad_request");
    let mut minimal = base;
    minimal.as_object_mut().unwrap().remove("summary");
    minimal["dynamic_facts"] = json!([]);
    minimal["edges"] = json!(null);
    assert!(validate_report(&case(minimal)).is_ok());
}
