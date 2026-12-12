fn f(x: Option<u8>, y: Option<u8>) {
    assert!(x.unwrap() > 0);
    println!("{}", y.map(|v| v + 1).unwrap());
    let _ = vec![dbg!(x)];
    log::info!("{}", y.unwrap());
    tracing::debug!("{}", y.unwrap());
}
