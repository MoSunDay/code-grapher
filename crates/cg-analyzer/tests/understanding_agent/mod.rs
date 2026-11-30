//! Hand-rolled mock of the opencoder control plane (`docs/opencode-server.md`)
//! for agent mode: the agent registry (both agents) with its three resource
//! categories (base64 file rows, baseline revisions, 409 on a stale baseline),
//! document and review sessions and the prompt endpoint — where the simulated
//! agents (`sim.rs`, `review_sim.rs`) answer through the real tool gateway.
//! Routing lives in `routes.rs`, transport in `http.rs`.

pub mod http;
pub mod review_sim;
pub mod routes;
pub mod sim;

use self::http::Reply;
use self::review_sim::ReviewBehavior;
use self::routes::{not_found, ok, session_path};
use self::sim::{Behavior, SimEnv};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex, MutexGuard};

/// Agent `agent::register` creates and re-syncs.
pub const AGENT: &str = "cg-repo-understanding";
/// Skill attached to every document session.
pub const SKILL: &str = "repo-understanding";
/// Reviewer agent: one session per reviewed module.
pub const AGENT_REVIEW: &str = "cg-repo-review";
/// Skill attached to every review session.
pub const SKILL_REVIEW: &str = "repo-understanding-review";
/// Resource categories, in the order `agent::register` syncs them.
pub const CATEGORIES: [&str; 3] = ["prompts", "skills", "tools"];

/// Files of one resource category as `(path, content)`.
pub type Files = Vec<(String, String)>;

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct AgentResources {
    pub prompts: Files,
    pub skills: Files,
    pub tools: Files,
}

impl AgentResources {
    pub fn files(&self, cat: &str) -> Option<&Files> {
        match cat {
            "prompts" => Some(&self.prompts),
            "skills" => Some(&self.skills),
            "tools" => Some(&self.tools),
            _ => None,
        }
    }

    fn files_mut(&mut self, cat: &str) -> Option<&mut Files> {
        match cat {
            "prompts" => Some(&mut self.prompts),
            "skills" => Some(&mut self.skills),
            "tools" => Some(&mut self.tools),
            _ => None,
        }
    }
}

/// One `POST /api/sessions`, the skill attached to it and the agent's reply.
#[derive(Debug, Clone)]
pub struct SessionRecord {
    pub id: String,
    pub title: String,
    pub agent: Option<String>,
    pub kind: Option<String>,
    pub skill: Option<String>,
    /// `TASK:` id of the prompt once it arrived (`tasks` id or `review`).
    pub task: Option<String>,
    /// Session token the prompt carried (`TOKEN:` line); the test checks
    /// the reviewer never sees the production token and vice versa.
    pub token: Option<String>,
    pub reply: Option<String>,
}

/// Everything the test observes; one mutex because the server tasks and the
/// test thread share it. The lock is never held across an `.await`.
pub struct Control {
    pub agents: BTreeMap<String, AgentResources>,
    /// Baseline revision; every accepted PUT and every injected conflict
    /// moves it forward, like a concurrent writer would.
    pub baseline_rev: u64,
    /// `(agent, category)` of every PUT in order — a 409 retry shows twice.
    pub puts: Vec<(String, String)>,
    /// Resource GETs: the initial sync plus every reload after a 409.
    pub gets: usize,
    pub creates: usize,
    pub sessions: Vec<SessionRecord>,
    pub prompts: Vec<String>,
    pub deletes: usize,
    /// Category whose next PUT is answered with 409 (stale-baseline path).
    pub conflict_once: Option<String>,
    /// Every `finalize_artifacts` the simulated agent ran (`Err` = gateway error text).
    pub finalizes: Vec<Result<Value, String>>,
    pub behavior: Behavior,
    /// How the simulated reviewer answers a review prompt.
    pub review_behavior: ReviewBehavior,
    pub env: Arc<SimEnv>,
}

impl Control {
    /// Document agent per `behavior`; the reviewer writes its report.
    pub fn new(env: Arc<SimEnv>, behavior: Behavior) -> Self {
        Control {
            agents: BTreeMap::new(),
            baseline_rev: 1,
            puts: Vec::new(),
            gets: 0,
            creates: 0,
            sessions: Vec::new(),
            prompts: Vec::new(),
            deletes: 0,
            conflict_once: None,
            finalizes: Vec::new(),
            behavior,
            review_behavior: ReviewBehavior::Write,
            env,
        }
    }

    /// PUTs of one category (a 409 retry counts twice).
    pub fn puts_for(&self, cat: &str) -> usize {
        self.puts.iter().filter(|(_, c)| c == cat).count()
    }

    /// PUTs of one agent (every category).
    pub fn puts_of(&self, agent: &str) -> usize {
        self.puts.iter().filter(|(a, _)| a == agent).count()
    }

    /// Sessions created on `agent` (document sessions / review sessions).
    pub fn sessions_of(&self, agent: &str) -> Vec<SessionRecord> {
        self.sessions
            .iter()
            .filter(|s| s.agent.as_deref() == Some(agent))
            .cloned()
            .collect()
    }
}

/// Running mock server plus its shared state.
pub struct Mock {
    pub addr: SocketAddr,
    pub control: Arc<Mutex<Control>>,
}

impl Mock {
    pub fn base_url(&self) -> String {
        format!("http://127.0.0.1:{}", self.addr.port())
    }

    /// Inspect the state under the lock.
    pub fn with<R>(&self, f: impl FnOnce(&mut Control) -> R) -> R {
        f(&mut lock(&self.control))
    }
}

pub async fn spawn_mock(control: Control) -> Mock {
    let control = Arc::new(Mutex::new(control));
    let addr = http::spawn(control.clone()).await;
    Mock { addr, control }
}

fn lock(control: &Arc<Mutex<Control>>) -> MutexGuard<'_, Control> {
    control.lock().unwrap_or_else(|p| p.into_inner())
}

/// The "agent" runs while the prompt is admitted: the lock is released for the
/// tool calls because they await database queries. The task id and token of
/// the prompt header are recorded on the session; a review prompt is answered
/// by the simulated reviewer (`ReviewBehavior`).
async fn prompt(control: &Arc<Mutex<Control>>, path: &str, body: &Value) -> Reply {
    let id = session_path(path, "/prompt")
        .expect("routed by session_path()")
        .to_string();
    let text = body["prompt"].as_str().unwrap_or("").to_string();
    let header = sim::parse_header(&text);
    let (behavior, review, env) = {
        let mut ctl = lock(control);
        if !ctl.sessions.iter().any(|s| s.id == id) {
            return not_found(format!("no session {id}"));
        }
        ctl.prompts.push(text.clone());
        (ctl.behavior, ctl.review_behavior, ctl.env.clone())
    };
    let step = sim::run_task(&env, behavior, review, &text).await;
    let mut ctl = lock(control);
    if let Some(session) = ctl.sessions.iter_mut().find(|s| s.id == id) {
        session.reply = Some(step.reply.clone());
        session.task = (!header.task.is_empty()).then(|| header.task.clone());
        session.token = (!header.token.is_empty()).then(|| header.token.clone());
    }
    ctl.finalizes.extend(step.finalize);
    ok(json!({ "ok": true, "admitted_seq": 1 }))
}
