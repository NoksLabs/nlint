//@ macros: holes=html
fn f() {
    let a = html! { <div class={cls.unwrap()}><p>{ name.to_string() }</p></div> };
    let b = html! { <p>{ a b }</p><i>{ ok() }</i> };
    let c = html! { <style>{ { color: red } x { inner() } }</style> };
    let d = html! { <p>no holes</p> };
    let e = html! { <ul>{ vec![1, 2] }</ul> };
}
