// A plain comment before the docs.
/// Docs for `load`.
// A second comment.
#[inline]
pub async fn load(x: &mut u8) -> u8 {
    let r = &mut *x;
    let s = & *r;
    *s
}

fn plain() {} // trailing, belongs to `plain`

/* inline */ fn after_block() {}

fn no_comments() {}
