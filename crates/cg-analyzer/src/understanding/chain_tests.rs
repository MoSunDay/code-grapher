use super::*;

fn symbol(id: i64, qual: &str, file: Option<&str>) -> SymbolRow {
    SymbolRow {
        id,
        repo_id: 1,
        file_id: id,
        kind: SymbolKind::Function,
        name: qual.rsplit(':').next().unwrap_or(qual).to_string(),
        qual_path: qual.to_string(),
        start_line: 1,
        end_line: 2,
        parent_id: None,
        is_pub: true,
        file_path: file.map(str::to_string),
    }
}

fn file(id: i64, path: &str) -> FileRow {
    FileRow {
        id,
        repo_id: 1,
        path: path.to_string(),
        lang: Some("rust".into()),
        hash: None,
        mtime: 1,
        loc: 10,
        parsed_at: None,
        symbol_count: 1,
    }
}

fn edge(id: i64, caller: i64, callee: Option<i64>, name: &str, source: EdgeSource) -> EdgeRow {
    EdgeRow {
        id,
        repo_id: 1,
        caller_id: caller,
        callee_id: callee,
        callee_name: name.to_string(),
        kind: EdgeKind::DirectFn,
        source,
        confidence: 1.0,
        evidence: None,
        task_id: None,
        line: Some(id),
    }
}

fn facts() -> RepoFacts {
    RepoFacts {
        files: vec![
            file(1, "crates/a/src/lib.rs"),
            file(2, "crates/b/src/lib.rs"),
        ],
        symbols: vec![
            symbol(10, "a::run", Some("crates/a/src/lib.rs")),
            symbol(11, "a::step", Some("crates/a/src/lib.rs")),
            symbol(20, "b::run", Some("crates/b/src/lib.rs")),
            symbol(30, "orphan", None),
        ],
        edges: vec![
            edge(1, 10, Some(11), "step", EdgeSource::Ast),
            edge(2, 10, Some(11), "step", EdgeSource::Llm),
            edge(3, 10, Some(20), "run", EdgeSource::Review),
            edge(4, 20, None, "missing", EdgeSource::Ast),
            edge(5, 30, None, "lost", EdgeSource::Ast),
        ],
    }
}

#[test]
fn module_facts_selects_one_module_only() {
    let f = module_facts("crates/a", &facts());
    assert_eq!(f.module, "crates/a");
    assert_eq!(f.files.len(), 1);
    assert_eq!(f.files[0].path, "crates/a/src/lib.rs");
    assert_eq!(f.symbols.len(), 2);
    // edges 4 (caller in b) and 5 (caller without a file) are dropped
    assert_eq!(f.edges.iter().map(|e| e.id).collect::<Vec<_>>(), [1, 2, 3]);
    assert!(module_facts("nope", &facts()).files.is_empty());
}

#[test]
fn flows_count_edges_per_source() {
    let chain = build(&module_facts("crates/a", &facts()));
    assert_eq!(chain.stats.edges, 3);
    let by_key: BTreeMap<(&str, &str), &ChainFlow> = chain
        .flows
        .iter()
        .map(|f| ((f.from.as_str(), f.to.as_str()), f))
        .collect();
    let step = by_key[&("a::run", "a::step")];
    assert_eq!(step.count, 2);
    assert_eq!(
        step.sources,
        BTreeMap::from([("ast".to_string(), 1), ("llm".to_string(), 1)])
    );
    // callees outside the module are listed as external, still with sources
    let cross = by_key[&("a::run", "(external) run")];
    assert_eq!(cross.sources, BTreeMap::from([("review".to_string(), 1)]));
    assert_eq!(chain.flows.len(), 2);
    // counts are preserved and every flow's sources sum to its count
    for f in &chain.flows {
        assert_eq!(f.sources.values().sum::<i64>(), f.count);
    }
    let json = serde_json::to_value(&chain).unwrap();
    assert_eq!(json["flows"][0]["sources"]["ast"], 1);
}

#[test]
fn dynamic_edges_are_non_ast_or_non_direct() {
    let mut e = edge(1, 10, Some(11), "step", EdgeSource::Ast);
    assert!(!is_dynamic(&e));
    e.kind = EdgeKind::Callback;
    assert!(is_dynamic(&e));
    e.kind = EdgeKind::DirectFn;
    e.source = EdgeSource::Llm;
    assert!(is_dynamic(&e));
}

#[test]
fn module_facts_are_deterministic() {
    let a = module_facts("crates/a", &facts());
    let b = module_facts("crates/a", &facts());
    assert_eq!(to_json(&build(&a)).unwrap(), to_json(&build(&b)).unwrap());
}
