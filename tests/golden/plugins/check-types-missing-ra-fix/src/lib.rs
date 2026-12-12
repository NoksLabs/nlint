pub fn opt(v: &[u8]) -> u8 {
    let first = v.first().copied();
    // nlint-disable-next-line unwrap/option-unwrap -- checked above
    first.unwrap()
}

pub fn res(s: &str) -> u32 {
    // nlint-disable-next-line
    let n: Result<u32, std::num::ParseIntError> = s.parse();
    n.unwrap() // nlint-disable-line unwrap/option-unwrap, unwrap/any-unwrap
}
