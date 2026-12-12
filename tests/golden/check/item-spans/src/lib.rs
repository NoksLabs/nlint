/// Documented and suppressed by the directive right above `fn`.
// nlint-disable-next-line local/empty-fn -- intentionally empty
fn a() {}

/// Documented: reported at the `fn` line, not at the doc comment.
// A plain comment too.
fn b() {}

/// Documented and suppressed on its own line.
fn c() {} // nlint-disable-line local/empty-fn

// nlint-disable-next-line local/empty-fn -- an attribute line counts as the item's start
#[inline]
fn d() {}

/// `dbg!` in item position, reported at the macro.
dbg! {}
