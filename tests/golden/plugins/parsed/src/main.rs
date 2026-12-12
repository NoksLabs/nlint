fn main() {
    let größe = Some("ü");
    let a = größe.expect("naïve");
    // nlint-disable-next-line local/clone-type -- checked by hand
    let b = größe.expect("b");
}
