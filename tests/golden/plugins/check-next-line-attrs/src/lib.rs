// nlint-disable-next-line a/item, a/call -- directive, then the attribute
#[inline]
fn above() -> u8 { Some(1).expect("one") }

#[inline]
// nlint-disable-next-line a/item, a/call -- the attribute, then the directive
fn between() -> u8 { Some(1).expect("one") }

#[inline]
// nlint-disable-next-line a/item, a/call -- between two attributes and a comment
#[must_use]
// A plain comment.
fn among() -> u8 { Some(1).expect("one") }

#[cold]
// nlint-disable-next-line a/attr -- unused: the report covers only the attribute line
fn attr_only() {}

// nlint-disable-next-line a/item -- unused: a blank line is not skipped

fn after_blank() {}

#[inline]
// nlint-disable-next-line a/call -- unused: nothing calls `expect` here
fn no_call() {}
