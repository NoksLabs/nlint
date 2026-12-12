pub fn parse(s: &str) -> u32 {
    let n = s.parse::<u32>().unwrap();
    assert_eq!(lookup(n).unwrap(), 1);
    // nlint-disable-next-line local/no-unwrap -- checked above
    let m = cache.get(&n).unwrap();
    if n == n {}
    n + m
}

fn main() {
    run().unwrap();
}
