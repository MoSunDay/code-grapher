//! Fixture: dynamic-method receiver evidence and closures passed as call
//! arguments (direct, nested, referenced and parenthesised shapes).

fn helper() -> i32 {
    1
}

fn helper_two() -> i32 {
    2
}

fn other(f: impl Fn() -> i32) -> i32 {
    f()
}

fn run(f: impl Fn() -> i32) -> i32 {
    f()
}

fn direct_closure_callback() {
    run(|| helper());
}

fn reference_closure_callback() {
    run(&|| helper_two());
}

fn parenthesized_closure_callback() {
    run((|| helper()));
}

fn nested_closure_callback() {
    run(move || {
        let _ = other(|| helper());
        helper_two();
    });
}

fn repeated_closure_callback() {
    run(|| {
        helper();
        helper();
    });
}

fn identifier_argument() {
    run(helper);
}

fn reference_identifier_argument() {
    run(&helper);
}

fn call_expression_argument() {
    run(helper());
}

fn method_argument() {
    let value = helper();
    run(value.clone());
}

fn plain_call() {
    helper();
}

struct Service;

impl Service {
    fn handle(&self) -> i32 {
        self.compute()
    }

    fn compute(&self) -> i32 {
        1
    }

    fn with_callback(&self, f: impl Fn() -> i32) -> i32 {
        f()
    }
}

fn dynamic_method_receivers() {
    let service = Service;
    let value = helper();
    let _ = service.handle();
    let _ = value.clone();
    let _ = value.max(1).min(2);
    let _ = value.transform::<i32>();
    let _ = Vec::<i32>::new();
}

fn nested_item_closure_callback() {
    run(|| {
        fn local() -> i32 {
            helper()
        }
        local();
    });
}

fn method_call_closure_argument() {
    let service = Service;
    let _ = service.with_callback(|| helper());
}

fn mutable_reference_closure_callback() {
    run(&mut || helper_two());
}

fn method_only_closure_callback() {
    let value = helper();
    run(|| value.clone());
}

fn nested_wrapper_closure_callback() {
    run(&(|| helper()));
}

fn two_closures_same_callee() {
    run(|| helper());
    run(|| helper());
}
