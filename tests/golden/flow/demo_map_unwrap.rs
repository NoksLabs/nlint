// The flows the demo rule `nlint/flow-demo-map-unwrap` fires on: a step named `map`
// directly followed by a step named `unwrap`, in every spelling.
fn demo(opt: Option<u8>, f: fn(u8) -> u8) {
    let _ = opt.map(f).unwrap();
    let _ = Option::map(opt, f).unwrap();
    let _ = unwrap(map(opt, f));
    // Not directly followed: no match.
    let _ = opt.map(f).filter(|v| *v > 0).unwrap();
}
