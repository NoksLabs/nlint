fn f(o: Option<u8>) {
    let a = o.unwrap_or(Default::default());
    assert!(o.unwrap_or(Default::default()) == 0);
}
