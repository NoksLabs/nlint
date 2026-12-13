pub fn typed(opt: Option<u8>, f: F) -> u8 {
    opt.map(f).unwrap()
}
