// Arguments of std macros are parsed, so their flows are shown with real spans.
fn std_macros(opt: Option<u8>, x: S, f: F) {
    assert!(opt.map(f).unwrap() > 0);
    let _ = vec![x.a().b(), x.c()];
    println!("{}", x.a().b());
}

// Macros outside the std list are seen by rules only when `macros.exprArgs` names them.
fn other_macros(x: S) {
    log::info!("{}", x.a().b());
    my_macro!(x.a().b());
}
