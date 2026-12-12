fn main() {
    let opt = Some(2u8);
    let f = |v: u8| v + 1;
    let _ = opt.map(f).unwrap();
    let _ = Option::map(opt, f).unwrap();
    let _ = Option::unwrap(Option::map(opt, f));
    // Not directly followed: no report.
    let _ = opt.map(f).filter(|v| *v > 0).unwrap();
    // Closures are arguments: the inner flow is checked on its own.
    let _ = opt.and_then(|v| Some(v).map(f).unwrap().checked_add(1));
    // nlint-disable-next-line nlint/flow-demo-map-unwrap -- directives apply to flow rules too
    let _ = opt.map(f).unwrap();
}
