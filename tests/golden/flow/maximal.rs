// Only maximal flows: sub-chains are not reported again, and flows inside arguments
// (closures included) are flows of their own.
fn chains(items: &[Item]) -> Vec<String> {
    items
        .iter()
        .filter(|item| item.name.trim().is_empty())
        .map(|item| item.name.to_uppercase())
        .collect()
}

fn parenthesised(a: Opt) -> u8 {
    ((a.first()).second()).third()
}

fn args_are_separate(a: X, b: Y) {
    a.merge(b.normalise().finish(), |z| z.check());
}
