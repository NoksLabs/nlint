fn f() {
    let a = dbg!(a + b) * 2;
    dbg!(a + b);
    let s = dbg!("a,b");
    let t = dbg!(x.y(1, 2)[0]?).len();
    let v = dbg!(a, b);
    let x = dbg!(a,);
}
