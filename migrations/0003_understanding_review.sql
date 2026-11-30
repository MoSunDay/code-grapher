-- Understanding pipeline persistence: call-site lines, AST baselines,
-- module reviews and dynamic (non-AST) facts.
ALTER TABLE call_edges ADD COLUMN line INTEGER;

-- Graph snapshot an understanding run was reviewed against (one per repo).
CREATE TABLE IF NOT EXISTS repo_ast_baselines (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    repo_id INTEGER NOT NULL UNIQUE REFERENCES repositories(id) ON DELETE CASCADE,
    index_run_id INTEGER NOT NULL,
    fingerprint TEXT NOT NULL,
    baseline_json TEXT NOT NULL,
    module_count INTEGER NOT NULL DEFAULT 0,
    symbol_count INTEGER NOT NULL DEFAULT 0,
    edge_count INTEGER NOT NULL DEFAULT 0,
    built_at TEXT NOT NULL DEFAULT (datetime('now'))
);

-- Latest review of one repository (one per repo, keyed by repo_id).
CREATE TABLE IF NOT EXISTS repo_reviews (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    repo_id INTEGER NOT NULL UNIQUE REFERENCES repositories(id) ON DELETE CASCADE,
    session TEXT NOT NULL,
    modules_reviewed INTEGER NOT NULL DEFAULT 0,
    confirmed INTEGER NOT NULL DEFAULT 0,
    incorrect INTEGER NOT NULL DEFAULT 0,
    unverified INTEGER NOT NULL DEFAULT 0,
    dynamic_facts INTEGER NOT NULL DEFAULT 0,
    edges_added INTEGER NOT NULL DEFAULT 0,
    report_json TEXT NOT NULL,
    created_at TEXT NOT NULL DEFAULT (datetime('now'))
);

-- Dynamic facts extracted by the review (replaced wholesale per repo+source).
CREATE TABLE IF NOT EXISTS repo_dynamic_facts (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    repo_id INTEGER NOT NULL REFERENCES repositories(id) ON DELETE CASCADE,
    source TEXT NOT NULL,
    kind TEXT NOT NULL,
    subject TEXT NOT NULL,
    object TEXT NOT NULL,
    detail TEXT,
    confidence REAL NOT NULL DEFAULT 1.0,
    evidence TEXT,
    module TEXT,
    created_at TEXT NOT NULL DEFAULT (datetime('now'))
);

CREATE INDEX IF NOT EXISTS idx_dynamic_facts_repo_source ON repo_dynamic_facts(repo_id, source);
CREATE INDEX IF NOT EXISTS idx_edges_repo_source ON call_edges(repo_id, source);
