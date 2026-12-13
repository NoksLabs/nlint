/// Reads the key.
// nlint-disable-next-line items/fn -- reported on the `#[inline]` line
#[inline]
fn key() -> u8 { 1 }

/// Documented, no attribute.
pub fn documented() {}

fn plain() {}

// nlint-disable-next-line items/fn -- used: the doc comment line is skipped
/// Docs.
fn after_docs() {}
