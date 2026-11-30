//! Shared helpers for the callback parser test crates.

use cg_core::lang::Lang;
use cg_core::model::{EdgeKind, ParsedCall};
use cg_core::parser::{parse, ParsedFile};

pub const SRC: &str = include_str!("../fixtures/callbacks.rs");

pub fn parsed() -> ParsedFile {
    parse(Lang::Rust, SRC).expect("parse fixture")
}

pub fn calls<'a>(
    out: &'a ParsedFile,
    caller: &str,
    callee: &str,
    kind: EdgeKind,
) -> Vec<&'a ParsedCall> {
    out.calls
        .iter()
        .filter(|c| c.caller_qual == caller && c.callee_name == callee && c.kind == kind)
        .collect()
}

pub fn line_of(snippet: &str) -> i64 {
    SRC.lines()
        .position(|l| l.trim() == snippet)
        .unwrap_or_else(|| panic!("snippet not found: {snippet}")) as i64
        + 1
}
