//! Simulated `cg-repo-review` agent: parses the review prompt built by
//! `review::prompt::build` and answers it through the real tool gateway with
//! the **review** role — so every call is checked against the review
//! manifest, exactly as cg-server would. The report it writes confirms the
//! module and asserts what the fixture declares: `run` reaches `helper`
//! (one dynamic fact, one evidenced completion edge), both at `src/lib.rs:2`.

use super::sim::{call, SimEnv, SimStep, TaskHeader};
use cg_analyzer::understanding::tools::{
    report as report_schema, ToolContext, ToolRole, ToolScope,
};
use serde_json::json;

/// Closing line of the simulated reviewer under [`ReviewBehavior::Blocked`].
pub const REVIEW_BLOCK_REASON: &str = "模拟评审被配置为拒绝";

/// How the simulated reviewer answers a review prompt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReviewBehavior {
    /// Reads the module's baseline entry and every listed document, writes
    /// the report (one dynamic fact, one evidenced completion edge `run →
    /// helper`) and reports `DONE`.
    Write,
    /// Blocks the review without touching the staging area.
    Blocked,
    /// Reports `DONE` without writing the report (placeholder path).
    Missing,
}

/// Report the simulated reviewer writes for `module` (schema
/// `code-grapher/understanding/review-report/1`).
pub fn report(module: &str) -> serde_json::Value {
    json!({
        "schema": report_schema::REPORT_SCHEMA,
        "module": module,
        "verdict": "confirmed",
        "summary": "模块文档与 chain.json 所述调用关系与源码一致",
        "dynamic_facts": [{
            "kind": "callback",
            "subject": "run",
            "object": "helper",
            "detail": "helper is invoked through a boxed callback",
            "confidence": 0.9,
            "evidence": "src/lib.rs:2",
            "line": 2
        }],
        "edges": [{
            "from": "run",
            "to": "helper",
            "kind": "direct_fn",
            "detail": "run calls helper directly",
            "confidence": 0.9,
            "evidence": "src/lib.rs:2",
            "line": 2
        }],
        "missing": []
    })
}

/// Answer one review prompt: the session keeps the gateway scope of the run
/// but with the review role.
pub async fn run(env: &SimEnv, behavior: ReviewBehavior, header: &TaskHeader) -> SimStep {
    let scope = ToolScope {
        role: ToolRole::Review,
        ..env.scope.clone()
    };
    let ctx = ToolContext {
        conn: &env.conn,
        repo: &env.repo,
        repo_root: &env.repo_root,
        feature_root: &env.feature_root,
        feature: &env.feature,
        staging: &env.staging,
        scope: &scope,
    };
    let module = header.module.clone().unwrap_or_default();
    let done = SimStep {
        reply: format!("DONE {}", header.path),
        finalize: None,
    };
    let blocked = |reason: String| SimStep {
        reply: format!("BLOCKED {reason}"),
        finalize: None,
    };
    match behavior {
        ReviewBehavior::Blocked => return blocked(REVIEW_BLOCK_REASON.to_string()),
        ReviewBehavior::Missing => return done,
        ReviewBehavior::Write => {}
    }
    // Evidence: the module's baseline entry, then every listed document.
    let baseline = json!({ "module": module, "detail": true });
    if let Err(e) = call(&ctx, "read_ast_baseline", baseline).await {
        return blocked(format!("read_ast_baseline failed: {e}"));
    }
    for doc in &header.docs {
        if let Err(e) = call(&ctx, "read_artifact", json!({ "path": doc })).await {
            return blocked(format!("read_artifact {doc} failed: {e}"));
        }
    }
    let args = json!({ "path": header.path, "report": report(&module) });
    match call(&ctx, "write_review_report", args).await {
        Ok(_) => done,
        Err(e) => blocked(format!("write_review_report failed: {e}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn report_passes_the_gateway_validator_under_its_module_path() {
        let args = json!({ "path": "review/src.json", "report": report("src") });
        let (path, typed) =
            cg_analyzer::understanding::tools::report::validate_report(&args).expect("valid");
        assert_eq!(path, "review/src.json");
        assert_eq!(
            (typed.module.as_str(), typed.verdict.as_str()),
            ("src", "confirmed")
        );
        assert_eq!((typed.dynamic_facts.len(), typed.edges.len()), (1, 1));
    }
}
