pub fn first(v: Option<u32>) -> u32 {
    // nlint-disable-next-line typed/call
    let a = v.expect("one");
    make(a)
}

pub fn make(n: u32) -> u32 {
    n + 1
}
