/// Reads the key.
// nlint-disable-next-line items/fn -- reported on the `#[inline]` line
#[inline]
fn key() -> u8 { 1 }

/// Documented, no attribute.
pub fn documented() {}

fn plain() {}

// nlint-disable-next-line items/fn -- unused: the next line is the doc comment, not `fn`
/// Docs.
fn after_docs() {}
