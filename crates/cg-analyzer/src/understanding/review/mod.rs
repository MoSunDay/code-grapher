//! Module review of an agent-mode understanding run (stages `review` →
//! `complete`): which modules are reviewed, the per-module `cg-repo-review`
//! sessions, the review documents (`review/<slug>.json`, `review/index.md`,
//! `review.json`) and their persistence (dynamic facts, completion edges,
//! the single `repo_reviews` row).
//!
//! Split by responsibility: `cap.rs` (how many modules), `prompt.rs` (task
//! prompt), `session.rs` (one review session), `report.rs` (documents and
//! aggregation), `persist.rs` (graph + DB writes), `run.rs` (the `ast` and
//! `review` stages) and `complete.rs` (the `complete` stage).

pub mod cap;
pub mod complete;
pub mod persist;
pub mod prompt;
pub mod report;
pub mod run;
pub mod session;

pub use cap::{DEFAULT as DEFAULT_CAP, ENV};
pub use complete::{complete, Completed};
pub use report::{ModuleReport, ReviewSummary};
pub use run::{ast_stage, review_modules, total, ReviewRun, DONE_BEFORE_REVIEW};

use crate::understanding::tools::graph::{self, ModuleInfo};
use crate::understanding::tools::report::report_path;

/// One module scheduled for review, with its deterministic document paths.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModuleTarget {
    /// Module path exactly as `list_modules` returns it (`crates/cg-core`).
    pub module: String,
    /// Report file, relative to `docs/<feature>/` (`review/<slug>.json`).
    pub report: String,
    /// Staged module document (`<chain dir>/index.md`).
    pub doc: String,
    /// Directory of `chain.json` and the module document (`modules/<m>`),
    /// relative to `docs/<feature>/`.
    pub chain_dir: String,
}

/// The modules a run reviews: the first `cap` of the deterministic
/// `list_modules` ranking (LOC desc, name asc) among the documented modules.
/// No module is skipped because of its name: a name that cannot become a
/// plain slug (`review/<slug>.json`) gets the hashed slug (`u` + 16 hex);
/// only a blank name, which is never a module, has no report path.
pub fn targets(ranking: &[ModuleInfo], cap: usize) -> Vec<ModuleTarget> {
    ranking
        .iter()
        .take(graph::MAX_MODULES)
        .take(cap)
        .filter_map(|m| {
            let report = report_path(&m.name).ok()?;
            let chain_dir = chain_dir(m).to_string();
            Some(ModuleTarget {
                module: m.name.clone(),
                report,
                doc: format!("{chain_dir}/index.md"),
                chain_dir,
            })
        })
        .collect()
}

/// Directory of a module's `chain.json` / `index.md` (`modules/<m>` or its
/// bucketed form): the suggested document path without `.md`.
pub(crate) fn chain_dir(module: &ModuleInfo) -> &str {
    module
        .suggested_path
        .strip_suffix(".md")
        .unwrap_or(&module.suggested_path)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ranking(names: &[&str]) -> Vec<ModuleInfo> {
        names
            .iter()
            .enumerate()
            .map(|(i, n)| ModuleInfo {
                name: (*n).to_string(),
                files: 1,
                loc: i as i64,
                symbols: 1,
                suggested_path: format!("modules/{n}.md"),
            })
            .collect()
    }

    #[test]
    fn targets_take_the_first_cap_modules_and_hash_unplain_names() {
        let all = ranking(&["crates/a", "web/src", "bad name"]);
        let selected = targets(&all, 2);
        assert_eq!(
            selected
                .iter()
                .map(|t| (t.module.as_str(), t.report.as_str(), t.doc.as_str()))
                .collect::<Vec<_>>(),
            [
                (
                    "crates/a",
                    "review/crates-a.json",
                    "modules/crates/a/index.md"
                ),
                ("web/src", "review/web-src.json", "modules/web/src/index.md")
            ]
        );
        assert!(targets(&all, 0).is_empty(), "cap 0 reviews nothing");
        let three = targets(&all, 10);
        assert_eq!(three.len(), 3, "no module is skipped because of its name");
        assert_eq!(three[1].doc, "modules/web/src/index.md");
        assert_eq!(three[1].chain_dir, "modules/web/src");
        // A name without a plain slug gets the hashed report file (`u<hex>`);
        // the document paths keep the name as it is.
        let hashed = &three[2];
        assert_eq!(hashed.module, "bad name");
        assert!(
            hashed.report.starts_with("review/u") && hashed.report.ends_with(".json"),
            "{}",
            hashed.report
        );
        assert_eq!(hashed.report, report_path("bad name").unwrap());
        assert_eq!(hashed.doc, "modules/bad name/index.md");
        assert_eq!(hashed.chain_dir, "modules/bad name");
    }
}
