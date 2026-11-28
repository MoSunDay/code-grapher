# cg tool reference

Transport: `POST {CG_TOOLS}/<name>` with `Authorization: Bearer <token>` and a
JSON object body. Every response is JSON; failures are `{error, code, hint}`.

| code | HTTP | meaning |
|---|---|---|
| `bad_request` | 400 | missing/invalid argument |
| `unauthorized` | 401 | missing or revoked token |
| `forbidden` | 403 | path escapes `docs/<feature>/` or unsafe component |
| `not_found` | 404 | unknown module/file/symbol |
| `too_large` | 413 | artifact > 256 KiB or `.md` > 400 lines |
| `invalid_tree` | 422 | layout violations; `error` lists `path: message` |

Bounds: `list_modules` ≤50, `list_symbols` ≤100, `call_chains` ≤50 edges,
`read_file` 4 KiB by default / 32 KiB max.

`ensure_module_chain {module, path}` defaults `path` to `modules/<module>`; the
file is deterministic (same module → same bytes), so re-running is a NOOP.

`finalize_artifacts` validates the whole tree first; on success it returns
`{ok, outcome: "draft"|"noop", commit, files}` and the documents are mirrored to
the `mr/<feature>` draft branch. It never approves.
