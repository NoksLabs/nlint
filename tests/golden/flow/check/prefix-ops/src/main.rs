// `&` on an input is looked through, so these chains are one flow each.
fn main() {
    let opt = Some(1);
    let f = |v: i32| v + 1;
    let _ = Option::unwrap(&Option::map(opt, f));
    let _ = (&opt.map(f)).unwrap();
}
