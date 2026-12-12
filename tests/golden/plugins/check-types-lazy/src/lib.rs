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
