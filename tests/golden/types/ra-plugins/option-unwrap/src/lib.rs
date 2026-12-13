pub fn opt(v: &[u8]) -> u8 {
    let first = v.first().copied();
    first.unwrap()
}

pub fn res(s: &str) -> u32 {
    let n: Result<u32, std::num::ParseIntError> = s.parse();
    n.unwrap()
}

pub fn chain(v: &[i32]) -> i32 {
    v.iter().max().copied().unwrap()
}

// Inside macro arguments: the receiver's type comes from a position hover on the variable.
pub fn in_macros(v: &[u8]) {
    let first = v.first().copied();
    assert!(first.unwrap() > 0);
    println!("{}", first.unwrap());
    let all = vec![first.unwrap()];
    let n: Result<u8, ()> = Ok(1);
    assert_eq!(n.unwrap(), all[0]);
}
