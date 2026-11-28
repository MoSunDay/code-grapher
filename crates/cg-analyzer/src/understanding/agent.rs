//! The `cg-repo-understanding` agent and its `repo-understanding` skill,
//! embedded from `.opencode/` and registered idempotently on the opencoder
//! control plane (agents cannot be deleted there, so every start re-syncs).

use super::b64;
use crate::opencode::OpencodeClient;
use crate::understanding::tools;
use anyhow::{anyhow, Context, Result};
use reqwest::StatusCode;
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

pub const AGENT_NAME: &str = "cg-repo-understanding";
pub const SKILL_NAME: &str = "repo-understanding";

pub const PROMPT_SOUL: &str =
    include_str!("../../../../.opencode/agents/cg-repo-understanding/soul.md");
pub const PROMPT_HOW: &str =
    include_str!("../../../../.opencode/agents/cg-repo-understanding/how.md");
pub const PROMPT_OUTPUT: &str =
    include_str!("../../../../.opencode/agents/cg-repo-understanding/output.md");

pub const SKILL_MD: &str = include_str!("../../../../.opencode/skills/repo-understanding/SKILL.md");
pub const SKILL_TOOLS: &str =
    include_str!("../../../../.opencode/skills/repo-understanding/references/tools.md");
pub const SKILL_LAYOUT: &str =
    include_str!("../../../../.opencode/skills/repo-understanding/references/layout.md");
pub const SKILL_CHAIN: &str =
    include_str!("../../../../.opencode/skills/repo-understanding/references/chain.md");

/// Attempts per category before a stale-baseline conflict is given up.
const MAX_ATTEMPTS: u32 = 3;
/// File mode the control plane stores for regular prompt/skill files (as
/// returned by `GET …/resources/<cat>`); executables would be 493 (`0o755`),
/// but nothing in the bundle is executable.
const FILE_MODE: u32 = 384;
const EXECUTABLE_MODE: u32 = 493;

/// The tools category is a plain file store on the control plane; these files
/// only document the gateway the agent reaches over HTTP.
const TOOLS_README: &str = "# cg tool gateway (reference)\n\n\
These files describe the HTTP tool gateway used by the `cg-repo-understanding` agent. \
They are documentation for the control plane, not executable tools.\n\n\
- `manifest.json` — machine-readable tool list (`code-grapher/understanding/tools/1`).\n\
- Transport: `POST <cg-server>/api/tools/<name>` with `Authorization: Bearer <session token>` \
and a JSON object body. The base URL and token are in the `TOOLS:` / `TOKEN:` header lines of every task.\n\
- Failures are `{error, code, hint}`; `invalid_tree` lists every `path: message` pair.\n\
- The agent calls the gateway through bash + curl; see the `repo-understanding` skill.\n";

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ResourceFile {
    pub path: String,
    pub content: String,
    #[serde(rename = "executable")]
    pub executable: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct AgentBundle {
    pub name: String,
    pub skill: String,
    pub prompts: Vec<ResourceFile>,
    pub skills: Vec<ResourceFile>,
    pub tools: Vec<ResourceFile>,
}

fn text(path: &str, content: &str) -> ResourceFile {
    ResourceFile {
        path: path.to_string(),
        content: content.to_string(),
        executable: false,
    }
}

fn skill_path(rel: &str) -> String {
    format!("{SKILL_NAME}/{rel}")
}

/// Everything that gets registered: prompts, skill files and gateway docs.
pub fn bundle() -> AgentBundle {
    AgentBundle {
        name: AGENT_NAME.to_string(),
        skill: SKILL_NAME.to_string(),
        prompts: vec![
            text("soul.md", PROMPT_SOUL),
            text("how.md", PROMPT_HOW),
            text("output.md", PROMPT_OUTPUT),
        ],
        skills: vec![
            text(&skill_path("SKILL.md"), SKILL_MD),
            text(&skill_path("references/tools.md"), SKILL_TOOLS),
            text(&skill_path("references/layout.md"), SKILL_LAYOUT),
            text(&skill_path("references/chain.md"), SKILL_CHAIN),
        ],
        tools: vec![
            text(
                "manifest.json",
                &serde_json::to_string_pretty(&tools::manifest()).expect("manifest is json"),
            ),
            text("README.md", TOOLS_README),
        ],
    }
}

/// Plain-content projection of [`bundle`] for review / `cg` deploy output.
pub fn bundle_json() -> Value {
    let b = bundle();
    let files = |rows: &[ResourceFile]| -> Vec<Value> {
        rows.iter()
            .map(|f| json!({ "path": f.path, "content": f.content }))
            .collect()
    };
    json!({
        "schema": "code-grapher/understanding/agent/1",
        "name": b.name,
        "skill": b.skill,
        "prompts": files(&b.prompts),
        "skills": files(&b.skills),
        "tools": files(&b.tools),
    })
}

/// Control-plane upload rows: `{path, content_b64, mode}` (padded base64).
pub fn encode_files(files: &[ResourceFile]) -> Vec<Value> {
    files
        .iter()
        .map(|f| {
            json!({
                "path": f.path,
                "content_b64": b64::encode(f.content.as_bytes()),
                "mode": if f.executable {
                    EXECUTABLE_MODE
                } else {
                    FILE_MODE
                },
            })
        })
        .collect()
}

/// Decode `GET …/resources/{cat}` rows into `(path, content)`; rows without a
/// usable base64 body are skipped.
pub fn decode_files(rows: &[Value]) -> Vec<(String, String)> {
    rows.iter()
        .filter_map(|row| {
            let path = row.get("path")?.as_str()?.to_string();
            let encoded = row.get("content_b64")?.as_str()?;
            let bytes = b64::decode(encoded)?;
            let content = String::from_utf8(bytes).ok()?;
            Some((path, content))
        })
        .collect()
}

#[derive(Debug, Clone, Serialize)]
pub struct Registration {
    pub agent: String,
    pub created: bool,
    /// `"updated" | "unchanged"` per category.
    pub resources: BTreeMap<String, String>,
    /// Category attempts spent (409 on a stale baseline reloads and retries).
    pub attempts: u32,
}

/// Idempotent registration: create the agent when missing, then re-upload
/// only the categories whose current files differ from [`bundle`].
pub async fn register(client: &OpencodeClient) -> Result<Registration> {
    let bundle = bundle();
    let created = ensure_agent(client, &bundle.name).await?;
    let mut resources = BTreeMap::new();
    let mut attempts = 0;
    for (cat, files) in [
        ("prompts", &bundle.prompts),
        ("skills", &bundle.skills),
        ("tools", &bundle.tools),
    ] {
        let (state, used) = sync_category(client, &bundle.name, cat, files).await?;
        resources.insert(cat.to_string(), state.to_string());
        attempts += used;
    }
    Ok(Registration {
        agent: bundle.name,
        created,
        resources,
        attempts,
    })
}

/// `true` when the agent had to be created (409 counts as "already there").
async fn ensure_agent(client: &OpencodeClient, name: &str) -> Result<bool> {
    let listing = client
        .get_json("/api/agents")
        .await
        .context("list agents")?;
    let known = listing["agents"]
        .as_array()
        .map(|rows| rows.iter().any(|a| a["name"].as_str() == Some(name)))
        .unwrap_or(false);
    if known {
        return Ok(false);
    }
    let (status, body) = client
        .post_json_raw("/api/agents", &json!({ "name": name }))
        .await?;
    match status {
        s if s.is_success() => Ok(true),
        StatusCode::CONFLICT => Ok(false),
        s => Err(anyhow!("POST /api/agents -> {s}: {body}")),
    }
}

/// Compare one category with the bundle; upload only when it differs.
async fn sync_category(
    client: &OpencodeClient,
    agent: &str,
    cat: &str,
    desired: &[ResourceFile],
) -> Result<(&'static str, u32)> {
    let path = format!("/api/agents/{agent}/resources/{cat}");
    for attempt in 1..=MAX_ATTEMPTS {
        let current = client
            .get_json(&path)
            .await
            .with_context(|| format!("get {cat}"))?;
        let baseline = current
            .get("baseline")
            .cloned()
            .with_context(|| format!("{cat} response has no baseline"))?;
        let existing = decode_files(
            current["files"]
                .as_array()
                .map(Vec::as_slice)
                .unwrap_or_default(),
        );
        if same_files(&existing, desired) {
            return Ok(("unchanged", attempt - 1));
        }
        let removed: Vec<&str> = existing
            .iter()
            .filter(|(p, _)| !desired.iter().any(|d| d.path == *p))
            .map(|(p, _)| p.as_str())
            .collect();
        let body =
            json!({ "baseline": baseline, "files": encode_files(desired), "removed": removed });
        let (status, resp) = client.put_json(&path, &body).await?;
        if status.is_success() {
            return Ok(("updated", attempt));
        }
        if status != StatusCode::CONFLICT {
            return Err(anyhow!("PUT {path} -> {status}: {resp}"));
        }
        tracing::debug!(
            cat,
            attempt,
            "resource changed concurrently; reloading baseline"
        );
    }
    Err(anyhow!(
        "{cat} of agent {agent} kept changing; gave up after {MAX_ATTEMPTS} attempts"
    ))
}

fn same_files(existing: &[(String, String)], desired: &[ResourceFile]) -> bool {
    let current: BTreeSet<(&str, &str)> = existing
        .iter()
        .map(|(p, c)| (p.as_str(), c.as_str()))
        .collect();
    let wanted: BTreeSet<(&str, &str)> = desired
        .iter()
        .map(|f| (f.path.as_str(), f.content.as_str()))
        .collect();
    current == wanted
}

/// One document: fresh session on [`AGENT_NAME`], skill attached, prompt,
/// wait for the reply, session deleted.
pub async fn run_document(
    client: &OpencodeClient,
    title: &str,
    prompt: &str,
    timeout: Duration,
) -> Result<String> {
    client
        .clone()
        .with_agent(Some(AGENT_NAME))
        .complete_with_skill(title, prompt, timeout, Some(SKILL_NAME))
        .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decode_files_roundtrips_encode_files_and_skips_broken_rows() {
        let decoded = decode_files(&encode_files(&bundle().prompts));
        let paths: Vec<&str> = decoded.iter().map(|(p, _)| p.as_str()).collect();
        assert_eq!(paths, ["soul.md", "how.md", "output.md"]);
        assert_eq!(decoded[1].1, PROMPT_HOW);
        let rows = encode_files(&bundle().skills);
        assert_eq!(rows[0]["mode"], FILE_MODE);
        let b64_len = rows[0]["content_b64"].as_str().unwrap().len();
        assert!(b64_len.is_multiple_of(4));
        let broken = vec![json!({ "path": "x.md", "content_b64": "!!!" })];
        assert!(decode_files(&broken).is_empty());
    }

    #[test]
    fn bundle_has_the_registered_shape() {
        let b = bundle();
        assert_eq!(b.name, AGENT_NAME);
        assert_eq!(b.skill, SKILL_NAME);
        fn paths(files: &[ResourceFile]) -> Vec<&str> {
            files.iter().map(|f| f.path.as_str()).collect()
        }
        assert_eq!(paths(&b.prompts), ["soul.md", "how.md", "output.md"]);
        let expected = "repo-understanding/SKILL.md,repo-understanding/references/tools.md,\
repo-understanding/references/layout.md,repo-understanding/references/chain.md";
        assert_eq!(paths(&b.skills).join(","), expected);
        assert_eq!(paths(&b.tools), ["manifest.json", "README.md"]);
        let all: Vec<&ResourceFile> = b.prompts.iter().chain(&b.skills).chain(&b.tools).collect();
        let filled = all.iter().all(|f| !f.content.trim().is_empty());
        let unique: BTreeSet<&str> = all.iter().map(|f| f.path.as_str()).collect();
        assert!(filled && all.iter().all(|f| !f.executable) && unique.len() == all.len());
        let manifest: Value = serde_json::from_str(&b.tools[0].content).expect("manifest.json");
        assert_eq!(manifest["schema"], "code-grapher/understanding/tools/1");
        assert!(b.tools[1].content.contains("/api/tools/<name>"));
        let v = bundle_json();
        assert_eq!(v["schema"], "code-grapher/understanding/agent/1");
        assert_eq!(v["prompts"].as_array().map(Vec::len), Some(3));
        assert_eq!(v["skills"].as_array().map(Vec::len), Some(4));
        assert_eq!(v["tools"].as_array().map(Vec::len), Some(2));
        assert_eq!(v["skills"][0]["content"], SKILL_MD);
        assert!(!v.to_string().contains("content_b64"));
    }

    #[test]
    fn same_files_ignores_order_and_sees_content_changes() {
        let desired = bundle().prompts;
        let mut current = decode_files(&encode_files(&desired));
        assert!(same_files(&current, &desired));
        current.reverse();
        assert!(same_files(&current, &desired));
        current[0].1.push('\n');
        assert!(!same_files(&current, &desired));
        assert!(!same_files(&current[..2], &desired));
    }
}
