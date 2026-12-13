pub struct Wrapper(u8);

impl Wrapper {
    pub fn map(self, f: fn(u8) -> u8) -> Wrapper {
        Wrapper(f(self.0))
    }
    pub fn unwrap(self) -> u8 {
        self.0
    }
}

fn inc(v: u8) -> u8 {
    v + 1
}

// `Option::map`: reported in both spellings.
pub fn option(opt: Option<u8>) -> (u8, u8) {
    (opt.map(inc).unwrap(), Option::map(opt, inc).unwrap())
}

// `Iterator::map` and a user type's `map`: not reported.
pub fn others(v: &[u8], w: Wrapper) -> u8 {
    let n = v.iter().map(|x| x + 1).max().unwrap();
    n + w.map(inc).unwrap()
}

// Inside macro arguments a name or a call without `::` answers.
pub fn in_macros(opt: Option<u8>) -> Vec<u8> {
    assert!(opt.map(inc).unwrap() > 0);
    vec![opt.or(None).map(inc).unwrap()]
}
