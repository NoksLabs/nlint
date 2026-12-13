fn f(o: Option<u8>) {
    let a = o.unwrap_or(Default::default());
    let b = o
        .unwrap_or(
            Default::default(),
        );
    assert!(o.unwrap_or(Default::default()) == 0);
    let c = vec![vec![o.unwrap_or(Default::default())]];
    other!(o.unwrap_or(Default::default()));
    log::info!(target: "db", "{}", o.unwrap_or(Default::default()));
    let j = json!({ "id": o.unwrap_or(Default::default()) });
    let page = html! { <p>{ o.unwrap_or(Default::default()) }</p> };
    o.unwrap_or(Default::default());
    let d = o.unwrap_or(0);
    foo(1);
    foo(1, 2, three);
    bar(1, 2);
    my_macro!(x, 1);
    my_macro!(x);
}
