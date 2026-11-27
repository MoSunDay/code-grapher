//! Manual edit path: commit one file onto `mr/<name>`, with tip guard.

use cg_feature::ops::{self, DraftFile, EditOutcome, EditParams};
use cg_feature::repo_id_from_git_url;
use tempfile::TempDir;

const URL: &str = "https://github.com/owner/repo.git";
const NAME: &str = "理解";

fn files(entries: &[(&str, &str)]) -> Vec<DraftFile> {
    entries
        .iter()
        .map(|(path, content)| DraftFile {
            path: path.to_string(),
            content: content.to_string(),
        })
        .collect()
}

fn setup() -> (TempDir, String) {
    let dir = TempDir::new().unwrap();
    let repo_id = repo_id_from_git_url(URL).unwrap();
    (dir, repo_id)
}

#[test]
fn edit_updates_existing_file_and_creates_new_ones() {
    let (dir, repo_id) = setup();
    let root = dir.path();
    ops::draft(
        root,
        &repo_id,
        NAME,
        &files(&[("docs/理解/overview.md", "# 概览\n")]),
        None,
    )
    .unwrap();

    let updated = ops::edit(
        root,
        &repo_id,
        NAME,
        "docs/理解/overview.md",
        "# 概览\n\n补充内容\n",
        &EditParams {
            author: "alice",
            expected_tip: None,
        },
    )
    .unwrap();
    let EditOutcome::Committed { commit } = &updated else {
        panic!("expected Committed");
    };
    assert!(!commit.is_empty());

    let blob = ops::blob(root, &repo_id, Some(NAME), "docs/理解/overview.md").unwrap();
    assert!(blob.content.contains("补充内容"));

    let mrs = ops::mrs(root, &repo_id).unwrap();
    assert_eq!(mrs[0].tip, updated.tip());
    assert_eq!(mrs[0].ahead, 2, "one draft commit + one edit commit");

    // editing a not-yet-existing file inside the namespace creates it
    let created = ops::edit(
        root,
        &repo_id,
        NAME,
        "docs/理解/notes.md",
        "new\n",
        &EditParams::default(),
    )
    .unwrap();
    assert!(matches!(created, EditOutcome::Committed { .. }));
    let tree = ops::tree(root, &repo_id, Some(NAME)).unwrap();
    assert!(tree
        .iter()
        .any(|f| f.path == "docs/理解/notes.md" && f.state == ops::FileBadge::Draft));

    // author identity lands in the commit
    let commits = ops::commits(root, &repo_id, NAME).unwrap();
    let edit_commit = commits
        .iter()
        .find(|c| c.subject == "edit: docs/理解/overview.md")
        .expect("edit commit");
    assert_eq!(edit_commit.author, "alice");
}

#[test]
fn edit_is_noop_for_identical_content() {
    let (dir, repo_id) = setup();
    let root = dir.path();
    ops::draft(
        root,
        &repo_id,
        NAME,
        &files(&[("docs/理解/a.md", "same\n")]),
        None,
    )
    .unwrap();
    let before = ops::mrs(root, &repo_id).unwrap()[0].tip.clone();

    let outcome = ops::edit(
        root,
        &repo_id,
        NAME,
        "docs/理解/a.md",
        "same\n",
        &EditParams {
            author: "bob",
            expected_tip: None,
        },
    )
    .unwrap();
    assert_eq!(
        outcome,
        EditOutcome::Noop {
            tip: before.clone()
        }
    );
    assert_eq!(
        ops::mrs(root, &repo_id).unwrap()[0].ahead,
        1,
        "no extra commit"
    );
}

#[test]
fn edit_rejects_bad_targets_and_stale_tips() {
    let (dir, repo_id) = setup();
    let root = dir.path();
    ops::draft(
        root,
        &repo_id,
        NAME,
        &files(&[("docs/理解/a.md", "v1\n")]),
        None,
    )
    .unwrap();
    let tip = ops::mrs(root, &repo_id).unwrap()[0].tip.clone();

    let outside = ops::edit(
        root,
        &repo_id,
        NAME,
        "docs/other/a.md",
        "x\n",
        &EditParams::default(),
    )
    .unwrap_err();
    assert!(outside.to_string().contains("own namespace"), "{outside}");

    let missing = ops::edit(
        root,
        &repo_id,
        "no-such-mr",
        "docs/no-such-mr/a.md",
        "x\n",
        &EditParams::default(),
    )
    .unwrap_err();
    assert!(missing.to_string().contains("not found"), "{missing}");

    let stale = ops::edit(
        root,
        &repo_id,
        NAME,
        "docs/理解/a.md",
        "v2\n",
        &EditParams {
            author: "",
            expected_tip: Some("0000000000000000000000000000000000000000"),
        },
    )
    .unwrap_err();
    assert!(stale.to_string().contains("tip changed"), "{stale}");

    let bad_author = ops::edit(
        root,
        &repo_id,
        NAME,
        "docs/理解/a.md",
        "v2\n",
        &EditParams {
            author: "a\nb",
            expected_tip: Some(&tip),
        },
    )
    .unwrap_err();
    assert!(bad_author.to_string().contains("control"), "{bad_author}");
}

#[test]
fn edit_reopens_a_merged_mr() {
    let (dir, repo_id) = setup();
    let root = dir.path();
    ops::draft(
        root,
        &repo_id,
        NAME,
        &files(&[("docs/理解/a.md", "v1\n")]),
        None,
    )
    .unwrap();
    ops::approve(
        root,
        &repo_id,
        NAME,
        &ops::ApproveParams {
            reviewer: "r",
            note: None,
            expected_tip: None,
        },
    )
    .unwrap();
    assert_eq!(
        ops::mrs(root, &repo_id).unwrap()[0].state,
        ops::MrState::Merged
    );

    ops::edit(
        root,
        &repo_id,
        NAME,
        "docs/理解/a.md",
        "v2\n",
        &EditParams::default(),
    )
    .unwrap();
    let mrs = ops::mrs(root, &repo_id).unwrap();
    assert_eq!(mrs[0].state, ops::MrState::Open, "edit reopens the branch");
    assert_eq!(mrs[0].ahead, 1);
}
