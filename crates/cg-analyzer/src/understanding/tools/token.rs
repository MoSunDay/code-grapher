//! Session tokens of the gateway: the opaque token registry shared with the
//! HTTP gateway, the bearer header parser, session ids and the per-session
//! staging directory.

use super::artifact;
use super::manifest::ToolRole;
use super::ToolError;
use serde::Serialize;
use std::collections::hash_map::RandomState;
use std::collections::HashMap;
use std::hash::{BuildHasher, Hasher};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

/// What a session token may touch: one repo, one feature, one run, one role.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ToolScope {
    pub repo_id: String,
    pub feature: String,
    pub session: String,
    /// Tools the token may call; enforced by [`super::dispatch`] before any handler.
    pub role: ToolRole,
}

/// In-memory token registry shared between the analyzer and the HTTP gateway.
#[derive(Clone, Default)]
pub struct TokenStore {
    tokens: Arc<Mutex<HashMap<String, ToolScope>>>,
}

impl TokenStore {
    pub fn new() -> Self {
        Self::default()
    }

    /// Mint a random opaque token bound to `scope`.
    pub fn issue(&self, scope: ToolScope) -> String {
        let token = random_token();
        self.tokens
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(token.clone(), scope);
        token
    }

    pub fn resolve(&self, token: &str) -> Option<ToolScope> {
        self.tokens
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(token)
            .cloned()
    }

    pub fn revoke(&self, token: &str) -> bool {
        self.tokens
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(token)
            .is_some()
    }

    pub fn len(&self) -> usize {
        self.tokens.lock().unwrap_or_else(|p| p.into_inner()).len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

fn random_token() -> String {
    let a = RandomState::new().build_hasher().finish();
    let b = RandomState::new().build_hasher().finish();
    let t = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!("{a:016x}{b:016x}{t:032x}")
}

/// `<millis hex>-<random hex>`: a session id made of plain hex and one dash,
/// so it always passes `plain_components` when used as a directory name.
pub fn new_session_id() -> String {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let random = RandomState::new().build_hasher().finish();
    format!("{now:x}-{random:016x}")
}

/// `Authorization: Bearer <token>` -> token.
pub fn parse_bearer(header: Option<&str>) -> Option<String> {
    let raw = header?.trim();
    let (scheme, value) = raw.split_once(' ')?;
    if !scheme.eq_ignore_ascii_case("bearer") {
        return None;
    }
    let value = value.trim();
    (!value.is_empty()).then(|| value.to_string())
}

/// Directory (under the feature root) that holds session staging areas.
pub const STAGING_DIR: &str = "staging";

/// Staging directory of one session:
/// `<feature_root>/staging/<feature_repo_id>/<session>`; both id components
/// must be plain names so a scope can never escape the feature root.
pub fn staging_dir(
    feature_root: &Path,
    feature_repo_id: &str,
    session: &str,
) -> Result<PathBuf, ToolError> {
    artifact::plain_components(feature_repo_id)?;
    artifact::plain_components(session)?;
    Ok(feature_root
        .join(STAGING_DIR)
        .join(feature_repo_id)
        .join(session))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bearer_header_is_parsed() {
        assert_eq!(parse_bearer(Some("Bearer abc")).as_deref(), Some("abc"));
        assert_eq!(parse_bearer(Some("Basic abc")), None);
        assert_eq!(parse_bearer(Some("Bearer   ")), None);
        assert_eq!(parse_bearer(None), None);
    }

    #[test]
    fn tokens_are_unique_and_scoped() {
        let store = TokenStore::new();
        let scope = ToolScope {
            repo_id: "r".into(),
            feature: "f".into(),
            session: "s".into(),
            role: ToolRole::Production,
        };
        let a = store.issue(scope.clone());
        let b = store.issue(scope.clone());
        assert_ne!(a, b);
        assert_eq!(store.resolve(&a), Some(scope.clone()));
        assert_eq!(store.len(), 2);
        assert!(store.revoke(&a));
        assert_eq!(store.resolve(&a), None);
    }
}
