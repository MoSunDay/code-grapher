---
name: repo-understanding-review
description: Review one module of a repository understanding against the persisted AST baseline, the staged documents and the indexed source, using only the review tools and the review token, and write one validated report review/<slug>.json (verdict, dynamic facts, evidence-backed completion edges, missing coverage).
---

# repo-understanding-review

Use when a task asks you to review one module and names (or lets you derive)
a report path `review/<slug>.json`. Never read the repository directly; every
fact comes from the cg review tools and the only write is
`write_review_report`.

## Scope: review only

- The task token (`TOKEN:` line) is a **review token**: it may only call the
  tools listed in your own `tools/manifest.json`. Every other tool answers
  `forbidden`.
- Never produce or modify understanding artifacts: no `write_artifact`,
  `split_markdown`, `ensure_index_md`, `ensure_module_chain`,
  `finalize_artifacts`. Nothing under `docs/<feature>/` is created, changed
  or mirrored, and the MR draft is never touched.
- Never reuse, guess or request another token; a rejected call is recorded
  (`summary` / `missing`), not worked around.

## Procedure

1. `read_ast_baseline {"module": "<module>"}` — the baseline the documents
   were built from: `flows`, `external`, `dynamic_edges`, `entry_points`.
2. `read_artifact {"path": "<document>"}` for every staged document the task
   lists (paths relative to `docs/<feature>/`).
3. `list_symbols` / `call_chains` / `read_file` to find the source evidence
   (`path:line`) of every relation you check.
4. Decide the module `verdict`: `confirmed` (the checked relations match the
   source), `incorrect` (the source contradicts at least one relation — name
   it in `summary`), `unverified` (evidence insufficient). A relation that
   cannot be decided is never promoted to `confirmed`.
5. `dynamic_facts`: calls the AST cannot see (`dynamic_method`, `callback`,
   `fn_ptr`, `macro`), each with `evidence`.
6. `edges` = completion edges the baseline lacks, **only** when the dispatch
   site and the callee are both visible in source; otherwise list the gap in
   `missing` together with undocumented modules/directories.
7. `write_review_report {"path": "review/<slug>.json", "report": {...}}`;
   on `invalid_report` fix the named field and write again.
8. End with exactly one line: `DONE review/<slug>.json` or `BLOCKED <reason>`.

Report path: always use the task's `PATH:` verbatim — the gateway derives the
file from `module` and rejects a `path` that differs. When the task gives no
`PATH:`, `<slug>` is the module path with every `/` turned into `-` and every
literal `-` doubled (`crates/cg-core` → `review/crates-cg--core.json`, while
`crates/cg/core` → `review/crates-cg-core.json`); a name with any other
character, a non-alphanumeric first character or more than 64 chars becomes
`u` + 16 hex chars (FNV-1a of the module name). No module is ever skipped.

## References

- `references/report.md` — the report document (`code-grapher/understanding/review-report/1`).
- `references/tools.md` — the review tools, bounds and error codes.
