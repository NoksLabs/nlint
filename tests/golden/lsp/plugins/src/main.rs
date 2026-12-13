fn main() {
    // nlint-disable-next-line text/typed
    let a = Some(1).expect("é");
    let b = Some(2).unwrap();
    dbg!(a + b);
}
