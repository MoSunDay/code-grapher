//! Agents of the understanding pipeline: a pure [`AgentSpec`] (identity,
//! embedded prompt/skill files, tool role), the bundle derived from it
//! (`bundle.rs`), idempotent registration on the opencoder control plane
//! (agents cannot be deleted there, so every start re-syncs) and
//! one-document sessions. The production agent `cg-repo-understanding` +
//! skill `repo-understanding` is defined here; the reviewer in `review.rs`.

pub mod bundle;
pub mod review;

use super::b64;
use crate::opencode::OpencodeClient;
use crate::understanding::tools::ToolRole;
use anyhow::{anyhow, Context, Result};
use reqwest::StatusCode;
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

pub use bundle::{AgentBundle, ResourceFile};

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

/// Pure description of one agent: control-plane identity, embedded files and
/// the tool role whose manifest it is registered with. No behaviour.
#[derive(Debug, Clone)]
pub struct AgentSpec {
    /// Control-plane agent name; sessions use it as primary agent.
    pub name: &'static str,
    /// Skill attached to every session; also the root of `skills`.
    pub skill: &'static str,
    /// Prompt category files (`soul.md`, `how.md`, `output.md`).
    pub prompts: Vec<ResourceFile>,
    /// Skill category files, rooted at `<skill>/`.
    pub skills: Vec<ResourceFile>,
    /// Whose tool manifest the agent is registered with.
    pub role: ToolRole,
}

/// The production agent: `cg-repo-understanding`, skill `repo-understanding`.
pub fn production() -> AgentSpec {
    AgentSpec {
        name: AGENT_NAME,
        skill: SKILL_NAME,
        prompts: bundle::prompts(PROMPT_SOUL, PROMPT_HOW, PROMPT_OUTPUT),
        skills: bundle::skill(
            SKILL_NAME,
            SKILL_MD,
            &[
                ("tools.md", SKILL_TOOLS),
                ("layout.md", SKILL_LAYOUT),
                ("chain.md", SKILL_CHAIN),
            ],
        ),
        role: ToolRole::Production,
    }
}

/// Every agent the pipeline registers, production first.
pub fn specs() -> Vec<AgentSpec> {
    vec![production(), review::spec()]
}

/// Production bundle (what [`register`] syncs).
pub fn bundle() -> AgentBundle {
    bundle::of(&production())
}

/// Plain-content projection of every agent ([`specs`]) as
/// `code-grapher/understanding/agents/1` — the `cg` deploy output.
pub fn bundle_json() -> Value {
    bundle::agents_json(&specs())
}

/// Control-plane upload rows: `{path, content_b64, mode}` (padded base64).
pub fn encode_files(files: &[ResourceFile]) -> Vec<Value> {
    files
        .iter()
        .map(|f| {
            json!({
                "path": f.path,
                "content_b64": b64::encode(f.content.as_bytes()),
                "mode": if f.executable { EXECUTABLE_MODE } else { FILE_MODE },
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
            let bytes = b64::decode(row.get("content_b64")?.as_str()?)?;
            Some((path, String::from_utf8(bytes).ok()?))
        })
        .collect()
}

/// `(path, content)` set of the current category rows.
fn existing_set(rows: &[(String, String)]) -> BTreeSet<(&str, &str)> {
    rows.iter().map(|(p, c)| (p.as_str(), c.as_str())).collect()
}

/// Same shape as [`existing_set`], for the bundle rows.
fn desired_set(files: &[ResourceFile]) -> BTreeSet<(&str, &str)> {
    files
        .iter()
        .map(|f| (f.path.as_str(), f.content.as_str()))
        .collect()
}

fn same_files(existing: &[(String, String)], desired: &[ResourceFile]) -> bool {
    existing_set(existing) == desired_set(desired)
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

/// Idempotent registration of one spec: create the agent when missing, then
/// re-upload only the categories whose current files differ from its bundle.
pub async fn register_spec(client: &OpencodeClient, spec: &AgentSpec) -> Result<Registration> {
    let bundle = bundle::of(spec);
    let created = ensure_agent(client, spec.name).await?;
    let mut resources = BTreeMap::new();
    let mut attempts = 0;
    for (cat, files) in [
        ("prompts", &bundle.prompts),
        ("skills", &bundle.skills),
        ("tools", &bundle.tools),
    ] {
        let (state, used) = sync_category(client, spec.name, cat, files).await?;
        resources.insert(cat.to_string(), state.to_string());
        attempts += used;
    }
    Ok(Registration {
        agent: spec.name.to_string(),
        created,
        resources,
        attempts,
    })
}

/// Idempotent registration of every agent in [`specs`], in order.
pub async fn register_all(client: &OpencodeClient) -> Result<Vec<Registration>> {
    let mut out = Vec::with_capacity(2);
    for spec in specs() {
        out.push(register_spec(client, &spec).await?);
    }
    Ok(out)
}

/// Production agent only (what `run.rs` and `cg-cli agent-register` use).
pub async fn register(client: &OpencodeClient) -> Result<Registration> {
    register_spec(client, &production()).await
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

/// One document on `spec`: fresh session with `spec.name` as primary agent,
/// `spec.skill` attached, prompt, wait for the reply, session deleted.
pub async fn run_document_spec(
    client: &OpencodeClient,
    spec: &AgentSpec,
    title: &str,
    prompt: &str,
    timeout: Duration,
) -> Result<String> {
    client
        .clone()
        .with_agent(Some(spec.name))
        .complete_with_skill(title, prompt, timeout, Some(spec.skill))
        .await
}

/// Production document session ([`AGENT_NAME`] + [`SKILL_NAME`]).
pub async fn run_document(
    client: &OpencodeClient,
    title: &str,
    prompt: &str,
    timeout: Duration,
) -> Result<String> {
    run_document_spec(client, &production(), title, prompt, timeout).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decode_files_roundtrips_encode_files_and_skips_broken_rows() {
        let decoded = decode_files(&encode_files(&production().prompts));
        assert_eq!(decoded[1].1, PROMPT_HOW);
        let rows = encode_files(&production().skills);
        assert_eq!(rows[0]["mode"], FILE_MODE);
        assert_eq!(rows[0]["content_b64"].as_str().unwrap().len() % 4, 0);
        assert!(decode_files(&[json!({ "path": "x.md", "content_b64": "!!!" })]).is_empty());
    }

    #[test]
    fn same_files_ignores_order_and_sees_content_changes() {
        let desired = production().prompts;
        let mut current = decode_files(&encode_files(&desired));
        assert!(same_files(&current, &desired));
        current.reverse();
        assert!(same_files(&current, &desired));
        current[0].1.push('\n');
        assert!(!same_files(&current, &desired));
        assert!(!same_files(&current[..2], &desired));
    }

    #[test]
    fn production_spec_keeps_its_identity_and_files() {
        let spec = production();
        assert_eq!(
            (spec.name, spec.skill, spec.role.as_str()),
            (AGENT_NAME, SKILL_NAME, "production")
        );
        let b = bundle::of(&spec);
        fn paths(files: &[ResourceFile]) -> Vec<&str> {
            files.iter().map(|f| f.path.as_str()).collect()
        }
        assert_eq!(paths(&b.prompts), ["soul.md", "how.md", "output.md"]);
        assert!(b
            .skills
            .iter()
            .all(|f| f.path.starts_with("repo-understanding/")));
        assert_eq!(paths(&b.tools), ["manifest.json", "README.md"]);
        let all: Vec<&ResourceFile> = b.prompts.iter().chain(&b.skills).chain(&b.tools).collect();
        assert!(all
            .iter()
            .all(|f| !f.content.trim().is_empty() && !f.executable));
        assert_eq!(
            all.iter().map(|f| &f.path).collect::<BTreeSet<_>>().len(),
            all.len()
        );
        assert!(b.tools[1].content.contains("/api/tools/<name>"));
    }
}
