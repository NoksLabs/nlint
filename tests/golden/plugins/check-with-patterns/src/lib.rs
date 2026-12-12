fn f(v: Option<u8>) -> u8 {
    let n = v.map(|x| x + 1).unwrap();
    assert_eq!(v.unwrap(), n);
    n
}
