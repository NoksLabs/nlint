//! A small glob matcher for `ignore` and `overrides[].files`.
//!
//! Paths are relative to the config directory and use `/`. Syntax:
//!
//! - `*` matches any run of characters except `/`; `?` matches one character except `/`.
//! - `[abc]`, `[a-z]`, `[!a-z]` / `[^a-z]` match one character from (or not from) a set.
//! - `**` as a whole segment matches zero or more segments (`a/**/b`, `**/x`, `dir/**`).
//! - `\` escapes the next character.
//!
//! Placement follows `.gitignore`: a pattern without `/` (other than a trailing one) matches at any
//! depth, as if it began with `**/`; a leading `/` or `./` anchors it to the config directory; a trailing
//! `/` matches directories only. A pattern that matches a directory also matches everything below it.

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Glob {
    pub source: String,
    segments: Vec<Segment>,
    dir_only: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Segment {
    /// `**`
    Any,
    Pattern(Vec<Atom>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Atom {
    Char(char),
    /// `?`
    One,
    /// `*`
    Star,
    Class {
        negated: bool,
        ranges: Vec<(char, char)>,
    },
}

impl Glob {
    pub fn new(pattern: &str) -> Result<Glob, String> {
        let source = pattern.to_string();
        let mut p = pattern;
        if p.is_empty() {
            return Err("empty glob".to_string());
        }
        let dir_only = p.len() > 1 && p.ends_with('/');
        if dir_only {
            p = &p[..p.len() - 1];
        }
        // `/x` and `./x` are both anchored to the config directory.
        let anchored = p.starts_with('/') || p.starts_with("./");
        if let Some(rest) = p.strip_prefix('/') {
            p = rest;
        } else if let Some(rest) = p.strip_prefix("./") {
            p = rest;
        }
        if p.is_empty() {
            return Err(format!("glob `{source}` matches nothing"));
        }
        let mut segments = Vec::new();
        if !anchored && !p.contains('/') {
            segments.push(Segment::Any);
        }
        for seg in p.split('/') {
            if seg.is_empty() {
                return Err(format!("glob `{source}` has an empty segment"));
            }
            if seg == "**" {
                if segments.last() != Some(&Segment::Any) {
                    segments.push(Segment::Any);
                }
            } else {
                segments.push(Segment::Pattern(
                    parse_segment(seg).map_err(|e| format!("glob `{source}`: {e}"))?,
                ));
            }
        }
        Ok(Glob {
            source,
            segments,
            dir_only,
        })
    }

    /// Whether `path` (relative, `/`-separated) or one of its ancestor directories matches.
    pub fn matches(&self, path: &str, is_dir: bool) -> bool {
        let parts: Vec<&str> = path
            .split('/')
            .filter(|s| !s.is_empty() && *s != ".")
            .collect();
        if parts.is_empty() {
            return false;
        }
        for n in 1..=parts.len() {
            let whole = n == parts.len();
            if whole && self.dir_only && !is_dir {
                continue;
            }
            if match_segments(&self.segments, &parts[..n]) {
                return true;
            }
        }
        false
    }
}

fn parse_segment(seg: &str) -> Result<Vec<Atom>, String> {
    let mut atoms = Vec::new();
    let mut chars = seg.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '*' => {
                while chars.peek() == Some(&'*') {
                    chars.next();
                }
                atoms.push(Atom::Star);
            }
            '?' => atoms.push(Atom::One),
            '\\' => match chars.next() {
                Some(e) => atoms.push(Atom::Char(e)),
                None => return Err("trailing `\\`".to_string()),
            },
            '[' => {
                let negated = matches!(chars.peek(), Some('!' | '^'));
                if negated {
                    chars.next();
                }
                let mut ranges = Vec::new();
                let mut first = true;
                loop {
                    let Some(mut lo) = chars.next() else {
                        return Err("unclosed `[`".to_string());
                    };
                    if lo == ']' && !first {
                        break;
                    }
                    first = false;
                    if lo == '\\' {
                        lo = chars.next().ok_or("unclosed `[`")?;
                    }
                    let mut hi = lo;
                    if chars.peek() == Some(&'-') {
                        let mut ahead = chars.clone();
                        ahead.next();
                        if let Some(&h) = ahead.peek()
                            && h != ']'
                        {
                            chars.next();
                            hi = chars.next().unwrap_or(lo);
                            if hi == '\\' {
                                hi = chars.next().ok_or("unclosed `[`")?;
                            }
                            if hi < lo {
                                return Err(format!("invalid range `{lo}-{hi}`"));
                            }
                        }
                    }
                    ranges.push((lo, hi));
                }
                atoms.push(Atom::Class { negated, ranges });
            }
            c => atoms.push(Atom::Char(c)),
        }
    }
    Ok(atoms)
}

fn match_segments(segs: &[Segment], parts: &[&str]) -> bool {
    match segs.split_first() {
        None => parts.is_empty(),
        // A trailing `**` matches what is inside a directory, not the directory itself.
        Some((Segment::Any, [])) => !parts.is_empty(),
        Some((Segment::Any, rest)) => (0..=parts.len()).any(|k| match_segments(rest, &parts[k..])),
        Some((Segment::Pattern(atoms), rest)) => match parts.split_first() {
            Some((part, more)) => match_atoms(atoms, part) && match_segments(rest, more),
            None => false,
        },
    }
}

/// Wildcard match with single-star backtracking (linear in practice).
fn match_atoms(atoms: &[Atom], text: &str) -> bool {
    let text: Vec<char> = text.chars().collect();
    let (mut a, mut t) = (0, 0);
    let mut star: Option<(usize, usize)> = None;
    while t < text.len() {
        if a < atoms.len() {
            match &atoms[a] {
                Atom::Star => {
                    star = Some((a, t));
                    a += 1;
                    continue;
                }
                atom if atom_matches(atom, text[t]) => {
                    a += 1;
                    t += 1;
                    continue;
                }
                _ => {}
            }
        }
        match star {
            Some((sa, st)) => {
                a = sa + 1;
                t = st + 1;
                star = Some((sa, st + 1));
            }
            None => return false,
        }
    }
    atoms[a..].iter().all(|x| *x == Atom::Star)
}

fn atom_matches(atom: &Atom, c: char) -> bool {
    match atom {
        Atom::Char(x) => *x == c,
        Atom::One => true,
        Atom::Star => true,
        Atom::Class { negated, ranges } => {
            ranges.iter().any(|&(lo, hi)| lo <= c && c <= hi) != *negated
        }
    }
}
