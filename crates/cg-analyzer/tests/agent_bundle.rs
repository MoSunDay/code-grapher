//! The deployed agent bundle (`deploy/opencode/agent.json`, produced by
//! `cg-cli agent-register --print`) must stay identical to what the code
//! builds from `.opencode/` and the tool manifest, so the control plane and
//! the repository never disagree about what the agent runs with.

use cg_analyzer::understanding::{agent, tasks, tools, validate};
use serde_json::Value;

const DEPLOYED: &str = include_str!("../../../deploy/opencode/agent.json");
const DRIFT: &str = "deploy/opencode/agent.json drifted; regenerate with \
`cargo run -q -p cg-cli -- agent-register --print > deploy/opencode/agent.json`";
const CATEGORIES: [&str; 3] = ["prompts", "skills", "tools"];

fn deployed() -> Value {
    serde_json::from_str::<Value>(DEPLOYED).expect("deploy/opencode/agent.json is valid JSON")
}

fn files<'a>(v: &'a Value, category: &str) -> &'a [Value] {
    v[category]
        .as_array()
        .unwrap_or_else(|| panic!("bundle has no {category} array"))
        .as_slice()
}

fn paths<'a>(v: &'a Value, category: &str) -> Vec<&'a str> {
    files(v, category)
        .iter()
        .map(|f| f["path"].as_str().expect("every file has a path"))
        .collect()
}

#[test]
fn deployed_bundle_equals_bundle_json() {
    assert_eq!(deployed(), agent::bundle_json(), "{DRIFT}");
}

#[test]
fn prompts_are_exactly_soul_how_output_in_order_and_non_empty() {
    let v = deployed();
    assert_eq!(paths(&v, "prompts"), ["soul.md", "how.md", "output.md"]);
    for f in files(&v, "prompts") {
        assert!(
            f["content"].as_str().is_some_and(|c| !c.trim().is_empty()),
            "{} is empty",
            f["path"]
        );
    }
}

#[test]
fn every_file_is_plain_text_never_base64() {
    let v = deployed();
    for cat in CATEGORIES {
        assert!(!files(&v, cat).is_empty(), "{cat} is empty");
        for f in files(&v, cat) {
            let path = f["path"].as_str().unwrap();
            assert!(f.get("content_b64").is_none(), "{cat}/{path} is base64");
            assert!(
                f["content"].as_str().is_some_and(|c| !c.trim().is_empty()),
                "{cat}/{path} has no plain content"
            );
        }
    }
}

#[test]
fn skill_and_tool_docs_are_deployed() {
    let v = deployed();
    assert_eq!(v["name"], agent::AGENT_NAME);
    assert_eq!(v["skill"], agent::SKILL_NAME);
    assert!(
        paths(&v, "skills").contains(&"repo-understanding/SKILL.md"),
        "skills: {:?}",
        paths(&v, "skills")
    );
    assert!(paths(&v, "tools").contains(&"manifest.json"));
}

#[test]
fn deployed_manifest_lists_every_gateway_tool() {
    let v = deployed();
    let manifest = files(&v, "tools")
        .iter()
        .find(|f| f["path"] == "manifest.json")
        .expect("tools/manifest.json");
    let manifest: Value =
        serde_json::from_str(manifest["content"].as_str().expect("manifest text"))
            .expect("tools/manifest.json parses");
    let names: Vec<&str> = manifest["tools"]
        .as_array()
        .expect("manifest.tools")
        .iter()
        .map(|t| t["name"].as_str().expect("tool name"))
        .collect();
    assert_eq!(names, tools::TOOL_NAMES);
}

#[test]
fn every_task_targets_its_required_doc() {
    assert_eq!(validate::REQUIRED_DOCS.len(), 6);
    assert_eq!(tasks::TASKS.len(), validate::REQUIRED_DOCS.len());
    for (task, required) in tasks::TASKS.iter().zip(validate::REQUIRED_DOCS) {
        assert_eq!(task.path, *required, "task {}", task.id);
    }
}
