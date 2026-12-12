fn f() {
    assert_eq!(a.len(), 3, "len was {}", a.len());
    assert!(x > 0 && y < 2);
    debug_assert_ne!(x, y);
    let v = vec![1, 2, 3];
    let w = vec![0u8; n * 2];
    let ok = matches!(x, Some(1 | 2) if y);
    println!("{name} {}", value, name = n);
    std::write!(f, "{}", x)?;
    dbg!(a.b(), c);
    unreachable!();
    assert_eq!(v, vec![a >> 1, b]);
    custom!(not, overlaid);
    assert!(this is not an expression);
    format!("{type}", type = 1);
}
