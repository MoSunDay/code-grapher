//! End-to-end understanding pipeline test against a hand-rolled mock opencode
//! server: digest -> prompts -> draft on `mr/<feature>` -> noop on re-run.

use cg_analyzer::opencode::OpencodeClient;
use cg_analyzer::understanding::{self, DocConfig, DocProgress, Mode};
use cg_core::{ParsedSymbol, SymbolKind};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

const CANNED: &str = "# 测试文档\n\n这是 mock 模型返回的正文，用于验证仓库理解文档生成链路。\n\n\
## 小节\n\n- 要点一\n- 要点二\n- 要点三\n\n\
正文长度需要超过八十个字符，因此这里再补充一句说明，确保 sanitize 不会判定为过短而回退到占位内容。\n";

#[tokio::test]
async fn generate_writes_draft_and_repeats_as_noop() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("repo");
    std::fs::create_dir_all(src.join("src")).unwrap();
    std::fs::write(
        src.join("README.md"),
        "# demo\n\nA demo repository used by the understanding test.",
    )
    .unwrap();
    std::fs::write(
        src.join("src/lib.rs"),
        "pub struct Config;\npub fn run() {}\n",
    )
    .unwrap();

    let db = cg_db::open_local(&dir.path().join("test.db"))
        .await
        .unwrap();
    cg_db::migrate(&db).await.unwrap();
    let repo = cg_db::repos::upsert(
        &db,
        src.to_str().unwrap(),
        "demo",
        Some("github.com/demo/repo"),
    )
    .await
    .unwrap();
    let file_id = cg_db::files::upsert(&db, repo.id, "src/lib.rs", Some("rust"), "h1", 1, 2)
        .await
        .unwrap();
    cg_db::symbols::replace_file_symbols(
        &db,
        repo.id,
        file_id,
        &[
            ParsedSymbol {
                kind: SymbolKind::Struct,
                name: "Config".into(),
                qual_path: "Config".into(),
                start_line: 1,
                end_line: 1,
                parent_qual: None,
                is_pub: true,
            },
            ParsedSymbol {
                kind: SymbolKind::Function,
                name: "run".into(),
                qual_path: "run".into(),
                start_line: 2,
                end_line: 2,
                parent_qual: None,
                is_pub: true,
            },
        ],
    )
    .await
    .unwrap();

    let (addr, prompts) = spawn_mock().await;
    let client = OpencodeClient::new(format!("http://127.0.0.1:{}", addr.port()), None);
    let cfg = DocConfig {
        feature_name: "测试理解".into(),
        timeout: Duration::from_secs(10),
        mode: Mode::Pipeline,
        review_cap: understanding::review::DEFAULT_CAP,
    };
    let root = dir.path().join("feature");
    std::fs::create_dir_all(&root).unwrap();

    let events = Arc::new(Mutex::new(Vec::new()));
    let sink = events.clone();
    let result = understanding::generate(
        &db,
        &repo,
        &root,
        &client,
        &cfg,
        None,
        move |p: DocProgress| {
            sink.lock().unwrap().push(p);
        },
    )
    .await
    .unwrap();

    assert_eq!(result.outcome, "draft");
    assert_eq!(result.files, understanding::prompts::SPECS.len() + 1);
    assert!(result.commit.is_some());
    assert_eq!(
        prompts.load(Ordering::SeqCst),
        understanding::prompts::SPECS.len()
    );
    assert!(events.lock().unwrap().iter().any(|p| p.stage == "write"));
    // Pipeline mode reviews nothing: no baseline, no review row, no review
    // documents and none of the agent stages.
    assert_eq!(result.reviewed, 0);
    assert!(result.review_warnings.is_empty());
    assert!(cg_db::baseline::ast_baseline(&db, repo.id)
        .await
        .unwrap()
        .is_none());
    assert!(cg_db::reviews::review(&db, repo.id)
        .await
        .unwrap()
        .is_none());

    let repo_id = cg_db::repos::feature_repo_id_of(&repo).unwrap();
    let files = cg_feature::ops::tree(&root, &repo_id, Some("测试理解")).unwrap();
    assert_eq!(files.len(), understanding::prompts::SPECS.len() + 1);
    assert!(files.iter().all(|f| f.path.starts_with("docs/测试理解/")));
    let index = cg_feature::ops::blob(
        &root,
        &repo_id,
        Some("测试理解"),
        "docs/测试理解/index.json",
    )
    .unwrap();
    assert!(index
        .content
        .contains("\"schema\": \"code-grapher/understanding/1\""));
    let overview = cg_feature::ops::blob(
        &root,
        &repo_id,
        Some("测试理解"),
        "docs/测试理解/overview.md",
    )
    .unwrap();
    assert!(
        overview.content.contains("mock 模型返回的正文"),
        "{}",
        overview.content
    );

    // identical regeneration must be a NOOP (byte-identical mirror)
    let again = understanding::generate(&db, &repo, &root, &client, &cfg, None, |_| {})
        .await
        .unwrap();
    assert_eq!(again.outcome, "noop");
}

/// Minimal mock of the opencode server contract (docs/opencode-server.md).
async fn spawn_mock() -> (std::net::SocketAddr, Arc<AtomicUsize>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let prompts = Arc::new(AtomicUsize::new(0));
    let counter = prompts.clone();
    tokio::spawn(async move {
        loop {
            let (stream, _) = match listener.accept().await {
                Ok(s) => s,
                Err(_) => break,
            };
            let counter = counter.clone();
            tokio::spawn(async move {
                if let Err(e) = serve(stream, &counter).await {
                    eprintln!("mock opencode: {e}");
                }
            });
        }
    });
    (addr, prompts)
}

async fn serve(mut stream: TcpStream, prompts: &AtomicUsize) -> std::io::Result<()> {
    let mut buf = Vec::new();
    let mut tmp = [0u8; 8192];
    let header_end = loop {
        if let Some(pos) = find(&buf, b"\r\n\r\n") {
            break pos + 4;
        }
        let n = stream.read(&mut tmp).await?;
        if n == 0 {
            return Ok(());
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
    let (status, body) = route(&method, &path, prompts);
    let response = format!(
        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(response.as_bytes()).await?;
    stream.shutdown().await
}

fn route(method: &str, path: &str, prompts: &AtomicUsize) -> (&'static str, String) {
    match (method, path) {
        ("POST", "/api/sessions") => ("200 OK", r#"{"id":"s1"}"#.into()),
        ("POST", p) if p.starts_with("/api/sessions/") && p.ends_with("/prompt") => {
            prompts.fetch_add(1, Ordering::SeqCst);
            ("200 OK", r#"{"admitted_seq":1,"ok":true}"#.into())
        }
        ("GET", p) if p.starts_with("/api/sessions/") && p.ends_with("/messages") => {
            let created_at = now_ms() + 10_000;
            (
                "200 OK",
                format!(
                    r#"{{"id":"s1","messages":[{{"id":"m1","role":"assistant","created_at":{created_at},"blocks":[{{"kind":"text","text":{:?}}}]}}],"meta":{{}}}}"#,
                    CANNED
                ),
            )
        }
        ("DELETE", _) => ("200 OK", "{}".into()),
        _ => (
            "404 Not Found",
            r#"{"error":"not found","ok":false}"#.into(),
        ),
    }
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}
