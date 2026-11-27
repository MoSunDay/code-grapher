//! Manual edit path: write one file onto an existing `mr/<name>` branch.
//!
//! Edits are commits on the draft branch, never on `main` (the stable state
//! only changes through human approve). The branch must already exist —
//! create it with a draft refresh or document generation — and the path must
//! live inside the MR's own namespace `docs/<name>/`, so a later refresh can
//! never silently drop the edit from another MR's docs. An optional
//! `expected_tip` guards against clobbering a concurrent refresh.

use anyhow::{bail, Result};
use std::path::Path;

use crate::git::{self};
use crate::lock;
use crate::model::{mr_branch, validate_feature_name};
use crate::ops::draft::docs_prefix;
use crate::ops::read::MAX_BLOB_BYTES;
use crate::paths::{
    canonical_root, checked_write, ensure_dir_checked, repo_dir, validate_rel_path,
    validate_repo_id,
};

/// Longest allowed author identity, in bytes (before trimming).
const MAX_AUTHOR_BYTES: usize = 64;

/// Edit request; `author` is recorded as the commit author.
#[derive(Debug, Clone, Default)]
pub struct EditParams<'a> {
    pub author: &'a str,
    /// Require this `mr/<name>` tip hash before writing.
    pub expected_tip: Option<&'a str>,
}

/// Result of a manual edit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EditOutcome {
    /// Content already matched the branch tip; nothing committed.
    Noop { tip: String },
    /// File written and committed; the new branch tip.
    Committed { commit: String },
}

impl EditOutcome {
    /// Branch tip after the edit.
    pub fn tip(&self) -> &str {
        match self {
            EditOutcome::Noop { tip } => tip,
            EditOutcome::Committed { commit } => commit,
        }
    }
}

/// Write `path` with `content` onto `mr/<name>` inside `<root>/<repo_id>`.
pub fn edit(
    root: &Path,
    repo_id: &str,
    name: &str,
    path: &str,
    content: &str,
    params: &EditParams<'_>,
) -> Result<EditOutcome> {
    validate_repo_id(repo_id)?;
    validate_feature_name(name)?;
    validate_rel_path(path)?;
    let namespace = docs_prefix(name);
    if !path.starts_with(&namespace) {
        bail!("editable path {path:?} must live under {namespace:?} (the MR's own namespace)");
    }
    if content.len() > MAX_BLOB_BYTES {
        bail!("content exceeds the {MAX_BLOB_BYTES}-byte limit");
    }
    let author = clean_author(params.author)?;

    let root = canonical_root(root)?;
    let _guard = lock::acquire(&root, repo_id)?;
    let repo = repo_dir(&root, repo_id)?;
    git::ensure_repo(&repo)?;
    let branch = mr_branch(name);
    let tip = git::tip(&repo, &branch)?.unwrap_or_default();
    if tip.is_empty() {
        bail!("MR {name:?} not found");
    }
    if let Some(expected) = params.expected_tip {
        if expected != tip {
            bail!("tip changed: expected {expected}, current {tip}; reload the file and retry");
        }
    }
    git::checkout(&repo, &branch)?;
    let rel = Path::new(path);
    if let Some(parent) = rel.parent() {
        if !parent.as_os_str().is_empty() {
            ensure_dir_checked(&repo, parent)?;
        }
    }
    checked_write(&repo, rel, content.as_bytes())?;
    git::stage_path(&repo, path)?;
    if git::staged_is_empty(&repo)? {
        return Ok(EditOutcome::Noop { tip });
    }
    let commit = git::commit_staged(&repo, &format!("edit: {path}"), author)?;
    Ok(EditOutcome::Committed { commit })
}

/// Trim and bound the author identity; empty falls back to the default.
fn clean_author(author: &str) -> Result<&str> {
    let trimmed = author.trim();
    if trimmed.len() > MAX_AUTHOR_BYTES {
        bail!("author exceeds {MAX_AUTHOR_BYTES} bytes");
    }
    if trimmed.chars().any(char::is_control) {
        bail!("author must not contain control characters");
    }
    Ok(trimmed)
}
