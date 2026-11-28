//! Hand-rolled mock of the opencoder control plane (`docs/opencode-server.md`)
//! for agent mode: the agent registry with its three resource categories
//! (base64 file rows, baseline revisions, 409 on a stale baseline), document
//! sessions and the prompt endpoint — where the simulated agent (`sim.rs`)
//! answers through the real tool gateway. Transport lives in `http.rs`.

pub mod http;
pub mod sim;

use self::http::Reply;
use self::sim::{Behavior, SimEnv};
use cg_analyzer::understanding::agent::{decode_files, encode_files, ResourceFile};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex, MutexGuard};

/// Agent `agent::register` creates and re-syncs.
pub const AGENT: &str = "cg-repo-understanding";
/// Skill attached to every document session.
pub const SKILL: &str = "repo-understanding";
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
    pub env: Arc<SimEnv>,
}

impl Control {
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
            env,
        }
    }

    /// PUTs of one category (a 409 retry counts twice).
    pub fn puts_for(&self, cat: &str) -> usize {
        self.puts.iter().filter(|(_, c)| c == cat).count()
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

fn ok(body: Value) -> Reply {
    (200, "OK", body)
}

fn not_found(error: impl Into<String>) -> Reply {
    (
        404,
        "Not Found",
        json!({ "ok": false, "error": error.into() }),
    )
}

fn conflict(error: impl Into<String>) -> Reply {
    (
        409,
        "Conflict",
        json!({ "ok": false, "code": "conflict", "error": error.into() }),
    )
}

/// Route one request; only the prompt endpoint awaits (the simulated agent).
async fn handle(req: &http::Request, control: &Arc<Mutex<Control>>) -> Reply {
    let path = req.path.as_str();
    match (req.method.as_str(), path) {
        ("GET", "/api/agents") => ok(list_agents(control)),
        ("POST", "/api/agents") => create_agent(control, &req.body),
        ("GET", p) if resource(p).is_some() => get_resource(control, p),
        ("PUT", p) if resource(p).is_some() => put_resource(control, p, &req.body),
        ("POST", "/api/sessions") => create_session(control, &req.body),
        ("POST", p) if session_path(p, "/skill").is_some() => attach_skill(control, p, &req.body),
        ("POST", p) if session_path(p, "/prompt").is_some() => prompt(control, p, &req.body).await,
        ("GET", p) if session_path(p, "/messages").is_some() => messages(control, p),
        ("DELETE", p) if session_path(p, "").is_some() => delete_session(control),
        _ => (
            404,
            "Not Found",
            json!({ "ok": false, "error": format!("no route for {} {}", req.method, req.path) }),
        ),
    }
}

/// `/api/agents/<name>/resources/<cat>` -> `(name, cat)` for known categories.
fn resource(path: &str) -> Option<(&str, &str)> {
    let (name, cat) = path
        .strip_prefix("/api/agents/")?
        .split_once("/resources/")?;
    CATEGORIES.contains(&cat).then_some((name, cat))
}

/// Session id of `/api/sessions/<id><suffix>`.
fn session_path<'a>(path: &'a str, suffix: &str) -> Option<&'a str> {
    let id = path.strip_prefix("/api/sessions/")?.strip_suffix(suffix)?;
    (!id.is_empty() && !id.contains('/')).then_some(id)
}

fn resource_file(path: &str, content: &str) -> ResourceFile {
    ResourceFile {
        path: path.to_string(),
        content: content.to_string(),
        executable: false,
    }
}

fn list_agents(control: &Arc<Mutex<Control>>) -> Value {
    let ctl = lock(control);
    let agents: Vec<Value> = ctl
        .agents
        .keys()
        .map(|name| json!({ "name": name }))
        .collect();
    json!({ "ok": true, "agents": agents })
}

fn create_agent(control: &Arc<Mutex<Control>>, body: &Value) -> Reply {
    let Some(name) = body["name"].as_str() else {
        return not_found("name is required");
    };
    let mut ctl = lock(control);
    if ctl.agents.contains_key(name) {
        return conflict(format!("agent {name} already exists"));
    }
    ctl.agents
        .insert(name.to_string(), AgentResources::default());
    ctl.creates += 1;
    (201, "Created", json!({ "ok": true, "name": name }))
}

fn get_resource(control: &Arc<Mutex<Control>>, path: &str) -> Reply {
    let (name, cat) = resource(path).expect("routed by resource()");
    let mut ctl = lock(control);
    ctl.gets += 1;
    let Some(files) = ctl.agents.get(name).and_then(|a| a.files(cat)) else {
        return not_found(format!("no agent {name}"));
    };
    let rows = encode_files(
        &files
            .iter()
            .map(|(p, c)| resource_file(p, c))
            .collect::<Vec<_>>(),
    );
    ok(json!({
        "ok": true,
        "baseline": {
            "resource": format!("agents/{name}/resources/{cat}"),
            "version": 1,
            "revision": ctl.baseline_rev,
        },
        "files": rows,
    }))
}

/// Full replace of one category; a stale baseline is a 409, and the optional
/// injected conflict moves the revision first so the retry must reload.
fn put_resource(control: &Arc<Mutex<Control>>, path: &str, body: &Value) -> Reply {
    let (name, cat) = resource(path).expect("routed by resource()");
    let mut ctl = lock(control);
    if !ctl.agents.contains_key(name) {
        return not_found(format!("no agent {name}"));
    }
    ctl.puts.push((name.to_string(), cat.to_string()));
    if ctl.conflict_once.as_deref() == Some(cat) {
        ctl.conflict_once = None;
        ctl.baseline_rev += 1;
    }
    if body["baseline"]["revision"].as_u64() != Some(ctl.baseline_rev) {
        return conflict(format!("baseline of {cat} moved to {}", ctl.baseline_rev));
    }
    let files = decode_files(
        body["files"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default(),
    );
    let removed: Vec<String> = body["removed"]
        .as_array()
        .map(|rows| {
            rows.iter()
                .filter_map(|r| r.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    let Some(slot) = ctl.agents.get_mut(name).and_then(|a| a.files_mut(cat)) else {
        return not_found(format!("no category {cat}"));
    };
    *slot = files;
    slot.retain(|(p, _)| !removed.contains(p));
    ctl.baseline_rev += 1;
    ok(json!({ "ok": true, "revision": ctl.baseline_rev }))
}

fn create_session(control: &Arc<Mutex<Control>>, body: &Value) -> Reply {
    let mut ctl = lock(control);
    let id = format!("s{}", ctl.sessions.len() + 1);
    let text = |key: &str| body[key].as_str().map(str::to_string);
    ctl.sessions.push(SessionRecord {
        id: id.clone(),
        title: body["title"].as_str().unwrap_or("").to_string(),
        agent: text("agent"),
        kind: text("kind"),
        skill: None,
        reply: None,
    });
    ok(json!({ "id": id, "ok": true }))
}

fn attach_skill(control: &Arc<Mutex<Control>>, path: &str, body: &Value) -> Reply {
    let id = session_path(path, "/skill").expect("routed by session_path()");
    let skill = body["skill"].as_str().unwrap_or("");
    let mut ctl = lock(control);
    let Some(session) = ctl.sessions.iter_mut().find(|s| s.id == id) else {
        return not_found(format!("no session {id}"));
    };
    session.skill = Some(skill.to_string());
    ok(json!({ "ok": true, "skill": skill }))
}

/// The "agent" runs while the prompt is admitted: the lock is released for the
/// tool calls because they await database queries.
async fn prompt(control: &Arc<Mutex<Control>>, path: &str, body: &Value) -> Reply {
    let id = session_path(path, "/prompt")
        .expect("routed by session_path()")
        .to_string();
    let text = body["prompt"].as_str().unwrap_or("").to_string();
    let (behavior, env) = {
        let mut ctl = lock(control);
        if !ctl.sessions.iter().any(|s| s.id == id) {
            return not_found(format!("no session {id}"));
        }
        ctl.prompts.push(text.clone());
        (ctl.behavior, ctl.env.clone())
    };
    let step = sim::run_task(&env, behavior, &text).await;
    let mut ctl = lock(control);
    if let Some(session) = ctl.sessions.iter_mut().find(|s| s.id == id) {
        session.reply = Some(step.reply.clone());
    }
    ctl.finalizes.extend(step.finalize);
    ok(json!({ "ok": true, "admitted_seq": 1 }))
}

/// Assistant reply dated in the future so the client's `since` filter (taken
/// before the prompt was sent) always accepts it.
fn messages(control: &Arc<Mutex<Control>>, path: &str) -> Reply {
    let id = session_path(path, "/messages").expect("routed by session_path()");
    let ctl = lock(control);
    let Some(session) = ctl.sessions.iter().find(|s| s.id == id) else {
        return not_found(format!("no session {id}"));
    };
    let created_at = http::now_ms() + 10_000;
    let messages = match &session.reply {
        Some(text) => json!([{
            "id": format!("{}-m1", session.id),
            "role": "assistant",
            "created_at": created_at,
            "blocks": [{ "kind": "text", "text": text }],
        }]),
        None => json!([]),
    };
    ok(json!({ "id": session.id, "messages": messages, "meta": {} }))
}

/// Records stay (the test asserts on them); only the counter moves.
fn delete_session(control: &Arc<Mutex<Control>>) -> Reply {
    lock(control).deletes += 1;
    ok(json!({}))
}
