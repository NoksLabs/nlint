// The turbofish of a method or function name is shown as `types`.
fn shown(it: I, s: &str, f: F, x: u8) {
    it.collect::<Vec<u8>>();
    s.parse::<u32>()?.pow(2);
    Iterator::map::<u8, _>(it, f).sum::<u8>();
    size_of_val::<u8>(x);
}

// Type arguments of the qualifier belong to the type, not the step.
fn not_shown(v: Vec<u8>, it: I) {
    Vec::<u8>::len(&v);
    it.count();
}
