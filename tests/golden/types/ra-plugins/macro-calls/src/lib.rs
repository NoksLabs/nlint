pub fn first(v: &[u8]) -> Option<u8> {
    v.first().copied()
}

pub fn in_macros(v: &[u8], name: &str) {
    assert!(v.first().unwrap() > &0);
    println!("{}", first(v).unwrap());
    assert_eq!(v.iter().max().copied().unwrap(), 1);
    println!("{}", name.parse::<u8>().ok().unwrap());
    println!("{}", Some(name.len()).unwrap());
    println!("{}", Option::Some(1u8).unwrap());
}
