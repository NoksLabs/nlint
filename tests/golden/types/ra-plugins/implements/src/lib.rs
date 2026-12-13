use std::collections::HashMap;
use std::slice::Iter;

pub struct Plain;
#[derive(Clone)]
pub struct Cloned;

fn check<T>(_: T) {}

pub fn f(text: &str, bytes: &[u8], list: &Vec<u8>, list_mut: &mut Vec<u8>, plain: &Plain, items: Iter<'_, u8>) {
    let map: HashMap<String, u8> = HashMap::new();
    let nested = Some(text);
    let wait = std::time::Duration::from_secs(1);
    let add = |x: u8| x + 1;
    check(text);
    check(bytes);
    check(list);
    check(list_mut);
    check(plain);
    check(Plain);
    check(Cloned);
    check(items);
    check(map);
    check(nested);
    check(wait);
    check(add);
}

pub fn named<'a>(kept: &'a str) {
    check(kept);
}
