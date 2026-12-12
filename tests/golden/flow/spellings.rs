// The three spellings of iter -> map -> collect normalise to the same step names.
fn method_chain(x: Vec<u32>, f: fn(&u32) -> u32) -> Vec<u32> {
    x.iter().map(f).collect()
}

fn path_call(x: Vec<u32>, f: fn(&u32) -> u32) -> Vec<u32> {
    Iterator::map(x.iter(), f).collect()
}

fn nested_free_functions(x: Vec<u32>, f: fn(&u32) -> u32) -> Vec<u32> {
    collect(map(iter(x), f))
}

fn trait_qualified(x: Vec<u32>, f: fn(&u32) -> u32) -> Vec<u32> {
    <std::slice::Iter<'_, u32> as Iterator>::map::<u32, _>(x.iter(), f).collect::<Vec<_>>()
}

fn mixed(x: Vec<u32>) -> usize {
    // A free call around a method chain around a path call: one flow.
    count(Vec::len(&x.clone()).checked_add(1))
}
