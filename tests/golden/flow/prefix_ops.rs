// `&`, `&mut`, `&raw` and `*` on an input are looked through: one flow each.
fn through(v: Vec<u8>, m: Mutex<i32>) {
    Vec::len(&v.clone());
    consume(&mut v.iter().rev()).count();
    (*m.lock().unwrap()).pow(2);
    (&v.first()).is_some();
    Vec::len(&v);
    Vec::len(&&**v);
    Vec::len(&(v.clone()));
    f(&raw const v.x()).g();
}

// `-`, `!` and casts compute a new value: two flows each.
fn stops(a: i32, v: Vec<u8>) {
    (-a.pow(2)).abs();
    (!v.is_empty()).then(|| 1);
    (a.pow(2) as i64).abs();
}
