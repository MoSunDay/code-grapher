//! Dynamic-method receiver evidence and direct closure callback edges
//! (fixture: fixtures/callbacks.rs).

mod callbacks_common;

use callbacks_common::{calls, line_of, parsed};
use cg_core::lang::Lang;
use cg_core::model::{EdgeKind, SymbolKind};
use cg_core::parser::parse;

#[test]
fn dynamic_method_calls_carry_receiver_evidence() {
    let out = parsed();

    let clone = calls(
        &out,
        "dynamic_method_receivers",
        "clone",
        EdgeKind::DynamicMethod,
    );
    assert_eq!(clone.len(), 1);
    let clone = clone[0];
    assert_eq!(clone.evidence.as_deref(), Some("receiver: value"));
    assert_eq!(clone.kind, EdgeKind::DynamicMethod);
    assert_eq!(clone.line, line_of("let _ = value.clone();"));

    // chained calls: each dynamic call keeps its own receiver text
    let max = calls(
        &out,
        "dynamic_method_receivers",
        "max",
        EdgeKind::DynamicMethod,
    );
    let min = calls(
        &out,
        "dynamic_method_receivers",
        "min",
        EdgeKind::DynamicMethod,
    );
    assert_eq!(max[0].evidence.as_deref(), Some("receiver: value"));
    assert_eq!(min[0].evidence.as_deref(), Some("receiver: value.max(1)"));

    // generic method call shape keeps the receiver evidence too
    let transform = calls(
        &out,
        "dynamic_method_receivers",
        "transform",
        EdgeKind::DynamicMethod,
    );
    assert_eq!(transform.len(), 1);
    assert_eq!(transform[0].evidence.as_deref(), Some("receiver: value"));

    // `self` receiver
    let compute = calls(&out, "Service::handle", "compute", EdgeKind::DynamicMethod);
    assert_eq!(compute.len(), 1);
    assert_eq!(compute[0].evidence.as_deref(), Some("receiver: self"));

    // statically named calls stay evidence-free
    let helper = calls(
        &out,
        "dynamic_method_receivers",
        "helper",
        EdgeKind::DirectFn,
    );
    assert_eq!(helper.len(), 1);
    assert_eq!(helper[0].evidence, None);
    let new = calls(
        &out,
        "dynamic_method_receivers",
        "Vec::<i32>::new",
        EdgeKind::DirectFn,
    );
    assert_eq!(new.len(), 1);
    assert_eq!(new[0].evidence, None);
}

#[test]
fn receiver_evidence_is_capped() {
    let long_receiver = "a".repeat(200);
    let src = format!("fn f() {{ {long_receiver}.clone(); }}");
    let out = parse(Lang::Rust, &src).expect("parse");
    let call = out
        .calls
        .iter()
        .find(|c| c.kind == EdgeKind::DynamicMethod)
        .expect("dynamic method call");
    let evidence = call.evidence.as_deref().expect("receiver evidence");
    assert!(evidence.starts_with("receiver: "));
    assert!(evidence.ends_with("..."));
    assert!(evidence.chars().count() <= 160, "{evidence}");
}

#[test]
fn direct_closure_callback_edge_is_added() {
    let out = parsed();

    let callbacks = calls(
        &out,
        "direct_closure_callback",
        "helper",
        EdgeKind::Callback,
    );
    assert_eq!(callbacks.len(), 1, "one callback edge per outer/callee");
    let cb = callbacks[0];
    assert_eq!(
        cb.evidence.as_deref(),
        Some("closure passed as call argument; calls helper")
    );
    assert_eq!(cb.confidence, 0.65);
    assert_eq!(cb.line, line_of("run(|| helper());"));
    assert_eq!(cb.source, cg_core::model::EdgeSource::Ast);

    // existing direct edge attributed to the closure symbol is retained
    let closure = out
        .symbols
        .iter()
        .find(|s| {
            s.kind == SymbolKind::Closure
                && s.parent_qual.as_deref() == Some("direct_closure_callback")
        })
        .expect("closure symbol");
    assert_eq!(
        calls(&out, &closure.qual_path, "helper", EdgeKind::DirectFn).len(),
        1
    );

    // the outer call itself stays a direct edge, not a callback edge
    assert_eq!(
        calls(&out, "direct_closure_callback", "run", EdgeKind::DirectFn).len(),
        1
    );
    assert!(calls(&out, "direct_closure_callback", "run", EdgeKind::Callback).is_empty());
}

#[test]
fn closure_arguments_of_method_calls_and_mutable_references_work() {
    let out = parsed();

    let method_call = calls(
        &out,
        "method_call_closure_argument",
        "helper",
        EdgeKind::Callback,
    );
    assert_eq!(method_call.len(), 1);
    assert_eq!(
        method_call[0].evidence.as_deref(),
        Some("closure passed as call argument; calls helper")
    );

    let mutable = calls(
        &out,
        "mutable_reference_closure_callback",
        "helper_two",
        EdgeKind::Callback,
    );
    assert_eq!(mutable.len(), 1);
}

#[test]
fn referenced_and_parenthesized_closures_are_handled() {
    let out = parsed();
    let referenced = calls(
        &out,
        "reference_closure_callback",
        "helper_two",
        EdgeKind::Callback,
    );
    assert_eq!(referenced.len(), 1);
    assert_eq!(
        referenced[0].evidence.as_deref(),
        Some("closure passed as call argument; calls helper_two")
    );

    let parenthesized = calls(
        &out,
        "parenthesized_closure_callback",
        "helper",
        EdgeKind::Callback,
    );
    assert_eq!(parenthesized.len(), 1);

    let nested_wrapper = calls(
        &out,
        "nested_wrapper_closure_callback",
        "helper",
        EdgeKind::Callback,
    );
    assert_eq!(nested_wrapper.len(), 1);
}

#[test]
fn ordinary_argument_identifiers_are_unchanged() {
    let out = parsed();

    // bare identifier argument: existing callback edge, no closure scan
    let ident = calls(&out, "identifier_argument", "helper", EdgeKind::Callback);
    assert_eq!(ident.len(), 1);
    assert_eq!(
        ident[0].evidence.as_deref(),
        Some("identifier passed as call argument")
    );
    assert_eq!(ident[0].confidence, 0.4);

    // &identifier argument: existing callback edge
    let reference = calls(
        &out,
        "reference_identifier_argument",
        "helper",
        EdgeKind::Callback,
    );
    assert_eq!(reference.len(), 1);
    assert_eq!(
        reference[0].evidence.as_deref(),
        Some("identifier passed as call argument")
    );

    // call-expression argument: no callback edge, only the direct edge
    assert!(calls(
        &out,
        "call_expression_argument",
        "helper",
        EdgeKind::Callback
    )
    .is_empty());
    assert_eq!(
        calls(
            &out,
            "call_expression_argument",
            "helper",
            EdgeKind::DirectFn
        )
        .len(),
        1
    );

    // method-call argument: dynamic method edge only, never a callback edge
    assert!(calls(&out, "method_argument", "clone", EdgeKind::Callback).is_empty());
    assert!(calls(&out, "method_argument", "value", EdgeKind::Callback).is_empty());
    assert_eq!(
        calls(&out, "method_argument", "clone", EdgeKind::DynamicMethod).len(),
        1
    );

    // plain call without closure arguments gains nothing
    assert!(calls(&out, "plain_call", "helper", EdgeKind::Callback).is_empty());
    assert_eq!(
        calls(&out, "plain_call", "helper", EdgeKind::DirectFn).len(),
        1
    );
}

#[test]
fn symbol_construction_and_preorder_are_preserved() {
    let out = parsed();
    assert_eq!(
        out.symbols
            .iter()
            .filter(|s| s.kind == SymbolKind::Closure)
            .count(),
        13,
        "direct, reference, mutable-reference, parenthesized, nested x2, repeated, nested-item, method-call, method-only, nested-wrapper, two-closures x2"
    );
    let closure_after = |parent: &str| {
        let parent_pos = out.symbols.iter().position(|s| s.name == parent).unwrap();
        let closure_pos = out
            .symbols
            .iter()
            .position(|s| s.kind == SymbolKind::Closure && s.parent_qual.as_deref() == Some(parent))
            .unwrap();
        assert!(
            parent_pos < closure_pos,
            "{parent} must precede its closure"
        );
    };
    closure_after("direct_closure_callback");
    closure_after("nested_closure_callback");
}
