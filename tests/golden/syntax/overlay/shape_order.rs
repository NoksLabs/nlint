//@ macros: exprArgs=a::event logArgs=b::event json=c::event
fn f() {
    event!(a, b.c = 1);
    event!(target: "x", a.b = 1);
    event!({ "k": [1, null] });
    unknown!(target: "x", 1);
}
