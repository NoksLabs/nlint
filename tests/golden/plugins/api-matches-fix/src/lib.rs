fn f(o: Option<u8>, v: Vec<Option<u8>>) -> u8 {
    let a = o.unwrap_or(Default::default());
    let b = v
        .first()
        .copied()
        .flatten()
        .unwrap_or(
            Default::default(),
        );
    assert!(o.unwrap_or(Default::default()) == 0);
    a + b + o.unwrap_or(1)
}
