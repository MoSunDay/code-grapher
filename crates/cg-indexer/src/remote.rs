//! Git remote identity for local checkouts.
//!
//! Purely local: reads a checkout's `origin` remote via `git remote get-url
//! origin` (prompts disabled, stdin/stderr null, no network) and, when git is
//! not installed or cannot run (minimal container images), straight from the
//! checkout's `.git/config`. Repositories registered by path thereby derive
//! the same canonical `git_url` identity as URL-registered clones.

use anyhow::{Context, Result};
use cg_feature::canonical_git_url;
use std::path::{Path, PathBuf};

/// Raw `origin` URL of the checkout at `path`, exactly as configured. `None`
/// when `path` is not a git checkout, nothing can be read, or there is no
/// origin remote.
pub fn origin_url(path: &Path) -> Option<String> {
    git_remote_origin(path).or_else(|| config_origin(path))
}

/// `git -C <path> remote get-url origin`: honors every layout git knows
/// (worktrees, submodules, bare, `insteadOf` rewrites). `None` when `path` is
/// not a directory, git cannot be spawned, the exit code is non-zero or the
/// output is empty.
fn git_remote_origin(path: &Path) -> Option<String> {
    if !path.is_dir() {
        return None;
    }
    let output = std::process::Command::new("git")
        .arg("-C")
        .arg(path)
        .args(["remote", "get-url", "origin"])
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let url = String::from_utf8_lossy(&output.stdout).trim().to_string();
    (!url.is_empty()).then_some(url)
}

/// Read `[remote "origin"] url` from the checkout's git config without git.
/// Resolves a `.git` *file* (`gitdir: <path>`, worktrees/submodules) to its
/// git dir, follows `commondir` for linked worktrees, and treats a directory
/// holding `config` + `HEAD` as a bare git dir.
fn config_origin(path: &Path) -> Option<String> {
    let git_dir = locate_git_dir(path)?;
    let config = std::fs::read_to_string(git_dir.join("config")).ok()?;
    remote_url(&config).filter(|url| !url.is_empty())
}

/// Git dir of the checkout at `path` (`.git` dir, `gitdir:` pointer, or bare).
fn locate_git_dir(path: &Path) -> Option<PathBuf> {
    let dot_git = path.join(".git");
    if dot_git.is_dir() {
        return Some(dot_git);
    }
    if path.join("config").is_file() && path.join("HEAD").is_file() {
        return Some(path.to_path_buf()); // bare repository
    }
    let pointer = read_trimmed(&dot_git)?;
    let target = Path::new(pointer.strip_prefix("gitdir:")?.trim());
    let git_dir = join_relative_to(path, target);
    // linked worktrees keep `config` in the common dir shared with the main repo
    match read_trimmed(&git_dir.join("commondir")) {
        Some(common) => Some(join_relative_to(&git_dir, Path::new(&common))),
        None => Some(git_dir),
    }
}

fn join_relative_to(base: &Path, target: &Path) -> PathBuf {
    if target.is_absolute() {
        target.to_path_buf()
    } else {
        base.join(target)
    }
}

fn read_trimmed(path: &Path) -> Option<String> {
    let text = std::fs::read_to_string(path).ok()?;
    let trimmed = text.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

/// First `url` under `[remote "origin"]` in git-config text. Covers the subset
/// git writes: `[section "sub"]` / `[section.sub]` headers, `name = value`
/// pairs, `#`/`;` comments and double-quoted values with backslash escapes.
fn remote_url(config: &str) -> Option<String> {
    let mut in_origin = false;
    for raw in config.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if let Some(rest) = line.strip_prefix('[') {
            in_origin = is_remote_origin_section(rest.split_once(']').map_or(rest, |(h, _)| h));
            continue;
        }
        if !in_origin {
            continue;
        }
        if let Some((name, value)) = line.split_once('=') {
            if name.trim().eq_ignore_ascii_case("url") {
                return Some(unquote(value));
            }
        }
    }
    None
}

/// `[remote "origin"]` or the dotted `[remote.origin]` spelling.
fn is_remote_origin_section(header: &str) -> bool {
    let header = header.trim();
    match header.split_once(char::is_whitespace) {
        Some((name, sub)) => name.eq_ignore_ascii_case("remote") && unquote(sub) == "origin",
        None => matches!(header.split_once('.'), Some((name, sub))
            if name.eq_ignore_ascii_case("remote") && sub == "origin"),
    }
}

/// Trim and strip optional double quotes, resolving `\n \t \\ \"` escapes.
fn unquote(value: &str) -> String {
    let value = value.trim();
    let body = match value
        .strip_prefix('"')
        .and_then(|rest| rest.strip_suffix('"'))
    {
        Some(body) => body,
        None => return value.to_string(),
    };
    let mut out = String::with_capacity(body.len());
    let mut chars = body.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => match chars.next() {
                Some('n') => out.push('\n'),
                Some('t') => out.push('\t'),
                Some(other) => out.push(other),
                None => {}
            },
            _ => out.push(c),
        }
    }
    out
}

/// Repository identity for a local checkout. A non-blank explicit `git_url`
/// wins and is validated + canonicalized (invalid -> `Err`); otherwise the
/// checkout's `origin` remote is used, and a missing or unparseable origin
/// (e.g. a local filesystem path carrying no host) simply yields `Ok(None)`.
pub fn resolve_git_url(path: &Path, explicit: Option<&str>) -> Result<Option<String>> {
    match explicit.map(str::trim) {
        Some(raw) if !raw.is_empty() => canonical_git_url(raw)
            .map(Some)
            .with_context(|| format!("invalid explicit git_url {raw:?}")),
        _ => Ok(origin_url(path).and_then(|u| canonical_git_url(&u).ok())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn git_ok(dir: &Path, args: &[&str]) {
        let out = std::process::Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .output()
            .expect("git binary");
        assert!(out.status.success(), "git {args:?} failed");
    }

    fn repo_with_origin(url: &str) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        git_ok(dir.path(), &["init", "--quiet"]);
        git_ok(dir.path(), &["remote", "add", "origin", url]);
        dir
    }

    fn write(path: &Path, text: &str) {
        std::fs::write(path, text).unwrap();
    }

    #[test]
    fn reads_origin_from_real_checkout_with_and_without_git() {
        let dir = repo_with_origin("git@github.com:org/repo.git");
        let path = dir.path();
        assert_eq!(
            git_remote_origin(path).as_deref(),
            Some("git@github.com:org/repo.git")
        );
        assert_eq!(config_origin(path), git_remote_origin(path));
        assert_eq!(
            origin_url(path).as_deref(),
            Some("git@github.com:org/repo.git")
        );
        assert_eq!(
            resolve_git_url(path, None).unwrap().as_deref(),
            Some("github.com/org/repo")
        );
    }

    #[test]
    fn config_fallback_parses_quotes_dotted_sections_and_gitdir_pointers() {
        // quoted value with escapes + decoy remote, no git binary involved
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join(".git")).unwrap();
        write(
            &dir.path().join(".git/config"),
            "# comment\n[core]\n\tbare = false\n[remote \"upstream\"]\n\turl = https://x/other\n\tfetch = \"+refs/*:refs/*\"\n[remote \"origin\"]\n\turl = \"https://user:tok@Example.com/o/r.git\"\n ; trailing comment\n",
        );
        assert_eq!(
            config_origin(dir.path()).as_deref(),
            Some("https://user:tok@Example.com/o/r.git")
        );

        // dotted subsection spelling
        write(
            &dir.path().join(".git/config"),
            "[remote.origin]\nurl = ssh://git@h/p\n",
        );
        assert_eq!(config_origin(dir.path()).as_deref(), Some("ssh://git@h/p"));

        // `.git` file with a relative gitdir pointer + commondir (linked worktree:
        // config lives in the common dir, not in the per-worktree git dir)
        let worktree = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(worktree.path().join("wt-git")).unwrap();
        std::fs::create_dir_all(worktree.path().join("real")).unwrap();
        write(&worktree.path().join(".git"), "gitdir: wt-git\n");
        write(&worktree.path().join("wt-git/commondir"), "../real\n");
        write(
            &worktree.path().join("real/config"),
            "[remote \"origin\"]\nurl = https://github.com/o/wt\n",
        );
        assert_eq!(
            config_origin(worktree.path()).as_deref(),
            Some("https://github.com/o/wt")
        );

        // bare repository directory
        let bare = tempfile::tempdir().unwrap();
        write(&bare.path().join("HEAD"), "ref: refs/heads/main\n");
        write(
            &bare.path().join("config"),
            "[remote \"origin\"]\nurl = https://github.com/o/bare\n",
        );
        assert_eq!(
            config_origin(bare.path()).as_deref(),
            Some("https://github.com/o/bare")
        );
    }

    #[test]
    fn missing_checkout_or_origin_is_none() {
        let plain = tempfile::tempdir().unwrap();
        assert_eq!(origin_url(plain.path()), None, "not a git checkout");
        let no_origin = tempfile::tempdir().unwrap();
        git_ok(no_origin.path(), &["init", "--quiet"]);
        assert_eq!(
            origin_url(no_origin.path()),
            None,
            "git repo without origin"
        );
        assert_eq!(origin_url(Path::new("/definitely/not/here")), None);
    }

    #[test]
    fn explicit_url_wins_and_is_canonicalized_or_rejected() {
        let dir = repo_with_origin("git@github.com:org/repo.git");
        assert_eq!(
            resolve_git_url(dir.path(), Some(" https://github.com/Org/Repo.git ")).unwrap(),
            Some("github.com/Org/Repo".to_string())
        );
        assert!(resolve_git_url(dir.path(), Some("not a url!")).is_err());
        assert_eq!(
            resolve_git_url(dir.path(), Some("   ")).unwrap(),
            Some("github.com/org/repo".into())
        );
        let plain = tempfile::tempdir().unwrap();
        assert_eq!(resolve_git_url(plain.path(), None).unwrap(), None);
    }

    #[test]
    fn unquote_handles_plain_and_escaped_values() {
        assert_eq!(unquote(" https://a/b "), "https://a/b");
        assert_eq!(unquote("\"a\\\"b\\\\c\""), "a\"b\\c");
        assert_eq!(unquote("\"x\""), "x");
        assert_eq!(unquote("\""), "\"");
    }
}
