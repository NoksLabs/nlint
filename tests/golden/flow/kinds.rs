// Calls through a module path are `call`.
fn calls(x: S, y: S) {
    drop(x);
    std::mem::drop(x);
    mem::replace(x, y);
    crate::util::f(x, y);
    self::g(x);
    super::g(x);
    ::std::mem::drop(x);
}

// Calls through a type or trait are `path`.
fn paths(x: S, y: S) {
    Vec::push(x, y);
    alloc::vec::Vec::push(x, y);
    Vec::<u8>::push(x, y);
    Self::h(x);
    <X as Tr>::k(x);
    <X>::k(x);
    u8::from(x);
    str::len(x);
    T::k(x);
}
