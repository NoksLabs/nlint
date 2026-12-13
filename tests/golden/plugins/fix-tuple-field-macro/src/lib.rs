fn first<T: Copy>(t: (T, T)) -> T {
    let (a, _) = t;
    a
}

fn f(t: ((i32, i32), i32)) {
    let a = t.0.1;
    assert_eq!(t.0.1, 1);
    let v = vec![t.0.0.max(2)];
}
