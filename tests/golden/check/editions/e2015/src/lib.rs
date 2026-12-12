// Edition 2015: `gen`, `try`, `async` and `dyn` are all plain identifiers.
pub fn gen(try: Option<u32>) -> u32 {
    let async = try.unwrap();
    let dyn = async + gen_more(async);
    dyn
}

fn gen_more(try: u32) -> u32 {
    let gen = Some(try);
    gen.unwrap()
}
