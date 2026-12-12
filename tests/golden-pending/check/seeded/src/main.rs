fn main() {
    let v: Option<i32> = Some(1);
    let a = v.unwrap();
    let b = dbg!(a + 1);
    // nlint-disable-next-line nlint/dbg-macro -- kept on purpose
    let c = dbg!(b);
    // nlint-disable-next-line nlint/todo-macro
    let d = c;
    if d > 3 {
        todo!("later")
    }
    unimplemented!()
}
