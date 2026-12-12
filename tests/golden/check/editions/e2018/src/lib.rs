// Edition 2018: `gen` is a plain identifier; `try` is reserved, so it is written `r#try`.
pub fn gen(seed: Option<u32>) -> u32 {
    let gen = seed.unwrap();
    gen + 1
}

pub fn r#try(gen: Result<u32, ()>) -> u32 {
    let r#try = gen.unwrap();
    dbg!(r#try)
}

pub fn later(gen: u32) -> u32 {
    if gen > 3 {
        todo!()
    }
    gen
}
