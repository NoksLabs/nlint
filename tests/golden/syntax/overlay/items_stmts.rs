//@ macros: items=declare stmts=defer
thread_local! {
    /// Docs.
    static A: Cell<u32> = const { Cell::new(0) };
    pub static B: RefCell<Vec<u8>> = RefCell::new(make().unwrap());
}
thread_local!(static C: u8 = 1;);
thread_local!(static D: u8 = 1);
declare! { struct S; fn g() {} }
fn f() {
    defer! { let g = lock.lock().unwrap(); drop(g) }
    defer!(cleanup());
    defer! {}
}
