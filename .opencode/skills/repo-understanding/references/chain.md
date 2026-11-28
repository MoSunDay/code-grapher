# chain.json (schema `code-grapher/understanding/chain/1`)

Generated only by `ensure_module_chain`; never edit by hand.

- `stats`: `{files, symbols, edges}` of the module.
- `layers`: symbols grouped by nesting depth, innermost last.
- `entry_points`: public or externally-called symbols (≤10).
- `flows`: `{entry, steps[{symbol, file, kind}], depth}` call chains (≤50),
  ordered by depth then name.
- `external`: callees outside the module (≤20); `truncated` flags the caps.
