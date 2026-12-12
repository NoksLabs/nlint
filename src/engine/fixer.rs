//! Applies safe fixes: sort by position, skip any fix that overlaps or touches one already
//! taken in this pass, and leave the rest for the next pass. Same policy as oxc's
//! `crates/oxc_linter/src/fixer/mod.rs` (`Fixer::fix`), which follows ESLint in treating
//! adjacent ranges as overlapping. The caller re-lints between passes (up to [`MAX_PASSES`]).

use super::{Fix, Span};

pub const MAX_PASSES: usize = 10;

/// Applies the non-conflicting subset of `fixes` to `source`. Returns the new text and how
/// many fixes were applied.
pub fn apply(source: &str, fixes: &[&Fix]) -> (String, usize) {
    let (text, taken) = apply_tracked(source, fixes);
    (text, taken.len())
}

/// [`apply`], returning the indices (into `fixes`) of the fixes applied, in source order.
pub fn apply_tracked(source: &str, fixes: &[&Fix]) -> (String, Vec<usize>) {
    // A fix's edits are applied together or not at all, so each fix is one unit spanning
    // from its first edit to its last.
    let mut units: Vec<(Span, usize, &Fix)> = fixes
        .iter()
        .enumerate()
        .filter(|(_, f)| !f.edits.is_empty())
        .filter(|(_, f)| {
            f.edits.iter().all(|e| {
                e.span.start <= e.span.end
                    && source.is_char_boundary(e.span.start as usize)
                    && source.is_char_boundary(e.span.end as usize)
            })
        })
        .map(|(i, f)| {
            let start = f.edits.iter().map(|e| e.span.start).min().unwrap_or(0);
            let end = f.edits.iter().map(|e| e.span.end).max().unwrap_or(0);
            (Span { start, end }, i, *f)
        })
        .collect();
    units.sort_by_key(|(span, i, _)| (*span, *i));

    let mut out = String::with_capacity(source.len());
    let mut last: Option<u32> = None;
    let mut applied = Vec::new();
    for (span, i, fix) in units {
        if last.is_some_and(|end| span.start <= end) {
            continue;
        }
        let mut edits: Vec<_> = fix.edits.iter().collect();
        edits.sort_by_key(|e| e.span);
        if edits.windows(2).any(|w| w[1].span.start < w[0].span.end) {
            continue;
        }
        let mut pos = last.unwrap_or(0) as usize;
        for e in edits {
            out.push_str(&source[pos..e.span.start as usize]);
            out.push_str(&e.text);
            pos = e.span.end as usize;
        }
        last = Some(span.end);
        applied.push(i);
    }
    out.push_str(&source[last.unwrap_or(0) as usize..]);
    (out, applied)
}
