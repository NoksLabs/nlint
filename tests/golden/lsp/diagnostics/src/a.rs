fn main() {
    let v = Some(1).unwrap();
    let w = Some(2).expect("two");
    assert!(Some(3).expect("three") > 0);
    // nlint-disable-next-line nlint/todo-macro
    let x = 1;
    dbg!(v + w + x);
}
