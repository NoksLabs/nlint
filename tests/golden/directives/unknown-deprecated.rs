fn main() {
    // nlint-disable-next-line nlint/dbg-macr, nlint/dbg-macro
    let a = HIT(nlint/dbg-macro);
    // nlint-disable-next-line nlint/unimplemented-macro
    let b = HIT(nlint/todo-macro);
    // nlint-disable-next-line made-up -- only unknown names: not reported as unused
    let c = 1;
}
