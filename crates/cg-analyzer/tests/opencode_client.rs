//! opencode client wire-level tests against a hand-rolled mock server:
//! session-create body fields, the `draining` gate on replies, the
//! skill-attach retry on a session the control plane does not know yet, and
//! a rejected skill attach failing the one-shot call before the prompt.

use cg_analyzer::opencode::{OpencodeClient, SKILL_ATTACH_ATTEMPTS};
use std::io::{Read, Write};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Default)]
struct Seen {
    bodies: Mutex<Vec<(String, String)>>,
    /// Messages responses handed out in order; last one repeats.
    replies: Mutex<Vec<String>>,
    /// Leading `/skill` calls answered with 404 (decremented per call).
    skill_404s: Mutex<usize>,
    /// When set, every `/skill` call is a 400 (never retried).
    skill_reject: Mutex<bool>,
}

/// Serve fixed JSON replies per request path suffix, recording every body.
fn spawn_mock(seen: Arc<Seen>) -> std::net::SocketAddr {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    let addr = listener.local_addr().expect("addr");
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { break };
            let seen = seen.clone();
            std::thread::spawn(move || {
                let mut buf = [0u8; 16384];
                let n = stream.read(&mut buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]).to_string();
                let path = req.split_whitespace().nth(1).unwrap_or("/").to_string();
                let body = req.split("\r\n\r\n").nth(1).unwrap_or("").to_string();
                seen.bodies
                    .lock()
                    .unwrap()
                    .push((path.clone(), body.clone()));
                let (code, reply) = if path.ends_with("/messages") {
                    let replies = seen.replies.lock().unwrap();
                    let idx = replies.len().saturating_sub(1);
                    (
                        200,
                        replies
                            .get(idx)
                            .cloned()
                            .unwrap_or_else(|| r#"{"messages":[]}"#.into()),
                    )
                } else if path.ends_with("/api/sessions") {
                    (
                        200,
                        r#"{"id":"s1","execution":{"kind":"agent"}}"#.to_string(),
                    )
                } else if path.ends_with("/skill") {
                    skill_reply(&seen, &body)
                } else {
                    (200, r#"{"admitted_seq":1,"ok":true}"#.to_string())
                };
                let reason = if code == 200 { "OK" } else { "Error" };
                let _ = stream.write_all(
                    format!(
                        "HTTP/1.1 {code} {reason}\r\nContent-Type: application/json\r\n\
                         Content-Length: {}\r\nConnection: close\r\n\r\n{}",
                        reply.len(),
                        reply
                    )
                    .as_bytes(),
                );
            });
        }
    });
    addr
}

/// `/skill` answers: 400 when rejected, else 404 while `skill_404s` lasts,
/// else the documented `{ok:true, skill}`.
fn skill_reply(seen: &Seen, body: &str) -> (u16, String) {
    if *seen.skill_reject.lock().unwrap() {
        return (400, r#"{"error":"unknown skill","ok":false}"#.to_string());
    }
    let mut left = seen.skill_404s.lock().unwrap();
    if *left > 0 {
        *left -= 1;
        return (
            404,
            r#"{"error":"session not found: s1","ok":false}"#.to_string(),
        );
    }
    let skill = serde_json::from_str::<serde_json::Value>(body)
        .ok()
        .and_then(|v| v["skill"].as_str().map(str::to_string))
        .unwrap_or_default();
    (200, format!(r#"{{"ok":true,"skill":"{skill}"}}"#))
}

fn create_body(seen: &Seen) -> serde_json::Value {
    seen.bodies
        .lock()
        .unwrap()
        .iter()
        .rfind(|(p, _)| p.ends_with("/api/sessions"))
        .map(|(_, b)| serde_json::from_str(b).expect("json body"))
        .expect("create call recorded")
}

#[tokio::test]
async fn create_session_sends_kind_agent_and_model_only_when_configured() {
    let seen = Arc::new(Seen::default());
    let addr = spawn_mock(seen.clone());
    let base = format!("http://127.0.0.1:{}", addr.port());

    let plain = OpencodeClient::new(base.clone(), None);
    plain.create_session("t").await.expect("create");
    let body = create_body(&seen);
    assert_eq!(body, serde_json::json!({ "title": "t" }));

    let tuned = OpencodeClient::new(base.clone(), None)
        .with_model(Some("ollama/qwen3:32b".into()))
        .with_session(Some("agent".into()), Some("plan".into()));
    assert_eq!(tuned.session_kind(), Some("agent"));
    assert_eq!(tuned.agent(), Some("plan"));
    tuned.create_session("t2").await.expect("create");
    let body = create_body(&seen);
    assert_eq!(
        body,
        serde_json::json!({ "title": "t2", "model": "ollama/qwen3:32b", "kind": "agent", "agent": "plan" })
    );

    let blank =
        OpencodeClient::new(base, None).with_session(Some("  ".into()), Some(String::new()));
    assert_eq!(blank.session_kind(), None);
    assert_eq!(blank.agent(), None);
}

/// Pop the first canned `/messages` reply once the client has polled, so the
/// next poll sees the following one (the mock always serves the last entry).
fn advance_after_each_poll(seen: Arc<Seen>) {
    std::thread::spawn(move || {
        let mut polls = 0;
        loop {
            std::thread::sleep(Duration::from_millis(150));
            let n = seen
                .bodies
                .lock()
                .unwrap()
                .iter()
                .filter(|(p, _)| p.ends_with("/messages"))
                .count();
            if n > polls {
                polls = n;
                seen.replies.lock().unwrap().remove(0);
            }
        }
    });
}

#[tokio::test]
async fn wait_reply_ignores_assistant_message_while_draining() {
    let seen = Arc::new(Seen::default());
    *seen.replies.lock().unwrap() = vec![
        // Complete-looking text, but the node is still draining the turn.
        r#"{"draining":true,"messages":[{"role":"assistant","created_at":10,"blocks":[{"kind":"text","text":"partial"}]}]}"#.into(),
        r#"{"draining":false,"messages":[{"role":"assistant","created_at":10,"blocks":[{"kind":"text","text":"final"}]}]}"#.into(),
    ];
    let addr = spawn_mock(seen.clone());
    advance_after_each_poll(seen.clone());
    let client = OpencodeClient::new(format!("http://127.0.0.1:{}", addr.port()), None);
    let reply = client
        .wait_reply("s1", 5, Duration::from_secs(5), Duration::from_millis(50))
        .await
        .expect("reply");
    assert_eq!(reply, "final");
}

fn skill_calls(seen: &Seen) -> usize {
    seen.bodies
        .lock()
        .unwrap()
        .iter()
        .filter(|(p, _)| p.ends_with("/skill"))
        .count()
}

#[tokio::test]
async fn attach_skill_retries_404_on_a_fresh_session() {
    let seen = Arc::new(Seen::default());
    *seen.skill_404s.lock().unwrap() = 2;
    let addr = spawn_mock(seen.clone());
    let client = OpencodeClient::new(format!("http://127.0.0.1:{}", addr.port()), None);
    client
        .attach_skill("s1", "repo-understanding")
        .await
        .expect("attach succeeds once the control plane sees the session");
    assert_eq!(skill_calls(&seen), 3);
    assert_eq!(*seen.skill_404s.lock().unwrap(), 0);
    let last = seen
        .bodies
        .lock()
        .unwrap()
        .iter()
        .rfind(|(p, _)| p.ends_with("/skill"))
        .map(|(_, b)| b.clone())
        .expect("skill call recorded");
    assert_eq!(last, r#"{"skill":"repo-understanding"}"#);
}

#[tokio::test]
async fn attach_skill_gives_up_after_persistent_404() {
    let seen = Arc::new(Seen::default());
    *seen.skill_404s.lock().unwrap() = usize::MAX;
    let addr = spawn_mock(seen.clone());
    let client = OpencodeClient::new(format!("http://127.0.0.1:{}", addr.port()), None);
    let err = client
        .attach_skill("s1", "repo-understanding")
        .await
        .expect_err("a session that never appears must fail the attach");
    assert!(format!("{err:#}").contains("404"), "{err:#}");
    assert_eq!(skill_calls(&seen), SKILL_ATTACH_ATTEMPTS as usize);
}

#[tokio::test]
async fn attach_skill_does_not_retry_other_statuses() {
    let seen = Arc::new(Seen::default());
    *seen.skill_reject.lock().unwrap() = true;
    let addr = spawn_mock(seen.clone());
    let client = OpencodeClient::new(format!("http://127.0.0.1:{}", addr.port()), None);
    let err = client
        .attach_skill("s1", "no-such-skill")
        .await
        .expect_err("a rejected skill must fail the attach");
    assert!(format!("{err:#}").contains("400"), "{err:#}");
    assert_eq!(skill_calls(&seen), 1);
}

#[tokio::test]
async fn wait_reply_fails_fast_when_a_finished_turn_has_no_text() {
    let seen = Arc::new(Seen::default());
    *seen.replies.lock().unwrap() = vec![
        // Turn still running: the assistant message is not final.
        r#"{"draining":true,"messages":[{"role":"assistant","created_at":10,"blocks":[{"kind":"reasoning"}]}]}"#.into(),
        // Turn over (`done` on the node), but no text block was produced.
        r#"{"draining":false,"messages":[{"role":"assistant","created_at":10,"blocks":[{"kind":"reasoning"}]}]}"#.into(),
    ];
    let addr = spawn_mock(seen.clone());
    advance_after_each_poll(seen.clone());
    let client = OpencodeClient::new(format!("http://127.0.0.1:{}", addr.port()), None);
    let started = Instant::now();
    let err = client
        .wait_reply("s1", 5, Duration::from_secs(20), Duration::from_millis(50))
        .await
        .expect_err("a finished turn without text must not wait for the timeout");
    assert!(
        format!("{err:#}").contains("without a text reply"),
        "{err:#}"
    );
    assert!(
        started.elapsed() < Duration::from_secs(10),
        "took {:?}",
        started.elapsed()
    );
}

#[tokio::test]
async fn wait_reply_keeps_polling_a_textless_message_without_draining_field() {
    let seen = Arc::new(Seen::default());
    // Legacy server: no `draining` field, so an empty message may be partial.
    *seen.replies.lock().unwrap() =
        vec![r#"{"messages":[{"role":"assistant","created_at":10,"blocks":[]}]}"#.into()];
    let addr = spawn_mock(seen.clone());
    let client = OpencodeClient::new(format!("http://127.0.0.1:{}", addr.port()), None);
    let err = client
        .wait_reply(
            "s1",
            5,
            Duration::from_millis(400),
            Duration::from_millis(50),
        )
        .await
        .expect_err("legacy server: only the timeout ends the wait");
    assert!(format!("{err:#}").contains("timeout"), "{err:#}");
    assert!(
        seen.bodies
            .lock()
            .unwrap()
            .iter()
            .filter(|(p, _)| p.ends_with("/messages"))
            .count()
            >= 2
    );
}

#[tokio::test]
async fn complete_with_skill_fails_before_the_prompt_when_attach_is_rejected() {
    let seen = Arc::new(Seen::default());
    *seen.skill_reject.lock().unwrap() = true;
    let addr = spawn_mock(seen.clone());
    let client = OpencodeClient::new(format!("http://127.0.0.1:{}", addr.port()), None);
    let err = client
        .complete_with_skill(
            "t",
            "hello",
            Duration::from_secs(5),
            Some("repo-understanding"),
        )
        .await
        .expect_err("a session without its skill must not run the prompt");
    assert!(format!("{err:#}").contains("400"), "{err:#}");
    let bodies = seen.bodies.lock().unwrap();
    assert!(
        bodies.iter().all(|(p, _)| !p.ends_with("/prompt")),
        "prompt must not be sent: {bodies:?}"
    );
    assert_eq!(
        bodies
            .iter()
            .filter(|(p, _)| p == "/api/sessions/s1")
            .count(),
        1,
        "the session is deleted after the failed attach: {bodies:?}"
    );
}
