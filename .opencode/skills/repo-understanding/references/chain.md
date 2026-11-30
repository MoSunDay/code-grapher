# chain.json (schema `code-grapher/understanding/chain/1`)

Generated only by `ensure_module_chain` (the orchestrator's `complete` stage
regenerates it for every reviewed module); never edit by hand. The same indexed
module always yields the same bytes. Top-level keys, in order: `schema`,
`module`, `stats`, `layers`, `entry_points`, `flows`, `external`, `truncated`.

- `module`: the module name as derived from the indexed file paths
  (e.g. `crates/cg-core`).
- `stats`: pre-aggregation counts of the module, `{files, loc, symbols, edges,
  entry_points, external_calls}` — `edges` = raw call edges whose caller is a
  module symbol (before flows are aggregated), `entry_points` = length of the
  capped `entry_points` array (≤10), `external_calls` = distinct external
  callees before the cap of 20.
- `layers`: the sub-directories directly below the module root (first path
  segment after the module prefix; a file sitting in the root is its own
  segment), alphabetically by name, at most 8 (MAX_LAYERS); each entry is
  `{name, files, loc, symbols}`.
- `entry_points`: functions/methods that are public or named `main` / `new` /
  `default` / `run`, sorted by file, line, `qual_path`, at most 10
  (MAX_ENTRIES); each entry is `{name, qual_path, file, line, kind}` — `file`
  is the repository-relative path (empty when unknown), `line` the start line,
  `kind` ∈ `function` | `method`.
- `flows`: raw edges whose caller is a module symbol, aggregated per
  `(from, to, kind)`; each flow is `{from, to, kind, count, sources}`:
  - `from`: the caller `qual_path`.
  - `to`: the callee `qual_path` when the callee is a symbol of the same
    module, otherwise `(external) <callee_name>` (other modules of the
    repository and unresolved edges alike).
  - `kind` ∈ `direct_fn` | `dynamic_method` | `callback` | `fn_ptr` | `macro`.
  - `count`: number of raw edges aggregated into this flow.
  - `sources`: edges per `EdgeSource` — keys `ast` / `llm` / `review` (sorted,
    a source with zero edges is omitted), values summing to `count`. Tells a
    reviewer which part of the flow is machine-made and which was asserted by
    the LLM or by a review.
  - Order: `count` descending, then `from`, then `to` (both ascending); at most
    50 flows (MAX_FLOWS) are kept.
- `external`: distinct callee names outside the module (or unresolved),
  sorted, at most 20 (MAX_EXTERNAL).
- `truncated`: true when any bound was hit — more symbols than kept entry
  points, more raw edges than kept flows (aggregation alone can trigger this),
  more than 20 external callees, or more than 8 layers.
