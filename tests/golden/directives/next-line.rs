fn main() {
    // nlint-disable-next-line nlint/dbg-macro -- debugging a flaky test
    let a = HIT(nlint/dbg-macro);
    // nlint-disable-next-line
    let b = HIT(nlint/todo-macro) + HIT(nlint/dbg-macro);
    // nlint-disable-next-line nlint/todo-macro
    let c = HIT(nlint/dbg-macro);
    // nlint-disable-next-line nlint/dbg-macro

    let d = HIT(nlint/dbg-macro);
}
