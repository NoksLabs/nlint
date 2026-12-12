fn main() {
    let größe = Some("ü");
    let a = größe.expect("naïve");
    let b = größe.expect("b");
}
