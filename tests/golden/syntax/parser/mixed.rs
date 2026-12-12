fn f() {
    let x = match y { Some(1 | 2) if z => 3, _ => 4 };
    let t: impl Fn(&str) -> Result<(), Box<dyn Error + Send>> = todo!();
    unsafe extern "C" { safe fn g(); }
    async move { x.await? };
}
