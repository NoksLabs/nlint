fn f(x: Option<u8>, w: Option<u8>) {
    let a = x.unwrap();
    assert!(x.unwrap() > a);
    println!("{}", vec![w.unwrap()].len());
    log::info!("{}", w.unwrap());
    info!("{}", w.unwrap());
    tracing::debug!("{}", w.unwrap());
    other::info!("{}", w.unwrap());
}
