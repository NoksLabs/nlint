// None of these are steps; where they hold a value they are subjects.
fn never(x: S) {
    // Zero-argument free and path calls have no subject.
    now();
    Vec::new();
    // Constructors (upper-case names) are not steps.
    Some(x);
    Ok::<_, ()>(x);
    Wrapper(x);
    Shape::Circle(x);
    // Macro calls, field accesses, indexing and curried calls are not steps.
    vec![x].len();
    x.field.get();
    x.items[0].get();
    make()(x);
    // Closures are arguments, not steps.
    (|v: S| v)(x);
    // Arguments of macros are not looked into (main tree only).
    println!("{}", x.a().b());
}
