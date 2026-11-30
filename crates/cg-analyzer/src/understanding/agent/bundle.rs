//! Bundle generation: an [`AgentSpec`] → the resource files registered per
//! category (prompts, skill files, the **role-scoped** tool manifest) and the
//! plain-content JSON projections behind `cg-cli agent-register --print`,
//! `deploy/opencode/agent.json` and `tests/agent_bundle.rs`. Pure functions.

use super::AgentSpec;
use crate::understanding::tools;
use serde::Serialize;
use serde_json::{json, Value};

/// Schema of the multi-agent document ([`agents_json`]).
pub const AGENTS_SCHEMA: &str = "code-grapher/understanding/agents/1";

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ResourceFile {
    pub path: String,
    pub content: String,
    #[serde(rename = "executable")]
    pub executable: bool,
}

/// Everything that gets registered for one agent.
#[derive(Debug, Clone, Serialize)]
pub struct AgentBundle {
    pub name: String,
    pub skill: String,
    /// `ToolRole::as_str` of the spec.
    pub role: String,
    pub prompts: Vec<ResourceFile>,
    pub skills: Vec<ResourceFile>,
    /// `manifest.json` (this role's tools only) + `README.md`.
    pub tools: Vec<ResourceFile>,
}

pub fn text(path: &str, content: &str) -> ResourceFile {
    ResourceFile {
        path: path.to_string(),
        content: content.to_string(),
        executable: false,
    }
}

/// Prompt files of an agent: always `soul.md`, `how.md`, `output.md`.
pub fn prompts(soul: &str, how: &str, output: &str) -> Vec<ResourceFile> {
    vec![
        text("soul.md", soul),
        text("how.md", how),
        text("output.md", output),
    ]
}

/// Skill files rooted at `<skill>/`: `SKILL.md`, then `references/<name>`.
pub fn skill(skill: &str, md: &str, references: &[(&str, &str)]) -> Vec<ResourceFile> {
    let mut files = vec![text(&format!("{skill}/SKILL.md"), md)];
    files.extend(
        references
            .iter()
            .map(|(name, content)| text(&format!("{skill}/references/{name}"), content)),
    );
    files
}

/// Bundle of one spec: its prompts, its skill and only its role's manifest.
pub fn of(spec: &AgentSpec) -> AgentBundle {
    let manifest =
        serde_json::to_string_pretty(&tools::manifest_for(spec.role)).expect("manifest is json");
    AgentBundle {
        name: spec.name.to_string(),
        skill: spec.skill.to_string(),
        role: spec.role.as_str().to_string(),
        prompts: spec.prompts.clone(),
        skills: spec.skills.clone(),
        tools: vec![
            text("manifest.json", &manifest),
            text("README.md", &tools_readme(spec.name, spec.skill)),
        ],
    }
}

/// Plain-content projection of one agent (no base64); one entry of [`agents_json`].
pub fn agent_json(spec: &AgentSpec) -> Value {
    let b = of(spec);
    let files = |rows: &[ResourceFile]| -> Vec<Value> {
        rows.iter()
            .map(|f| json!({ "path": f.path, "content": f.content }))
            .collect()
    };
    json!({
        "name": b.name,
        "skill": b.skill,
        "role": b.role,
        "prompts": files(&b.prompts),
        "skills": files(&b.skills),
        "tools": files(&b.tools),
    })
}

/// `{schema: code-grapher/understanding/agents/1, agents: [...]}`, one entry
/// per spec, in order.
pub fn agents_json(specs: &[AgentSpec]) -> Value {
    json!({
        "schema": AGENTS_SCHEMA,
        "agents": specs.iter().map(agent_json).collect::<Vec<_>>(),
    })
}

/// Tool names of a `manifest.json` text, in order.
pub fn manifest_tool_names(manifest: &str) -> Vec<String> {
    let value: Value = serde_json::from_str(manifest).expect("manifest.json parses");
    value["tools"]
        .as_array()
        .expect("manifest.tools")
        .iter()
        .map(|t| t["name"].as_str().expect("tool name").to_string())
        .collect()
}

/// The tools category is a plain file store on the control plane; these files
/// only document the gateway the agent reaches over HTTP.
fn tools_readme(agent: &str, skill: &str) -> String {
    format!(
        "# cg tool gateway (reference)\n\n\
These files describe the HTTP tool gateway used by the `{agent}` agent. \
They are documentation for the control plane, not executable tools.\n\n\
- `manifest.json` — machine-readable tool list (`code-grapher/understanding/tools/1`), \
scoped to this agent's role: only these tools accept its session token.\n\
- Transport: `POST <cg-server>/api/tools/<name>` with `Authorization: Bearer <session token>` \
and a JSON object body. The base URL and token are in the `TOOLS:` / `TOKEN:` header lines of every task.\n\
- Failures are `{{error, code, hint}}`; `invalid_tree` lists every `path: message` pair.\n\
- The agent calls the gateway through bash + curl; see the `{skill}` skill.\n"
    )
}
