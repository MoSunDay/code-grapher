# Review report (`review/<slug>.json`, schema `code-grapher/understanding/review-report/1`)

One JSON object per reviewed module, UTF-8, no comments or trailing commas,
with every length limit below counted in UTF-8 bytes (not characters) and
exactly these keys (`summary` optional): `schema`, `module`, `verdict`,
`summary`, `dynamic_facts`, `edges`, `missing`. Unknown keys are rejected.

```json
{
  "schema": "code-grapher/understanding/review-report/1",
  "module": "crates/cg-core",
  "verdict": "confirmed",
  "summary": "flows and external calls match the source; one callback is dynamic (dynamic_facts[0])",
  "dynamic_facts": [
    { "kind": "callback", "subject": "cg_core::parser::walk", "object": "visitor",
      "detail": "boxed handler invoked through a trait object", "confidence": 0.9,
      "evidence": "crates/cg-core/src/parser.rs:42 — handler stored as Box<dyn Visitor>", "line": 42 }
  ],
  "edges": [
    { "from": "cg_core::parser::walk", "to": "visit_fn", "kind": "fn_ptr", "confidence": 0.8,
      "evidence": "crates/cg-core/src/parser.rs:43 — visitor.visit_fn(...) is called, absent from the baseline",
      "line": 43 }
  ],
  "missing": [ "docs for web/src" ]
}
```

| field | rule |
|---|---|
| `schema` | always `code-grapher/understanding/review-report/1` |
| `module` | module path exactly as the baseline / `list_modules` return it (≤512 bytes) |
| `verdict` | `confirmed`: every checked relation matches the source; `incorrect`: the source contradicts at least one relation (name it in `summary`); `unverified`: evidence insufficient to decide |
| `summary` | ≤2048 bytes, conclusion first, then the `path:line` evidence and counter-examples |
| `dynamic_facts[]` | ≤200 items; keys `kind`, `subject`, `object`, `detail`, `confidence`, `evidence`, `line` |
| `dynamic_facts[].kind` | one of `dynamic_method`, `callback`, `fn_ptr`, `macro` |
| `edges[]` | ≤200 completion edges; keys `from`, `to`, `kind`, `detail`, `confidence`, `evidence`, `line` |
| `edges[].kind` | one of `direct_fn`, `dynamic_method`, `callback`, `fn_ptr`, `macro` |
| `missing[]` | ≤100 coverage gaps, each a non-empty string ≤512 bytes |

Item rules (apply to `dynamic_facts[]` and `edges[]`):

- `subject` / `from` / `to` / `object`: symbols as `qual_path` strings (≤512 bytes); never a guessed path.
- `confidence`: number within `0..1` (required).
- `evidence`: `path:line` plus a short reason (≤512 bytes). Required for
  `dynamic_facts[]`; an `edges[]` entry without `evidence` is not evidence-backed
  — move it to `missing` instead of writing it as an edge.
- `detail` (≤2048 bytes) and `line` (positive 1-based integer) are optional.

`missing` holds what the review found absent or unreachable: a module or
directory without a document (`docs for web/src`), a relation that should be
in the baseline but could not be proven, a check the token could not perform.

Empty arrays are valid (a clean module has `edges: []` and `missing: []`).
Write the report with `write_review_report`; `path` is the task's `PATH:`
verbatim — the gateway derives the file from `module` and rejects a `path`
that differs. Without `PATH:` the gateway derives `review/<slug>.json` itself:
every `/` → `-`, a literal `-` doubled (`crates/cg-core` →
`review/crates-cg--core.json`, `crates/cg/core` → `review/crates-cg-core.json`);
any other character, a non-alphanumeric first char or more than 64 chars →
`u` + 16 hex chars (FNV-1a of the module name). No module is ever skipped.
