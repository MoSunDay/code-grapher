//! Startup self-heal of Git URL identities: origin backfill for `ready` local
//! repos, canonical rewrite of legacy raw spellings, dedup and idempotency.

use cg_db::repos;
use cg_server::backfill_git_urls;

fn git_ok(dir: &std::path::Path, args: &[&str]) {
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .expect("git binary");
    assert!(out.status.success(), "git {args:?} failed");
}

/// Fresh temp repository whose `origin` remote points at `url`.
fn git_repo_with_origin(url: &str) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    git_ok(dir.path(), &["init", "--quiet"]);
    git_ok(dir.path(), &["remote", "add", "origin", url]);
    dir
}

async fn fresh_db() -> (tempfile::TempDir, libsql::Connection) {
    let dir = tempfile::tempdir().unwrap();
    let db = cg_db::open_local(&dir.path().join("test.db"))
        .await
        .unwrap();
    cg_db::migrate(&db).await.unwrap();
    (dir, db)
}

async fn git_url_of(db: &libsql::Connection, id: i64) -> Option<String> {
    repos::get(db, id).await.unwrap().unwrap().git_url
}

#[tokio::test]
async fn backfill_reads_origin_normalizes_legacy_and_skips_taken_identities() {
    let (_data, db) = fresh_db().await;
    let git_a = git_repo_with_origin("git@github.com:org/repo.git");
    let git_b = git_repo_with_origin("https://github.com/org/repo.git"); // same canonical as a
    let git_c = git_repo_with_origin("https://github.com/org/other.git");
    let git_e = git_repo_with_origin("https://github.com/org/cloning.git");
    let plain_d = tempfile::tempdir().unwrap();
    let plain_f = tempfile::tempdir().unwrap();
    let path = |d: &tempfile::TempDir| d.path().to_str().unwrap().to_string();
    let a = repos::upsert(&db, &path(&git_a), "a", None).await.unwrap();
    let b = repos::upsert(&db, &path(&git_b), "b", None).await.unwrap();
    let c = repos::upsert(
        &db,
        &path(&git_c),
        "c",
        Some("https://GitHub.com/Org/Other.git"),
    )
    .await
    .unwrap();
    let d = repos::upsert(&db, &path(&plain_d), "d", None)
        .await
        .unwrap();
    let e = repos::upsert(&db, &path(&git_e), "e", None).await.unwrap();
    repos::set_status(&db, e.id, cg_core::repo_status::CLONING, None)
        .await
        .unwrap();
    let f = repos::upsert(&db, &path(&plain_f), "f", Some("not a url"))
        .await
        .unwrap();

    assert_eq!(backfill_git_urls(&db).await, (1, 1));

    assert_eq!(
        git_url_of(&db, a.id).await.as_deref(),
        Some("github.com/org/repo")
    );
    assert_eq!(
        git_url_of(&db, b.id).await,
        None,
        "identity already owned by a"
    );
    assert_eq!(
        git_url_of(&db, c.id).await.as_deref(),
        Some("github.com/Org/Other"), // host lowercased, path casing kept
        "legacy raw spelling rewritten to canonical"
    );
    assert_eq!(git_url_of(&db, d.id).await, None, "not a git checkout");
    assert_eq!(
        git_url_of(&db, e.id).await,
        None,
        "not ready: clone dir absent"
    );
    assert_eq!(
        git_url_of(&db, f.id).await.as_deref(),
        Some("not a url"),
        "unparseable legacy value left as is"
    );
    assert_eq!(
        backfill_git_urls(&db).await,
        (0, 0),
        "second pass is a no-op"
    );
}
