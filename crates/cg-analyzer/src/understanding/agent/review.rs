//! The reviewer agent `cg-repo-review` and its skill `repo-understanding-review`
//! (embedded from `.opencode/`): read-only verification of the understanding —
//! confirmed / incorrect / unverified call relations, dynamic facts and
//! evidence-backed completion edges — written as one `review/<slug>.json`.
//! Registered with the `Review` tool role, so its manifest lists review tools only.

use super::bundle;
use super::{AgentSpec, OpencodeClient, Registration};
use crate::understanding::tools::ToolRole;
use anyhow::Result;
use std::time::Duration;

pub const AGENT_NAME: &str = "cg-repo-review";
pub const SKILL_NAME: &str = "repo-understanding-review";

pub const PROMPT_SOUL: &str =
    include_str!("../../../../../.opencode/agents/cg-repo-review/soul.md");
pub const PROMPT_HOW: &str = include_str!("../../../../../.opencode/agents/cg-repo-review/how.md");
pub const PROMPT_OUTPUT: &str =
    include_str!("../../../../../.opencode/agents/cg-repo-review/output.md");

pub const SKILL_MD: &str =
    include_str!("../../../../../.opencode/skills/repo-understanding-review/SKILL.md");
pub const SKILL_REPORT: &str =
    include_str!("../../../../../.opencode/skills/repo-understanding-review/references/report.md");
pub const SKILL_TOOLS: &str =
    include_str!("../../../../../.opencode/skills/repo-understanding-review/references/tools.md");

/// The reviewer's spec (pure; built fresh on every call).
pub fn spec() -> AgentSpec {
    AgentSpec {
        name: AGENT_NAME,
        skill: SKILL_NAME,
        prompts: bundle::prompts(PROMPT_SOUL, PROMPT_HOW, PROMPT_OUTPUT),
        skills: bundle::skill(
            SKILL_NAME,
            SKILL_MD,
            &[("report.md", SKILL_REPORT), ("tools.md", SKILL_TOOLS)],
        ),
        role: ToolRole::Review,
    }
}

/// Idempotent registration of the reviewer on the control plane.
pub async fn register(client: &OpencodeClient) -> Result<Registration> {
    super::register_spec(client, &spec()).await
}

/// One review document: fresh session on `cg-repo-review`, skill attached,
/// prompt, wait for the reply, session deleted.
pub async fn run_document(
    client: &OpencodeClient,
    title: &str,
    prompt: &str,
    timeout: Duration,
) -> Result<String> {
    super::run_document_spec(client, &spec(), title, prompt, timeout).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spec_is_the_reviewer_with_review_role() {
        let s = spec();
        assert_eq!((s.name, s.skill), (AGENT_NAME, SKILL_NAME));
        assert_eq!(s.role, ToolRole::Review);
        assert_eq!(s.prompts.len(), 3);
        assert_eq!(s.skills.len(), 3);
        assert!(s
            .skills
            .iter()
            .all(|f| f.path.starts_with("repo-understanding-review/")));
    }
}
