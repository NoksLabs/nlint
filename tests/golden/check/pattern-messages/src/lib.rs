pub fn run() {
    let w = Wrapper::new(1, "two");
    let e = Wrapper::new();
    log(Level::Info, "ready", w);
    say("$B", 1);
}
