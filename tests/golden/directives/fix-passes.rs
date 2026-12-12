// Adjacent whole-line removals touch, so they need more than one fix pass.
// nlint-disable-next-line nlint/dbg-macro
// nlint-disable-next-line nlint/todo-macro
// nlint-disable-next-line nlint/unwrap-used
fn main() {
    let a = 1; // nlint-disable-line nlint/dbg-macro -- trailing comments lose their leading space
    /* nlint-disable-next-line */ let b = 2;
    // nlint-disable-next-line nlint/dbg-macro, nlint/todo-macro, nlint/unwrap-used
    let c = HIT(nlint/todo-macro);
}
