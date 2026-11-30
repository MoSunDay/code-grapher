//! AST baseline persistence: one graph snapshot per repository, used by the
//! understanding pipeline to detect a stale baseline.

use anyhow::{Context, Result};
use cg_core::{AstBaseline, NewAstBaseline};
use libsql::{params, Connection};

const COLS: &str = "id, repo_id, index_run_id, fingerprint, baseline_json, module_count, \
                    symbol_count, edge_count, built_at";

fn map_baseline(row: &libsql::Row) -> Result<AstBaseline> {
    Ok(AstBaseline {
        id: row.get(0)?,
        repo_id: row.get(1)?,
        index_run_id: row.get(2)?,
        fingerprint: row.get(3)?,
        baseline_json: row.get(4)?,
        module_count: row.get(5)?,
        symbol_count: row.get(6)?,
        edge_count: row.get(7)?,
        built_at: row.get(8)?,
    })
}

/// Insert or replace the baseline of one repository (idempotent on `repo_id`).
/// Returns the stored row, including its `built_at` timestamp.
pub async fn upsert_ast_baseline(
    conn: &Connection,
    baseline: &NewAstBaseline,
) -> Result<AstBaseline> {
    conn.execute(
        "INSERT INTO repo_ast_baselines(repo_id, index_run_id, fingerprint, baseline_json,
            module_count, symbol_count, edge_count)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
         ON CONFLICT(repo_id) DO UPDATE SET
            index_run_id = excluded.index_run_id,
            fingerprint = excluded.fingerprint,
            baseline_json = excluded.baseline_json,
            module_count = excluded.module_count,
            symbol_count = excluded.symbol_count,
            edge_count = excluded.edge_count,
            built_at = datetime('now')",
        params![
            baseline.repo_id,
            baseline.index_run_id,
            baseline.fingerprint.as_str(),
            baseline.baseline_json.as_str(),
            baseline.module_count,
            baseline.symbol_count,
            baseline.edge_count,
        ],
    )
    .await?;
    ast_baseline(conn, baseline.repo_id)
        .await?
        .context("baseline row missing after upsert")
}

/// Current baseline of one repository, if any.
pub async fn ast_baseline(conn: &Connection, repo_id: i64) -> Result<Option<AstBaseline>> {
    let mut rows = conn
        .query(
            &format!("SELECT {COLS} FROM repo_ast_baselines WHERE repo_id = ?1"),
            params![repo_id],
        )
        .await?;
    match rows.next().await? {
        Some(row) => Ok(Some(map_baseline(&row)?)),
        None => Ok(None),
    }
}

/// Drop the baseline of one repository (forces a fresh baseline on next run).
pub async fn delete_ast_baseline(conn: &Connection, repo_id: i64) -> Result<()> {
    conn.execute(
        "DELETE FROM repo_ast_baselines WHERE repo_id = ?1",
        params![repo_id],
    )
    .await?;
    Ok(())
}
