/// nlint-disable-next-line nlint/dbg-macro
//! nlint-disable-file
/** nlint-disable-file */
/*! nlint-disable-file */
// nlint-disablefoo
// nlint-disable-next-lines nlint/dbg-macro
// prefix nlint-disable-file
fn main() {
    let s = "// nlint-disable-file";
    let r = r#"/* nlint-disable-file */"#;
    let c = '"'; // nlint-disable-line nlint/dbg-macro
    let x = HIT(nlint/dbg-macro);
}
//// nlint-disable-next-line nlint/todo-macro
fn f() { HIT(nlint/todo-macro); }
/*** nlint-disable-next-line */
fn g() { HIT(nlint/todo-macro); }
