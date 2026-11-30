//! HTTP/1.1 transport of the mock control plane: one TcpListener, one task
//! per connection, headers + `Content-Length` body read by hand, every answer
//! closed with `Connection: close` (201/409 included).

use super::Control;
use serde_json::Value;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

/// One parsed request; a body that is not JSON becomes `Value::Null`.
pub struct Request {
    pub method: String,
    pub path: String,
    pub body: Value,
}

/// `(status, reason, json body)` of one routed request.
pub type Reply = (u16, &'static str, Value);

/// Serve until the listener errors; every connection is handled in its own task.
pub async fn spawn(control: Arc<Mutex<Control>>) -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let (stream, _) = match listener.accept().await {
                Ok(s) => s,
                Err(_) => break,
            };
            let control = control.clone();
            tokio::spawn(async move {
                if let Err(e) = serve(stream, control).await {
                    eprintln!("mock opencode: {e}");
                }
            });
        }
    });
    addr
}

async fn serve(mut stream: TcpStream, control: Arc<Mutex<Control>>) -> std::io::Result<()> {
    let Some(req) = read_request(&mut stream).await? else {
        return Ok(());
    };
    let (status, reason, body) = super::routes::handle(&req, &control).await;
    let body = body.to_string();
    let response = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\n\
         Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(response.as_bytes()).await?;
    stream.shutdown().await
}

/// Headers first, then exactly `Content-Length` bytes of body; `None` when
/// the peer closed before sending anything.
async fn read_request(stream: &mut TcpStream) -> std::io::Result<Option<Request>> {
    let mut buf = Vec::new();
    let mut tmp = [0u8; 8192];
    let header_end = loop {
        if let Some(pos) = find(&buf, b"\r\n\r\n") {
            break pos + 4;
        }
        let n = stream.read(&mut tmp).await?;
        if n == 0 {
            return Ok(None);
        }
        buf.extend_from_slice(&tmp[..n]);
    };
    let head = String::from_utf8_lossy(&buf[..header_end]).to_string();
    let content_length = head
        .lines()
        .find_map(|l| {
            let (k, v) = l.split_once(':')?;
            k.trim()
                .eq_ignore_ascii_case("content-length")
                .then(|| v.trim().parse::<usize>().ok())
                .flatten()
        })
        .unwrap_or(0);
    while buf.len() < header_end + content_length {
        let n = stream.read(&mut tmp).await?;
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&tmp[..n]);
    }
    let mut line = head.lines().next().unwrap_or("").split_whitespace();
    let method = line.next().unwrap_or("").to_string();
    let path = line.next().unwrap_or("").to_string();
    let text = String::from_utf8_lossy(&buf[header_end..])
        .trim()
        .to_string();
    let body = serde_json::from_str(&text).unwrap_or(Value::Null);
    Ok(Some(Request { method, path, body }))
}

/// Wall-clock milliseconds since the epoch.
pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}
