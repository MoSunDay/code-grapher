//! Closure-body scanning semantics: nested closures, dedupe, caps and
//! expressions that must not produce callback edges.

mod callbacks_common;

use callbacks_common::{calls, line_of, parsed};
use cg_core::lang::Lang;
use cg_core::model::{EdgeKind, SymbolKind};
use cg_core::parser::parse;

#[test]
fn nested_closure_bodies_contribute_callback_edges() {
    let out = parsed();
    let caller = "nested_closure_callback";

    for callee in ["other", "helper", "helper_two"] {
        let callbacks = calls(&out, caller, callee, EdgeKind::Callback);
        assert_eq!(callbacks.len(), 1, "outer -> {callee}");
        assert_eq!(
            callbacks[0].evidence.as_deref(),
            Some(format!("closure passed as call argument; calls {callee}").as_str())
        );
    }

    assert_eq!(
        calls(&out, caller, "helper", EdgeKind::Callback)[0].line,
        line_of("let _ = other(|| helper());"),
        "callback line points at the nested call site"
    );

    // the closure that directly wraps `other(|| helper())` also gets a
    // callback edge for the nested closure argument
    let run_closure = out
        .symbols
        .iter()
        .find(|s| s.kind == SymbolKind::Closure && s.parent_qual.as_deref() == Some(caller))
        .expect("run closure symbol");
    assert_eq!(
        calls(&out, &run_closure.qual_path, "helper", EdgeKind::Callback).len(),
        1
    );

    // direct closure edges are untouched
    assert_eq!(
        calls(&out, &run_closure.qual_path, "other", EdgeKind::DirectFn).len(),
        1
    );
    assert_eq!(
        calls(
            &out,
            &run_closure.qual_path,
            "helper_two",
            EdgeKind::DirectFn
        )
        .len(),
        1
    );
}

#[test]
fn repeated_calls_inside_closure_do_not_duplicate_callback_edges() {
    let out = parsed();
    let callbacks = calls(
        &out,
        "repeated_closure_callback",
        "helper",
        EdgeKind::Callback,
    );
    assert_eq!(
        callbacks.len(),
        1,
        "callback edge deduplicated per outer/callee"
    );

    // direct edges keep both call sites (existing behaviour)
    let closure = out
        .symbols
        .iter()
        .find(|s| {
            s.kind == SymbolKind::Closure
                && s.parent_qual.as_deref() == Some("repeated_closure_callback")
        })
        .expect("closure symbol");
    assert_eq!(
        calls(&out, &closure.qual_path, "helper", EdgeKind::DirectFn).len(),
        2
    );
}

#[test]
fn callback_edges_are_deduplicated_across_call_sites() {
    let out = parsed();
    assert_eq!(
        calls(
            &out,
            "two_closures_same_callee",
            "helper",
            EdgeKind::Callback
        )
        .len(),
        1,
        "one callback edge per outer/callee, even across separate calls"
    );
}

#[test]
fn nested_item_bodies_are_not_treated_as_closure_calls() {
    let out = parsed();
    let caller = "nested_item_closure_callback";
    assert_eq!(
        calls(&out, caller, "local", EdgeKind::Callback).len(),
        1,
        "the closure itself calls local"
    );
    assert!(
        calls(&out, caller, "helper", EdgeKind::Callback).is_empty(),
        "helper only runs inside local's body"
    );
}

#[test]
fn method_only_closure_bodies_invent_no_callback_edges() {
    let out = parsed();
    let caller = "method_only_closure_callback";
    assert!(calls(&out, caller, "clone", EdgeKind::Callback).is_empty());
    assert!(calls(&out, caller, "value", EdgeKind::Callback).is_empty());

    let closure = out
        .symbols
        .iter()
        .find(|s| s.kind == SymbolKind::Closure && s.parent_qual.as_deref() == Some(caller))
        .expect("closure symbol");
    assert_eq!(
        calls(&out, &closure.qual_path, "clone", EdgeKind::DynamicMethod).len(),
        1,
        "the method call stays a dynamic edge from the closure"
    );
}

#[test]
fn closure_callback_callees_are_capped() {
    let mut src = String::from("fn outer() { run(|| {\n");
    for i in 0..12 {
        src.push_str(&format!("    func{i}();\n"));
    }
    src.push_str("}); }\n");
    let out = parse(Lang::Rust, &src).expect("parse");
    let count = out
        .calls
        .iter()
        .filter(|c| c.caller_qual == "outer" && c.kind == EdgeKind::Callback)
        .count();
    assert_eq!(count, 8, "callback evidence stays bounded");
    // the direct closure edges are not capped (existing walk behaviour)
    let closure = out
        .symbols
        .iter()
        .find(|s| s.kind == SymbolKind::Closure && s.parent_qual.as_deref() == Some("outer"))
        .expect("closure symbol");
    let direct = out
        .calls
        .iter()
        .filter(|c| c.caller_qual == closure.qual_path && c.kind == EdgeKind::DirectFn)
        .count();
    assert_eq!(direct, 12);
}

#[test]
fn empty_closure_bodies_produce_no_callback_edges() {
    let src = "fn outer() { run(|| {}); }";
    let out = parse(Lang::Rust, src).expect("parse");
    assert!(
        out.calls
            .iter()
            .filter(|c| c.caller_qual == "outer" && c.kind == EdgeKind::Callback)
            .count()
            == 0
    );
}
