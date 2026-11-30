---
name: repo-understanding
description: Generate one repository-understanding document (overview, architecture, modules, symbols, call graph, glossary) from code-grapher tool facts and stage it under docs/<feature>/ with the 400-line / 10-object layout rules.
---

# repo-understanding

Use when a task header starts with `TASK:` / `PATH:` / `TOOLS:` / `TOKEN:`.
Never read the repository directly; every fact comes from the cg tools and
every write lands in the session staging area.

## Tools (POST `$CG_TOOLS/<name>`, Bearer `$CG_TOKEN`, JSON args)

| name | args | returns |
|---|---|---|
| `repo_overview` | – | size, languages, largest files, limits |
| `list_modules` | `limit?` | modules with `files`, `loc`, `symbols`, `suggested_path` |
| `list_symbols` | `module?`, `file?`, `kind?`, `q?`, `limit?` | `qual_path`, `file`, `line`, `is_pub` |
| `call_chains` | `module?` or `symbol?`, `limit?` | edges `from → to` with `kind`/`source` |
| `read_file` | `path`, `max_bytes?` | head of an indexed file (≤32 KiB) |
| `ensure_module_chain` | `module`, `path?` | writes `<path>/chain.json` (entry points, layers, flows) |
| `write_artifact` | `path`, `content` | writes one artifact (`.md` ≤400 lines) |
| `split_markdown` | `path`, `content` | splits at H2/H3/paragraph into `<name>-N.md` |
| `ensure_index_md` | `dir?`, `entries?` | creates a missing `index.md` |
| `finalize_artifacts` | – | **orchestrator-only, never call it**: the orchestrator runs it once after all six document sessions to validate the tree and mirror it to the MR draft |

Errors: `{error, code, hint}` with codes `bad_request | not_found | forbidden |
too_large | invalid_tree | internal`.

## Layout rules (checked by the orchestrator's `finalize_artifacts`)

- `finalize_artifacts` is reserved for the orchestrator: it runs once after all
  six document sessions. A document session never calls it — the other
  required documents belong to other sessions and are still missing, so a
  mid-run call can only fail with `invalid_tree`. Write your `PATH` document
  (plus the `index.md` / `chain.json` the task asks for) and reply `DONE`.
- Required: `overview.md`, `architecture.md`, `modules/index.md`,
  `symbols.md`, `call-graph.md`, `glossary.md`, plus a root `index.md`.
- Every directory needs an `index.md` listing at most 10 objects
  (`- [title](href) — summary`); group larger sets into `gNN/` sub-directories.
- One markdown file ≤400 lines; `chain.json` only from `ensure_module_chain`.
- Paths are relative to `docs/<feature>/`; a `docs/<feature>/` prefix is accepted.

## Reply protocol

End with exactly one line: `DONE <path>` or `BLOCKED <reason>`.
