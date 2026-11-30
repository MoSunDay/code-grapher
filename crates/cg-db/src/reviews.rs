//! Repository reviews + dynamic facts produced by the understanding pipeline.
//! Reviews are keyed by `repo_id` (latest wins); dynamic facts are replaced
//! wholesale per `(repo_id, source)` inside one transaction.

use anyhow::{Context, Result};
use cg_core::{DynamicFactRow, NewDynamicFact, NewReview, ReviewRow};
use libsql::{params, Connection};

const REVIEW_COLS: &str = "id, repo_id, session, modules_reviewed, confirmed, incorrect, \
                           unverified, dynamic_facts, edges_added, report_json, created_at";

const FACT_COLS: &str = "id, repo_id, source, kind, subject, object, detail, confidence, \
                         evidence, module, created_at";

fn map_review(row: &libsql::Row) -> Result<ReviewRow> {
    Ok(ReviewRow {
        id: row.get(0)?,
        repo_id: row.get(1)?,
        session: row.get(2)?,
        modules_reviewed: row.get(3)?,
        confirmed: row.get(4)?,
        incorrect: row.get(5)?,
        unverified: row.get(6)?,
        dynamic_facts: row.get(7)?,
        edges_added: row.get(8)?,
        report_json: row.get(9)?,
        created_at: row.get(10)?,
    })
}

fn map_fact(row: &libsql::Row) -> Result<DynamicFactRow> {
    Ok(DynamicFactRow {
        id: row.get(0)?,
        repo_id: row.get(1)?,
        source: row.get(2)?,
        kind: row.get(3)?,
        subject: row.get(4)?,
        object: row.get(5)?,
        detail: row.get(6)?,
        confidence: row.get(7)?,
        evidence: row.get(8)?,
        module: row.get(9)?,
        created_at: row.get(10)?,
    })
}

/// Insert or replace the review of one repository; returns the stored row.
pub async fn upsert_review(conn: &Connection, input: &NewReview) -> Result<ReviewRow> {
    conn.execute(
        "INSERT INTO repo_reviews(repo_id, session, modules_reviewed, confirmed, incorrect,
            unverified, dynamic_facts, edges_added, report_json)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
         ON CONFLICT(repo_id) DO UPDATE SET
            session = excluded.session,
            modules_reviewed = excluded.modules_reviewed,
            confirmed = excluded.confirmed,
            incorrect = excluded.incorrect,
            unverified = excluded.unverified,
            dynamic_facts = excluded.dynamic_facts,
            edges_added = excluded.edges_added,
            report_json = excluded.report_json,
            created_at = datetime('now')",
        params![
            input.repo_id,
            input.session.as_str(),
            input.modules_reviewed,
            input.confirmed,
            input.incorrect,
            input.unverified,
            input.dynamic_facts,
            input.edges_added,
            input.report_json.as_str(),
        ],
    )
    .await?;
    review(conn, input.repo_id)
        .await?
        .context("review row missing after upsert")
}

/// Latest review of one repository, if any.
pub async fn review(conn: &Connection, repo_id: i64) -> Result<Option<ReviewRow>> {
    let mut rows = conn
        .query(
            &format!("SELECT {REVIEW_COLS} FROM repo_reviews WHERE repo_id = ?1"),
            params![repo_id],
        )
        .await?;
    match rows.next().await? {
        Some(row) => Ok(Some(map_review(&row)?)),
        None => Ok(None),
    }
}

/// Drop the review of one repository.
pub async fn delete_review(conn: &Connection, repo_id: i64) -> Result<()> {
    conn.execute(
        "DELETE FROM repo_reviews WHERE repo_id = ?1",
        params![repo_id],
    )
    .await?;
    Ok(())
}

async fn insert_facts(
    conn: &Connection,
    repo_id: i64,
    source: &str,
    facts: &[NewDynamicFact],
) -> Result<()> {
    for f in facts {
        conn.execute(
            "INSERT INTO repo_dynamic_facts(repo_id, source, kind, subject, object, detail,
                confidence, evidence, module)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                repo_id,
                source,
                f.kind.as_str(),
                f.subject.as_str(),
                f.object.as_str(),
                f.detail.as_deref(),
                f.confidence,
                f.evidence.as_deref(),
                f.module.as_deref(),
            ],
        )
        .await?;
    }
    Ok(())
}

/// Replace every fact of `(repo_id, source)` with `facts`, atomically.
/// Re-running with the same input leaves the table unchanged (idempotent);
/// an empty slice clears the source. Returns the number of facts written.
pub async fn replace_dynamic_facts(
    conn: &Connection,
    repo_id: i64,
    source: &str,
    facts: &[NewDynamicFact],
) -> Result<u64> {
    let tx = conn.transaction().await?;
    let written = async {
        tx.execute(
            "DELETE FROM repo_dynamic_facts WHERE repo_id = ?1 AND source = ?2",
            params![repo_id, source],
        )
        .await?;
        insert_facts(&tx, repo_id, source, facts).await?;
        Ok::<u64, anyhow::Error>(facts.len() as u64)
    }
    .await;
    match written {
        Ok(n) => {
            tx.commit().await?;
            Ok(n)
        }
        Err(e) => {
            tx.rollback().await?;
            Err(e)
        }
    }
}

/// All facts of `(repo_id, source)`, oldest first.
pub async fn list_dynamic_facts(
    conn: &Connection,
    repo_id: i64,
    source: &str,
) -> Result<Vec<DynamicFactRow>> {
    let mut rows = conn
        .query(
            &format!(
                "SELECT {FACT_COLS} FROM repo_dynamic_facts
                 WHERE repo_id = ?1 AND source = ?2 ORDER BY id"
            ),
            params![repo_id, source],
        )
        .await?;
    let mut out = Vec::new();
    while let Some(row) = rows.next().await? {
        out.push(map_fact(&row)?);
    }
    Ok(out)
}
