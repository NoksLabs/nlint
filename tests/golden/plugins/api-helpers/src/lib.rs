fn main() {
    let v = Some(1).map(|x| x + 1).unwrap();
    std::mem::drop(v);
    (make())(2, 3);
    exec::spawn::<u8>(async {});
}
