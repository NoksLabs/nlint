fn main() {
    let a = HIT(nlint/dbg-macro); // nlint-disable-line nlint/dbg-macro
    let b = HIT(nlint/todo-macro); /* nlint-disable-line */
    let c = HIT(nlint/todo-macro); // nlint-disable-line nlint/dbg-macro
    let d = 1; // nlint-disable-line
    let e = /* nlint-disable-line */ 2;
}
