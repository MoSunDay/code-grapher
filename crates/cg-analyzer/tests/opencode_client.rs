//! opencode client wire-level tests against a hand-rolled mock server:
//! session-create body fields and the `draining` gate on replies.

use cg_analyzer::opencode::OpencodeClient;
use std::io::{Read, Write};
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[derive(Default)]
struct Seen {
    bodies: Mutex<Vec<(String, String)>>,
    /// Messages responses handed out in order; last one repeats.
    replies: Mutex<Vec<String>>,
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
                seen.bodies.lock().unwrap().push((path.clone(), body));
                let reply = if path.ends_with("/messages") {
                    let replies = seen.replies.lock().unwrap();
                    let idx = replies.len().saturating_sub(1);
                    replies
                        .get(idx)
                        .cloned()
                        .unwrap_or_else(|| r#"{"messages":[]}"#.into())
                } else if path.ends_with("/api/sessions") {
                    r#"{"id":"s1","execution":{"kind":"agent"}}"#.to_string()
                } else {
                    r#"{"admitted_seq":1,"ok":true}"#.to_string()
                };
                let _ = stream.write_all(
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n\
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

#[tokio::test]
async fn wait_reply_ignores_assistant_message_while_draining() {
    let seen = Arc::new(Seen::default());
    *seen.replies.lock().unwrap() = vec![
        // Complete-looking text, but the node is still draining the turn.
        r#"{"draining":true,"messages":[{"role":"assistant","created_at":10,"blocks":[{"kind":"text","text":"partial"}]}]}"#.into(),
        r#"{"draining":false,"messages":[{"role":"assistant","created_at":10,"blocks":[{"kind":"text","text":"final"}]}]}"#.into(),
    ];
    let addr = spawn_mock(seen.clone());
    // Advance to the next canned reply after each poll.
    let adv = seen.clone();
    std::thread::spawn(move || {
        let mut polls = 0;
        loop {
            std::thread::sleep(Duration::from_millis(150));
            let n = adv
                .bodies
                .lock()
                .unwrap()
                .iter()
                .filter(|(p, _)| p.ends_with("/messages"))
                .count();
            if n > polls {
                polls = n;
                adv.replies.lock().unwrap().remove(0);
            }
        }
    });
    let client = OpencodeClient::new(format!("http://127.0.0.1:{}", addr.port()), None);
    let reply = client
        .wait_reply("s1", 5, Duration::from_secs(5), Duration::from_millis(50))
        .await
        .expect("reply");
    assert_eq!(reply, "final");
}
