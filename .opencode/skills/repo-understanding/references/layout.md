# Document tree rules

```
docs/<feature>/
├── index.md                 (≤10 entries)
├── overview.md  architecture.md  symbols.md  call-graph.md  glossary.md
└── modules/
    ├── index.md             (≤10 module entries; otherwise gNN/ groups)
    └── <module>/            (flat name, e.g. crates__cg-core)
        ├── index.md         (the module document)
        └── chain.json       (deterministic, from ensure_module_chain)
```

Violation codes: `bad_path`, `empty_file`, `too_many_lines`, `invalid_chain`,
`missing_index`, `too_many_objects`, `missing_required`.
