//@ macros: message=objc2::msg_send
fn f() {
    let n: usize = msg_send![obj, count];
    let _: () = msg_send![&*view, setFrame: rect.unwrap(), display: true];
    let s = msg_send![super(this), init];
    let old = msg_send![obj, setA: 1 b: x.get()];
    let _: () = msg_send![obj, setValue: _, forKey: key];
    let _: () = msg_send![obj, type: 1, move: 2];
}
