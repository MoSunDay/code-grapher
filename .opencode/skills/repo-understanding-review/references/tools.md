# cg review tool reference

Transport: `POST {CG_TOOLS}/<name>` with `Authorization: Bearer <review token>`
(the `TOKEN:` line of the task) and a JSON object body. Every response is
JSON; failures are `{error, code, hint}`.

The authority on what you may call is your own `tools/manifest.json`
(`code-grapher/understanding/tools/1`, role `review`). Never call a tool that
is not in it.

| name | args | returns |
|---|---|---|
| `repo_overview` | – | size, languages, largest files, limits |
| `list_modules` | `limit?` | modules with `files`, `loc`, `symbols`, `suggested_path` |
| `list_symbols` | `module?`, `file?`, `kind?`, `q?`, `limit?` | `qual_path`, `file`, `line`, `is_pub` |
| `call_chains` | `module?` or `symbol?`, `limit?` | edges `from → to` with `kind`/`source` |
| `read_file` | `path`, `max_bytes?` | head of an indexed file (≤32 KiB); the source of `path:line` evidence |
| `read_ast_baseline` | `module?`, `detail?`, `limit?` | the persisted baseline (`code-grapher/understanding/ast-baseline/1`): module index; full `layers` / `flows` / `external` / `dynamic_edges` for one `module` or with `detail` |
| `read_artifact` | `path`, `max_bytes?` | bounded content of one file staged in this session (16 KiB default, 256 KiB max, `truncated` flag) |
| `write_review_report` | `report` (object) or `content` (JSON text), `path?` | writes `review/<slug>.json`; returns `{ok, path, module, verdict, dynamic_facts, edges, missing}` |

| code | HTTP | meaning |
|---|---|---|
| `bad_request` | 400 | missing/invalid argument |
| `unauthorized` | 401 | missing or revoked review token — record it and stop calling |
| `forbidden` | 403 | tool outside the review role, or unsafe path — never retry with another token |
| `not_found` | 404 | unknown module/file/symbol, artifact not staged in this session, or no baseline persisted yet |
| `too_large` | 413 | result above the bound |
| `invalid_report` | – | the report violates `references/report.md`; `error` names the field — fix it and write again |
| `internal` | 500 | DB / file system error |

Bounds: `list_modules` ≤50, `list_symbols` ≤100, `call_chains` ≤50 edges,
`read_file` 4 KiB by default / 32 KiB max, `read_ast_baseline` ≤50 modules
(≤5 with `detail` unless `limit` is given).

Production tools (`ensure_module_chain`, `ensure_index_md`, `write_artifact`,
`split_markdown`, `finalize_artifacts`) are not in your manifest and answer
`forbidden` with the review token; do not try them.
