pub fn f(o: Option<Option<u8>>, r: Result<u8, ()>) -> u8 {
    let a = o.unwrap().unwrap();
    let b = r.unwrap();
    a + b
}
