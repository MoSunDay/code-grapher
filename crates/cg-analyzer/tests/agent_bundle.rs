//! The deployed agent bundle (`deploy/opencode/agent.json`, produced by
//! `cg-cli agent-register --print`) must stay identical to what the code
//! builds from `.opencode/` and the role-scoped tool manifests, so the
//! control plane and the repository never disagree about what the agents run
//! with — and each agent must only ever see its own role's tools.

use cg_analyzer::understanding::agent::{self, bundle, review, AgentSpec};
use cg_analyzer::understanding::{tasks, tools, validate};
use serde_json::{json, Value};

const DEPLOYED: &str = include_str!("../../../deploy/opencode/agent.json");
const DRIFT: &str = "deploy/opencode/agent.json drifted; regenerate with \
`cargo run -q -p cg-cli -- agent-register --print > deploy/opencode/agent.json`";
const CATEGORIES: [&str; 3] = ["prompts", "skills", "tools"];
const PRODUCTION_WRITES: [&str; 5] = [
    "ensure_module_chain",
    "ensure_index_md",
    "write_artifact",
    "split_markdown",
    "finalize_artifacts",
];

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

fn content<'a>(v: &'a Value, category: &str, path: &str) -> &'a str {
    files(v, category)
        .iter()
        .find(|f| f["path"] == path)
        .unwrap_or_else(|| panic!("{category}/{path} is deployed"))["content"]
        .as_str()
        .expect("plain content")
}

fn manifest(v: &Value) -> Value {
    serde_json::from_str(content(v, "tools", "manifest.json")).expect("tools/manifest.json parses")
}

fn names<'a>(v: &'a Value, category: &str, key: &str) -> Vec<&'a str> {
    v[category]
        .as_array()
        .expect(category)
        .iter()
        .map(|a| a[key].as_str().expect(key))
        .collect()
}

fn agents(v: &Value) -> &[Value] {
    v["agents"].as_array().expect("agents[]")
}

fn deployed_agent(name: &str) -> Value {
    agents(&deployed())
        .iter()
        .find(|a| a["name"] == name)
        .unwrap_or_else(|| panic!("{name} is deployed"))
        .clone()
}

#[test]
fn deployed_bundle_equals_bundle_json() {
    assert_eq!(deployed(), agent::bundle_json(), "{DRIFT}");
}

/// Byte-level drift: `--print` is `println!("{}", to_string_pretty(..))`, so a
/// regenerated file must reproduce the deployed one exactly.
#[test]
fn deployed_file_is_exactly_what_agent_register_print_emits() {
    let printed = format!(
        "{}\n",
        serde_json::to_string_pretty(&agent::bundle_json()).unwrap()
    );
    assert_eq!(DEPLOYED, printed, "{DRIFT}");
}

#[test]
fn bundle_lists_both_agents_with_their_roles() {
    let v = deployed();
    assert_eq!(v["schema"], "code-grapher/understanding/agents/1");
    assert_eq!(v.as_object().unwrap().len(), 2, "only schema + agents");
    assert_eq!(
        names(&v, "agents", "name"),
        ["cg-repo-understanding", "cg-repo-review"]
    );
    assert_eq!(
        names(&v, "agents", "skill"),
        ["repo-understanding", "repo-understanding-review"]
    );
    assert_eq!(names(&v, "agents", "role"), ["production", "review"]);
    assert_eq!(
        names(&v, "agents", "name"),
        ["cg-repo-understanding", review::AGENT_NAME]
    );
    let specs = agent::specs();
    assert_eq!(specs.len(), 2);
    assert_eq!(specs[0].name, agent::AGENT_NAME);
    assert_eq!(specs[1].name, review::AGENT_NAME);
    assert_eq!(specs[1].skill, review::SKILL_NAME);
    assert_eq!(bundle::agents_json(&specs), v);
    assert_eq!(
        bundle::agent_json(&specs[1]),
        deployed_agent("cg-repo-review")
    );
}

#[test]
fn every_agent_has_soul_how_output_its_skill_and_tool_docs() {
    for a in agents(&deployed()) {
        let (name, skill) = (a["name"].as_str().unwrap(), a["skill"].as_str().unwrap());
        assert_eq!(
            paths(a, "prompts"),
            ["soul.md", "how.md", "output.md"],
            "{name}"
        );
        for cat in CATEGORIES {
            assert!(!files(a, cat).is_empty(), "{name}/{cat} is empty");
            let mut seen = std::collections::BTreeSet::new();
            for f in files(a, cat) {
                let path = f["path"].as_str().unwrap();
                assert!(seen.insert(path), "{name}/{cat}/{path} is duplicated");
                assert!(
                    f.get("content_b64").is_none(),
                    "{name}/{cat}/{path} is base64"
                );
                assert!(
                    f["content"].as_str().is_some_and(|c| !c.trim().is_empty()),
                    "{name}/{cat}/{path} has no plain content"
                );
            }
        }
        let skills = paths(a, "skills");
        assert_eq!(skills[0], format!("{skill}/SKILL.md"));
        assert!(
            skills.iter().all(|p| p.starts_with(&format!("{skill}/"))),
            "{name}"
        );
        assert_eq!(paths(a, "tools"), ["manifest.json", "README.md"]);
        let readme = content(a, "tools", "README.md");
        assert!(
            readme.contains(&format!("`{name}` agent"))
                && readme.contains(&format!("`{skill}` skill"))
        );
        assert!(readme.contains("/api/tools/<name>"));
    }
    assert_eq!(
        paths(&deployed_agent("cg-repo-understanding"), "skills").join(","),
        "repo-understanding/SKILL.md,repo-understanding/references/tools.md,\
repo-understanding/references/layout.md,repo-understanding/references/chain.md"
    );
    assert_eq!(
        paths(&deployed_agent("cg-repo-review"), "skills").join(","),
        "repo-understanding-review/SKILL.md,repo-understanding-review/references/report.md,\
repo-understanding-review/references/tools.md"
    );
}

#[test]
fn each_agent_manifest_lists_exactly_its_roles_tools() {
    let v = deployed();
    for a in agents(&v) {
        let role = tools::ToolRole::parse(a["role"].as_str().unwrap()).expect("known role");
        let m = manifest(a);
        assert_eq!(m, tools::manifest_for(role), "manifest of {}", a["name"]);
        assert_eq!(m["schema"], "code-grapher/understanding/tools/1");
        assert_eq!(m["transport"], "http");
        let listed: Vec<&str> = m["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| {
                assert!(t["description"].as_str().is_some_and(|d| !d.is_empty()));
                t["name"].as_str().unwrap()
            })
            .collect();
        assert_eq!(listed, role.tools(), "tools of the {} agent", a["name"]);
        assert!(
            listed.iter().all(|n| tools::TOOL_NAMES.contains(n)),
            "{} lists an unknown tool",
            a["name"]
        );
        assert_eq!(
            bundle::manifest_tool_names(content(a, "tools", "manifest.json")),
            listed
        );
    }
    let production_manifest = manifest(&deployed_agent("cg-repo-understanding"));
    let review_manifest = manifest(&deployed_agent("cg-repo-review"));
    let production = names(&production_manifest, "tools", "name");
    let review = names(&review_manifest, "tools", "name");
    assert_eq!(production, tools::PRODUCTION_TOOLS);
    assert_eq!(review, tools::REVIEW_TOOLS);
    assert_eq!(
        production,
        tools::TOOL_NAMES[..tools::PRODUCTION_TOOLS.len()]
    );
    for write in PRODUCTION_WRITES {
        assert!(production.contains(&write));
        assert!(!review.contains(&write), "review manifest lists {write}");
    }
    assert!(review.contains(&"write_review_report") && review.contains(&"read_ast_baseline"));
    assert!(!production.contains(&"write_review_report"));
    let mut union = production.clone();
    union.extend(review.iter().copied().filter(|n| !production.contains(n)));
    assert_eq!(union, tools::TOOL_NAMES);
}

#[test]
fn production_bundle_and_spec_keep_their_identity() {
    let spec = agent::production();
    assert_eq!(
        (spec.name, spec.skill),
        (agent::AGENT_NAME, agent::SKILL_NAME)
    );
    assert_eq!(spec.role, tools::ToolRole::Production);
    let b = agent::bundle();
    assert_eq!(
        (b.name.as_str(), b.skill.as_str(), b.role.as_str()),
        (spec.name, spec.skill, "production")
    );
    let plain = |files: &[agent::ResourceFile]| {
        files
            .iter()
            .map(|f| json!({ "path": f.path, "content": f.content }))
            .collect::<Vec<_>>()
    };
    let deployed_production = deployed_agent(agent::AGENT_NAME);
    assert_eq!(json!(plain(&b.prompts)), deployed_production["prompts"]);
    assert_eq!(json!(plain(&b.skills)), deployed_production["skills"]);
    assert_eq!(json!(plain(&b.tools)), deployed_production["tools"]);
    let decoded = agent::decode_files(&agent::encode_files(&b.prompts));
    assert_eq!(
        decoded[1],
        ("how.md".to_string(), agent::PROMPT_HOW.to_string())
    );
}

#[test]
fn review_prompts_instruct_review_only_behaviour_without_secrets() {
    let a = deployed_agent("cg-repo-review");
    let skill = review::SKILL_NAME;
    let docs = [
        content(&a, "prompts", "soul.md"),
        content(&a, "prompts", "how.md"),
        content(&a, "prompts", "output.md"),
        content(&a, "skills", &format!("{skill}/SKILL.md")),
        content(&a, "skills", &format!("{skill}/references/report.md")),
        content(&a, "skills", &format!("{skill}/references/tools.md")),
    ];
    let all = docs.concat();
    for needle in [
        review::AGENT_NAME,
        "review token",
        "评审令牌",
        "write_review_report",
        "read_ast_baseline",
        "review/<slug>.json",
        "code-grapher/understanding/review-report/1",
        "confirmed",
        "incorrect",
        "unverified",
        "dynamic_facts",
        "补全边",
        "completion edges",
        "finalize_artifacts",
        "docs/<feature>/",
    ] {
        assert!(all.contains(needle), "review prompts lack {needle:?}");
    }
    // Production writes are only ever mentioned to forbid them.
    assert!(docs[3].contains("Never produce or modify understanding artifacts"));
    assert!(
        docs[0].contains("唯一的写入是 `write_review_report`"),
        "soul.md names the only write"
    );
    // No credential-looking literal (tokens are 64 hex chars) in any agent text.
    for a in agents(&deployed()) {
        for cat in CATEGORIES {
            for f in files(a, cat) {
                let text = f["content"].as_str().unwrap();
                assert!(
                    !text
                        .as_bytes()
                        .windows(32)
                        .any(|w| w.iter().all(|c| c.is_ascii_hexdigit())),
                    "{}/{}/{} contains a 32+ hex run",
                    a["name"],
                    cat,
                    f["path"]
                );
            }
        }
    }
}

/// The example in `references/report.md` is what the agent will copy: it must
/// pass the gateway's own validator and land on `review/<slug>.json`.
#[test]
fn review_report_example_passes_the_gateway_validator() {
    let skill_md = review::SKILL_REPORT;
    let start = skill_md.find("```json\n").expect("json block") + "```json\n".len();
    let end = skill_md[start..].find("\n```").expect("end of json block") + start;
    let report: Value = serde_json::from_str(&skill_md[start..end]).expect("example is valid JSON");
    let args = json!({ "path": "review/crates-cg--core.json", "report": report });
    let (path, typed) = tools::report::validate_report(&args).expect("example report is accepted");
    assert_eq!(path, "review/crates-cg--core.json");
    assert_eq!(typed.module, "crates/cg-core");
    // Without `path` the gateway derives the same file from the module.
    let (derived, _) =
        tools::report::validate_report(&json!({ "report": report })).expect("derived path");
    assert_eq!(derived, path);
}

#[test]
fn bundle_helpers_root_skills_and_scope_roles() {
    let files = bundle::skill("s", "# skill", &[("tools.md", "t"), ("report.md", "r")]);
    assert_eq!(
        files.iter().map(|f| f.path.as_str()).collect::<Vec<_>>(),
        [
            "s/SKILL.md",
            "s/references/tools.md",
            "s/references/report.md"
        ]
    );
    assert!(files.iter().all(|f| !f.executable && !f.content.is_empty()));
    let spec = AgentSpec {
        name: "a",
        skill: "s",
        prompts: bundle::prompts("x", "y", "z"),
        skills: files,
        role: tools::ToolRole::Review,
    };
    let v = bundle::agent_json(&spec);
    assert_eq!(v["role"], "review");
    assert!(v.get("schema").is_none(), "entries carry no schema");
    assert_eq!(
        bundle::manifest_tool_names(v["tools"][0]["content"].as_str().unwrap()),
        tools::REVIEW_TOOLS
    );
    assert_eq!(bundle::AGENTS_SCHEMA, "code-grapher/understanding/agents/1");
}

#[test]
fn every_task_targets_its_required_doc() {
    assert_eq!(validate::REQUIRED_DOCS.len(), 6);
    assert_eq!(tasks::TASKS.len(), validate::REQUIRED_DOCS.len());
    for (task, required) in tasks::TASKS.iter().zip(validate::REQUIRED_DOCS) {
        assert_eq!(task.path, *required, "task {}", task.id);
    }
}
