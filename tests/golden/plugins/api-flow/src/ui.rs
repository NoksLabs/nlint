fn view() -> Element {
    let a = button().on_press(save).key("save");
    let b = button().label("Open").on_press(open);
    let c = Element::new().on_press(|_| {
        let inner = icon("x").on_press(close);
        inner
    });
    let list = vec![button().on_press(pick), button().on_press(pick).key(1)];
    let d = (button().label("x")).on_press(go).key(2);
    row().child(a).child(b).child(c).child(d).children(list)
}
