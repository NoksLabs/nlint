fn f(x: Option<u8>, y: Option<u8>) {
    log::info!(target: "db", "took {}", x.unwrap());
    tracing::debug!(?x, user.id = y.map(|v| v + 1).unwrap(), "sent");
    let v = json!({ "id": x.unwrap(), "tags": [y.unwrap(), null] });
    let _: () = msg_send![view, setFrame: x.unwrap(), display: true];
    let page = html! { <p>{ x.unwrap() }</p> };
    defer! { let g = y.unwrap(); drop(g) }
    let n = vec![json!({ "a": y.unwrap() })];
    other!(target: "db", x.unwrap());
}
thread_local! {
    static A: u8 = make().unwrap();
}
