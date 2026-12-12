// nlint-disable nlint/dbg-macro, nlint/todo-macro
fn a() { HIT(nlint/dbg-macro); }
// nlint-enable nlint/dbg-macro
fn b() { HIT(nlint/dbg-macro); HIT(nlint/todo-macro); }
// nlint-enable
fn c() { HIT(nlint/todo-macro); }
// nlint-disable
fn d() { HIT(nlint/unwrap-used); }
// nlint-enable nlint/unwrap-used
fn e() { HIT(nlint/unwrap-used); }
// nlint-enable
// nlint-enable
// nlint-disable nlint/todo-macro
fn f() {}
