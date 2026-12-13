pub fn map_or(opt: Option<u8>, other: Option<u8>, x: u8, v: Vec<u8>, f: F, p: P) {
    let _ = opt.map(f).unwrap_or(0);
    let _ = Option::map(opt, f).unwrap_or(0);
    let _ = Option::unwrap_or(Option::map(opt, f), 0);
    let _ = Option::map(-x, f).unwrap_or(0);
    let _ = (opt.or(other)).map(f).unwrap_or(0);
    let _ = Option::map(opt.or(other), f).unwrap_or(0).pow(2);
    let _ = vec![opt.map(f).unwrap_or(1)];
    let _ = (v.clone()).len();
    let _ = Vec::len(&v.clone());
    let _ = opt.map(f).filter(p).unwrap_or(0);
    let _ = x.bad();
}
