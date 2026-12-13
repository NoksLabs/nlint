//! The lexer: source text to a flat list of tokens, trivia included.
//!
//! This is our own lexer. Its behaviour follows `rustc_lexer` (rust-lang/rust,
//! `compiler/rustc_lexer/src/lib.rs`), which rust-analyzer uses, and the token conversion and error
//! messages follow rust-analyzer `crates/parser/src/lexed_str.rs` and
//! `crates/parser/src/frontmatter.rs`, so that token kinds and lexer errors match rust-analyzer's.
//!
//! Like rustc_lexer, punctuation is lexed one character at a time (`>>` is two `>` tokens); the
//! parser glues tokens using the joint bits computed in [`Lexed::to_input`].

use super::Edition;
use super::kinds::SyntaxKind::{self, *};
use super::unicode;

/// The lexer output: token kinds, start offsets and errors.
///
/// `start` has one more entry than `kind`: the last entry is the text length.
#[derive(Clone, Debug, Default)]
pub struct Lexed {
    pub kind: Vec<SyntaxKind>,
    pub start: Vec<u32>,
    /// `(token index, message)`, sorted by token index.
    pub errors: Vec<(u32, String)>,
}

impl Lexed {
    /// Number of tokens.
    pub fn len(&self) -> usize {
        self.kind.len()
    }

    pub fn is_empty(&self) -> bool {
        self.kind.is_empty()
    }

    /// Byte range of token `i`.
    pub fn range(&self, i: usize) -> std::ops::Range<usize> {
        self.start[i] as usize..self.start[i + 1] as usize
    }

    /// Splits each tuple-field float into `INT_NUMBER` `DOT` `INT_NUMBER`: a `FLOAT_NUMBER` of
    /// the form `digits.digits` directly after a single `.` (not `..`), as in `t.0.1`.
    ///
    /// In ordinary code the parser splits such a float itself (the `FloatSplit` step), and the
    /// tree is the same either way. Inside a token tree nothing splits it, so without this pass
    /// a macro argument `t.0.1` keeps one `0.1` token, and the macro overlay (which shares the
    /// main tree's tokens) could not give the inner field expression `t.0` its own span. Only
    /// [`super::parse_with`] and [`super::parse_pattern`] apply it; [`lex`] is unchanged, so
    /// token dumps still match rust-analyzer's lexer.
    pub(crate) fn split_tuple_floats(&mut self, text: &str) {
        let is_split = |kind: &[SyntaxKind], i: usize| {
            kind[i] == FLOAT_NUMBER && i >= 1 && kind[i - 1] == DOT && (i < 2 || kind[i - 2] != DOT)
        };
        let simple = |s: &str| {
            s.split_once('.').is_some_and(|(a, b)| {
                !a.is_empty()
                    && !b.is_empty()
                    && a.bytes().all(|c| c.is_ascii_digit())
                    && b.bytes().all(|c| c.is_ascii_digit())
            })
        };
        let n = self.kind.len();
        if !(0..n).any(|i| is_split(&self.kind, i) && simple(&text[self.range(i)])) {
            return;
        }
        let mut kind = Vec::with_capacity(n + 8);
        let mut start = Vec::with_capacity(n + 9);
        // `new_index[i]`: the index of old token `i` (its first piece) in the new arrays.
        let mut new_index = Vec::with_capacity(n);
        for i in 0..n {
            new_index.push(kind.len() as u32);
            let range = self.range(i);
            let s = &text[range.clone()];
            if is_split(&self.kind, i) && simple(s) {
                let dot = range.start + s.find('.').unwrap_or(0);
                kind.extend([INT_NUMBER, DOT, INT_NUMBER]);
                start.extend([range.start as u32, dot as u32, dot as u32 + 1]);
            } else {
                kind.push(self.kind[i]);
                start.push(range.start as u32);
            }
        }
        start.push(self.start[n]);
        new_index.push(kind.len() as u32);
        for (tok, _) in &mut self.errors {
            *tok = new_index[*tok as usize];
        }
        self.kind = kind;
        self.start = start;
    }
}

/// Lexes `text` in `edition`.
pub fn lex(text: &str, edition: Edition) -> Lexed {
    lex_mode(text, edition, false)
}

/// Lexes a pattern: like [`lex`], but `$NAME`, `$$$NAME`, `$_` and `$$$` are single `IDENT`
/// tokens (metavariables), so the grammar accepts them wherever an identifier fits.
pub fn lex_pattern(text: &str, edition: Edition) -> Lexed {
    lex_mode(text, edition, true)
}

fn lex_mode(text: &str, edition: Edition, pattern: bool) -> Lexed {
    let mut conv = Converter {
        text,
        res: Lexed {
            kind: Vec::with_capacity(text.len() / 3),
            start: Vec::with_capacity(text.len() / 3 + 1),
            errors: Vec::new(),
        },
        offset: 0,
        edition,
    };

    // A UTF-8 byte order mark is skipped by rustc; here it is a whitespace token, so the
    // tree stays lossless and the BOM is trivia.
    let bom = if text.starts_with('\u{feff}') {
        conv.push(WHITESPACE, '\u{feff}'.len_utf8(), Vec::new());
        '\u{feff}'.len_utf8()
    } else {
        0
    };
    let body = &text[bom..];
    match script_source(body) {
        Ok(script) => {
            if let Some(shebang_end) = script.shebang_end {
                conv.push(SHEBANG, shebang_end, Vec::new());
            }
            if script.has_frontmatter {
                conv.push(
                    FRONTMATTER,
                    bom + script.content_start - conv.offset,
                    Vec::new(),
                );
            }
        }
        Err(()) => {
            if let Some(len) = strip_shebang_rustc(body) {
                conv.push(SHEBANG, len, Vec::new());
            }
        }
    }

    while conv.offset < text.len() {
        let mut cursor = Cursor::new(&text[conv.offset..]);
        cursor.pattern = pattern;
        let (raw, len) = cursor.advance_token();
        conv.extend_token(raw, len);
    }
    conv.res.start.push(text.len() as u32);
    conv.res
}

// ---------------------------------------------------------------------------------------------
// Character classes
// ---------------------------------------------------------------------------------------------

fn in_table(table: &[(u32, u32)], c: char) -> bool {
    let c = c as u32;
    table
        .binary_search_by(|&(lo, hi)| {
            if hi < c {
                std::cmp::Ordering::Less
            } else if lo > c {
                std::cmp::Ordering::Greater
            } else {
                std::cmp::Ordering::Equal
            }
        })
        .is_ok()
}

/// `XID_Start` or `_`.
pub fn is_id_start(c: char) -> bool {
    if c.is_ascii() {
        c == '_' || c.is_ascii_alphabetic()
    } else {
        in_table(unicode::XID_START, c)
    }
}

/// `XID_Continue`.
pub fn is_id_continue(c: char) -> bool {
    if c.is_ascii() {
        c == '_' || c.is_ascii_alphanumeric()
    } else {
        in_table(unicode::XID_CONTINUE, c)
    }
}

fn is_emoji(c: char) -> bool {
    !c.is_ascii() && in_table(unicode::EMOJI, c)
}

/// Rust whitespace: Unicode `Pattern_White_Space`.
pub fn is_whitespace(c: char) -> bool {
    matches!(
        c,
        '\u{0009}'
            | '\u{000A}'
            | '\u{000B}'
            | '\u{000C}'
            | '\u{000D}'
            | '\u{0020}'
            | '\u{0085}'
            | '\u{200E}'
            | '\u{200F}'
            | '\u{2028}'
            | '\u{2029}'
    )
}

fn is_horizontal_whitespace(c: char) -> bool {
    c == ' ' || c == '\t'
}

/// Whether `text` is lexically an identifier.
pub fn is_ident(text: &str) -> bool {
    let mut chars = text.chars();
    chars.next().is_some_and(is_id_start) && chars.all(is_id_continue)
}

// ---------------------------------------------------------------------------------------------
// Tok tokens (the rustc_lexer layer)
// ---------------------------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Doc {
    None,
    Inner,
    Outer,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Lit {
    Int { empty_int: bool },
    Float { empty_exponent: bool },
    Char { terminated: bool },
    Byte { terminated: bool },
    Str { terminated: bool },
    ByteStr { terminated: bool },
    CStr { terminated: bool },
    RawStr { valid: bool },
    RawByteStr { valid: bool },
    RawCStr { valid: bool },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tok {
    LineComment(Doc),
    BlockComment(Doc, bool),
    Whitespace,
    Ident,
    InvalidIdent,
    RawIdent,
    ForcedKeywordIdent,
    UnknownPrefix,
    UnknownPrefixLifetime,
    RawLifetime,
    GuardedStrPrefix,
    Literal(Lit),
    Lifetime { invalid: bool },
    Punct(SyntaxKind),
    Unknown,
}

const EOF_CHAR: char = '\0';

struct Cursor<'a> {
    /// Pattern mode: lex metavariables as identifiers.
    pattern: bool,
    text: &'a str,
    pos: usize,
}

impl<'a> Cursor<'a> {
    fn new(text: &'a str) -> Self {
        Cursor {
            text,
            pos: 0,
            pattern: false,
        }
    }

    fn is_eof(&self) -> bool {
        self.pos >= self.text.len()
    }

    #[inline]
    fn char_at(&self, pos: usize) -> (char, usize) {
        match self.text.as_bytes().get(pos) {
            None => (EOF_CHAR, 0),
            Some(&b) if b < 0x80 => (b as char, 1),
            Some(_) => {
                let c = self.text[pos..].chars().next().unwrap_or(EOF_CHAR);
                (c, c.len_utf8())
            }
        }
    }

    #[inline]
    fn first(&self) -> char {
        self.char_at(self.pos).0
    }

    #[inline]
    fn second(&self) -> char {
        let (_, l1) = self.char_at(self.pos);
        if l1 == 0 {
            return EOF_CHAR;
        }
        self.char_at(self.pos + l1).0
    }

    #[inline]
    fn third(&self) -> char {
        let (_, l1) = self.char_at(self.pos);
        if l1 == 0 {
            return EOF_CHAR;
        }
        let (_, l2) = self.char_at(self.pos + l1);
        if l2 == 0 {
            return EOF_CHAR;
        }
        self.char_at(self.pos + l1 + l2).0
    }

    #[inline]
    fn bump(&mut self) -> Option<char> {
        let (c, l) = self.char_at(self.pos);
        if l == 0 {
            return None;
        }
        self.pos += l;
        Some(c)
    }

    #[inline]
    fn eat_while(&mut self, mut pred: impl FnMut(char) -> bool) {
        while !self.is_eof() && pred(self.first()) {
            self.bump();
        }
    }

    fn eat_until(&mut self, byte: u8) {
        let rest = &self.text.as_bytes()[self.pos..];
        self.pos += rest.iter().position(|&b| b == byte).unwrap_or(rest.len());
    }

    /// Lexes one raw token and returns it with its length in bytes.
    fn advance_token(&mut self) -> (Tok, usize) {
        let Some(first) = self.bump() else {
            return (Tok::Unknown, 0);
        };
        let kind = match first {
            '/' => match self.first() {
                '/' => self.line_comment(),
                '*' => self.block_comment(),
                _ => Tok::Punct(SLASH),
            },
            c if is_whitespace(c) => {
                self.eat_while(is_whitespace);
                Tok::Whitespace
            }
            'r' => match (self.first(), self.second()) {
                ('#', c1) if is_id_start(c1) => {
                    self.bump();
                    self.eat_identifier();
                    Tok::RawIdent
                }
                ('#', _) | ('"', _) => {
                    let valid = self.raw_double_quoted_string();
                    if valid {
                        self.eat_identifier();
                    }
                    Tok::Literal(Lit::RawStr { valid })
                }
                _ => self.ident_or_unknown_prefix(),
            },
            'k' => match (self.first(), self.second()) {
                ('#', c1) if is_id_start(c1) => {
                    self.bump();
                    self.eat_identifier();
                    Tok::ForcedKeywordIdent
                }
                _ => self.ident_or_unknown_prefix(),
            },
            'b' => self.c_or_byte_string(true),
            'c' => self.c_or_byte_string(false),
            c if is_id_start(c) => self.ident_or_unknown_prefix(),
            c @ '0'..='9' => {
                let lit = self.number(c);
                self.eat_identifier();
                Tok::Literal(lit)
            }
            '#' if matches!(self.first(), '"' | '#') => {
                self.bump();
                Tok::GuardedStrPrefix
            }
            ';' => Tok::Punct(SEMICOLON),
            ',' => Tok::Punct(COMMA),
            '.' => Tok::Punct(DOT),
            '(' => Tok::Punct(L_PAREN),
            ')' => Tok::Punct(R_PAREN),
            '{' => Tok::Punct(L_CURLY),
            '}' => Tok::Punct(R_CURLY),
            '[' => Tok::Punct(L_BRACK),
            ']' => Tok::Punct(R_BRACK),
            '@' => Tok::Punct(AT),
            '#' => Tok::Punct(POUND),
            '~' => Tok::Punct(TILDE),
            '?' => Tok::Punct(QUESTION),
            ':' => Tok::Punct(COLON),
            '$' if self.pattern && self.metavariable() => Tok::Ident,
            '$' => Tok::Punct(DOLLAR),
            '=' => Tok::Punct(EQ),
            '!' => Tok::Punct(BANG),
            '<' => Tok::Punct(L_ANGLE),
            '>' => Tok::Punct(R_ANGLE),
            '-' => Tok::Punct(MINUS),
            '&' => Tok::Punct(AMP),
            '|' => Tok::Punct(PIPE),
            '+' => Tok::Punct(PLUS),
            '*' => Tok::Punct(STAR),
            '^' => Tok::Punct(CARET),
            '%' => Tok::Punct(PERCENT),
            '\'' => self.lifetime_or_char(),
            '"' => {
                let terminated = self.double_quoted_string();
                if terminated {
                    self.eat_identifier();
                }
                Tok::Literal(Lit::Str { terminated })
            }
            c if is_emoji(c) => self.invalid_ident(),
            _ => Tok::Unknown,
        };
        (kind, self.pos)
    }

    /// After `$` in pattern mode: eats the rest of a metavariable (`$X`, `$$$ARGS`, `$_`,
    /// `$$$`; names are `[A-Z_][A-Z0-9_]*`, as in ast-grep). Returns false, eating nothing,
    /// when this is not one, so `$x` in a `macro_rules!` pattern stays a literal `$`.
    fn metavariable(&mut self) -> bool {
        let save = self.pos;
        let multi = self.first() == '$' && self.second() == '$';
        if multi {
            self.bump();
            self.bump();
        }
        let start = self.pos;
        while matches!(self.first(), 'A'..='Z' | '0'..='9' | '_') {
            self.bump();
        }
        let name = &self.text[start..self.pos];
        let valid = if name.is_empty() {
            multi
        } else {
            !name.starts_with(|c: char| c.is_ascii_digit())
        };
        if valid && !is_id_continue(self.first()) {
            return true;
        }
        self.pos = save;
        false
    }

    fn line_comment(&mut self) -> Tok {
        self.bump();
        let doc = match self.first() {
            '!' => Doc::Inner,
            '/' if self.second() != '/' => Doc::Outer,
            _ => Doc::None,
        };
        self.eat_until(b'\n');
        Tok::LineComment(doc)
    }

    fn block_comment(&mut self) -> Tok {
        self.bump();
        let doc = match self.first() {
            '!' => Doc::Inner,
            '*' if !matches!(self.second(), '*' | '/') => Doc::Outer,
            _ => Doc::None,
        };
        let mut depth = 1usize;
        let bytes = self.text.as_bytes();
        while self.pos < bytes.len() {
            let b = bytes[self.pos];
            self.pos += 1;
            match b {
                b'/' if bytes.get(self.pos) == Some(&b'*') => {
                    self.pos += 1;
                    depth += 1;
                }
                b'*' if bytes.get(self.pos) == Some(&b'/') => {
                    self.pos += 1;
                    depth -= 1;
                    if depth == 0 {
                        break;
                    }
                }
                _ => {}
            }
        }
        Tok::BlockComment(doc, depth == 0)
    }

    fn ident_or_unknown_prefix(&mut self) -> Tok {
        self.eat_while(is_id_continue);
        match self.first() {
            '#' | '"' | '\'' => Tok::UnknownPrefix,
            c if is_emoji(c) => self.invalid_ident(),
            _ => Tok::Ident,
        }
    }

    fn invalid_ident(&mut self) -> Tok {
        self.eat_while(|c| is_id_continue(c) || is_emoji(c));
        Tok::InvalidIdent
    }

    fn c_or_byte_string(&mut self, is_byte: bool) -> Tok {
        match (self.first(), self.second()) {
            ('\'', _) if is_byte => {
                self.bump();
                let terminated = self.single_quoted_string();
                if terminated {
                    self.eat_identifier();
                }
                Tok::Literal(Lit::Byte { terminated })
            }
            ('"', _) => {
                self.bump();
                let terminated = self.double_quoted_string();
                if terminated {
                    self.eat_identifier();
                }
                Tok::Literal(if is_byte {
                    Lit::ByteStr { terminated }
                } else {
                    Lit::CStr { terminated }
                })
            }
            ('r', '"') | ('r', '#') => {
                self.bump();
                let valid = self.raw_double_quoted_string();
                if valid {
                    self.eat_identifier();
                }
                Tok::Literal(if is_byte {
                    Lit::RawByteStr { valid }
                } else {
                    Lit::RawCStr { valid }
                })
            }
            _ => self.ident_or_unknown_prefix(),
        }
    }

    fn number(&mut self, first_digit: char) -> Lit {
        if first_digit == '0' {
            match self.first() {
                'b' | 'o' => {
                    self.bump();
                    if !self.eat_decimal_digits() {
                        return Lit::Int { empty_int: true };
                    }
                }
                'x' => {
                    self.bump();
                    if !self.eat_hexadecimal_digits() {
                        return Lit::Int { empty_int: true };
                    }
                }
                '0'..='9' | '_' => {
                    self.eat_decimal_digits();
                }
                '.' | 'e' | 'E' => {}
                _ => return Lit::Int { empty_int: false },
            }
        } else {
            self.eat_decimal_digits();
        }

        match self.first() {
            // `1.foo()` and `1..2` are not floats.
            '.' if self.second() != '.' && !is_id_start(self.second()) => {
                self.bump();
                let mut empty_exponent = false;
                if self.first().is_ascii_digit() {
                    self.eat_decimal_digits();
                    if matches!(self.first(), 'e' | 'E') {
                        self.bump();
                        empty_exponent = !self.eat_float_exponent();
                    }
                }
                Lit::Float { empty_exponent }
            }
            'e' | 'E' => {
                self.bump();
                let empty_exponent = !self.eat_float_exponent();
                Lit::Float { empty_exponent }
            }
            _ => Lit::Int { empty_int: false },
        }
    }

    fn lifetime_or_char(&mut self) -> Tok {
        let mut invalid = false;
        let can_be_a_lifetime = if self.second() == '\'' {
            false
        } else {
            let c = self.first();
            invalid |= c.is_ascii_digit();
            invalid |= is_emoji(c);
            is_id_start(c) || invalid
        };

        if !can_be_a_lifetime {
            let terminated = self.single_quoted_string();
            if terminated {
                self.eat_identifier();
            }
            return Tok::Literal(Lit::Char { terminated });
        }

        if self.first() == 'r' && self.second() == '#' && is_id_start(self.third()) {
            self.bump();
            self.bump();
            self.bump();
            self.eat_while(is_id_continue);
            return Tok::RawLifetime;
        }

        let starts_with_number = self.first().is_ascii_digit();
        self.bump();
        invalid |= matches!(self.ident_or_unknown_prefix(), Tok::InvalidIdent);

        match self.first() {
            '\'' => {
                self.bump();
                Tok::Literal(Lit::Char { terminated: true })
            }
            '#' if !starts_with_number => Tok::UnknownPrefixLifetime,
            _ => Tok::Lifetime { invalid },
        }
    }

    fn single_quoted_string(&mut self) -> bool {
        if self.second() == '\'' && self.first() != '\\' {
            self.bump();
            self.bump();
            return true;
        }
        loop {
            match self.first() {
                '\'' => {
                    self.bump();
                    return true;
                }
                '/' => break,
                '\n' if self.second() != '\'' => break,
                EOF_CHAR if self.is_eof() => break,
                '\\' => {
                    self.bump();
                    self.bump();
                }
                _ => {
                    self.bump();
                }
            }
        }
        false
    }

    fn double_quoted_string(&mut self) -> bool {
        let bytes = self.text.as_bytes();
        while self.pos < bytes.len() {
            let b = bytes[self.pos];
            self.pos += 1;
            match b {
                b'"' => return true,
                b'\\' if matches!(bytes.get(self.pos), Some(b'\\' | b'"')) => self.pos += 1,
                _ => {}
            }
        }
        false
    }

    /// After `r` (or `br`/`cr`): `#*"..."#*`. Returns whether the literal is valid.
    fn raw_double_quoted_string(&mut self) -> bool {
        let mut n_start_hashes = 0u32;
        while self.first() == '#' {
            n_start_hashes += 1;
            self.bump();
        }
        if self.bump() != Some('"') {
            return false;
        }
        loop {
            self.eat_until(b'"');
            if self.is_eof() {
                return false;
            }
            self.bump();
            let mut n_end_hashes = 0;
            while self.first() == '#' && n_end_hashes < n_start_hashes {
                n_end_hashes += 1;
                self.bump();
            }
            if n_end_hashes == n_start_hashes {
                return n_start_hashes <= 255;
            }
        }
    }

    fn eat_decimal_digits(&mut self) -> bool {
        let mut has_digits = false;
        loop {
            match self.first() {
                '_' => {
                    self.bump();
                }
                '0'..='9' => {
                    has_digits = true;
                    self.bump();
                }
                _ => break,
            }
        }
        has_digits
    }

    fn eat_hexadecimal_digits(&mut self) -> bool {
        let mut has_digits = false;
        loop {
            match self.first() {
                '_' => {
                    self.bump();
                }
                '0'..='9' | 'a'..='f' | 'A'..='F' => {
                    has_digits = true;
                    self.bump();
                }
                _ => break,
            }
        }
        has_digits
    }

    fn eat_float_exponent(&mut self) -> bool {
        if self.first() == '-' || self.first() == '+' {
            self.bump();
        }
        self.eat_decimal_digits()
    }

    fn eat_identifier(&mut self) {
        if !is_id_start(self.first()) {
            return;
        }
        self.bump();
        self.eat_while(is_id_continue);
    }
}

// ---------------------------------------------------------------------------------------------
// Shebang and frontmatter (rust-analyzer `frontmatter.rs` and `rustc_lexer::strip_shebang`)
// ---------------------------------------------------------------------------------------------

struct ScriptSource {
    /// End of the shebang line, including its newline.
    shebang_end: Option<usize>,
    has_frontmatter: bool,
    content_start: usize,
}

/// rust-analyzer's `ScriptSource::parse`, reduced to the spans the lexer needs. `Err` means the
/// frontmatter is malformed; the lexer then lexes it as ordinary tokens.
fn script_source(raw: &str) -> Result<ScriptSource, ()> {
    let mut source = ScriptSource {
        shebang_end: None,
        has_frontmatter: false,
        content_start: 0,
    };
    let mut pos = 0;

    if let Some(rest) = raw.strip_prefix("#!")
        && !rest.trim_start().starts_with('[')
    {
        let end = raw.find('\n').map_or(raw.len(), |p| p + 1);
        source.shebang_end = Some(end);
        source.content_start = end;
        pos = end;
    }

    pos += strip_ws_lines(&raw[pos..]).unwrap_or(0);

    let fence_length = raw[pos..].find(|c| c != '-').unwrap_or(raw.len() - pos);
    match fence_length {
        0 => return Ok(source),
        1 | 2 => return Err(()),
        _ => {}
    }
    let fence = &raw[pos..pos + fence_length];
    pos += fence_length;
    let Some(info_nl) = raw[pos..].find('\n') else {
        return Err(());
    };
    pos += info_nl;

    let nl_fence = format!("\n{fence}");
    let Some(close_nl) = raw[pos..].find(&nl_fence) else {
        return Err(());
    };
    pos += close_nl + 1 + fence_length;

    let after = &raw[pos..];
    let line_end = after.find('\n').map_or(after.len(), |p| p + 1);
    let after_closing_fence = &after[..line_end];
    pos += line_end;
    if after_closing_fence.starts_with('-') {
        return Err(());
    }
    let trimmed = after_closing_fence
        .strip_suffix("\r\n")
        .or_else(|| after_closing_fence.strip_suffix('\n'))
        .unwrap_or(after_closing_fence)
        .trim_matches(is_horizontal_whitespace);
    if !trimmed.is_empty() {
        return Err(());
    }
    source.content_start = pos;
    source.has_frontmatter = true;

    let mut rest = pos;
    rest += strip_ws_lines(&raw[rest..]).unwrap_or(0);
    if raw[rest..].starts_with('-') {
        return Err(());
    }
    Ok(source)
}

fn strip_ws_lines(input: &str) -> Option<usize> {
    let ws_end = input.find(|c| !is_whitespace(c)).unwrap_or(input.len());
    if ws_end == 0 {
        return None;
    }
    let nl_start = input[..ws_end].rfind('\n')?;
    Some(nl_start + 1)
}

/// `rustc_lexer::strip_shebang`: the shebang line without its newline, unless the text after `#!`
/// starts (after whitespace and plain comments) with `[`.
fn strip_shebang_rustc(input: &str) -> Option<usize> {
    let tail = input.strip_prefix("#!")?;
    let mut pos = 0;
    while pos < tail.len() {
        let (raw, len) = Cursor::new(&tail[pos..]).advance_token();
        match raw {
            Tok::Whitespace | Tok::LineComment(Doc::None) | Tok::BlockComment(Doc::None, _) => {
                pos += len;
            }
            Tok::Punct(L_BRACK) => return None,
            _ => break,
        }
    }
    Some(2 + tail.lines().next().unwrap_or_default().len())
}

// ---------------------------------------------------------------------------------------------
// Conversion to syntax kinds (rust-analyzer `lexed_str.rs`)
// ---------------------------------------------------------------------------------------------

struct Converter<'a> {
    text: &'a str,
    res: Lexed,
    offset: usize,
    edition: Edition,
}

impl Converter<'_> {
    fn push(&mut self, kind: SyntaxKind, len: usize, errors: Vec<String>) {
        self.res.kind.push(kind);
        self.res.start.push(self.offset as u32);
        self.offset += len;
        let token = (self.res.kind.len() - 1) as u32;
        for msg in errors {
            if !msg.is_empty() {
                self.res.errors.push((token, msg));
            }
        }
    }

    fn has_likely_unterminated_string(&self) -> bool {
        let n = self.res.kind.len();
        for i in (0..n).rev().take(5) {
            if self.res.kind[i] == STRING {
                let start = self.res.start[i] as usize;
                let end = self
                    .res
                    .start
                    .get(i + 1)
                    .map_or(self.offset, |&s| s as usize);
                let content = &self.text[start..end];
                if content.contains('(') && (content.contains("//") || content.contains(";\n")) {
                    return true;
                }
            }
        }
        false
    }

    fn extend_token(&mut self, raw: Tok, mut len: usize) {
        let token_text = &self.text[self.offset..self.offset + len];
        let mut errors: Vec<String> = Vec::new();
        let kind = match raw {
            Tok::LineComment(doc) => comment_kind(doc),
            Tok::BlockComment(doc, terminated) => {
                if !terminated {
                    errors.push(
                        "Missing trailing `*/` symbols to terminate the block comment".into(),
                    );
                }
                comment_kind(doc)
            }
            Tok::Whitespace => WHITESPACE,
            Tok::Ident if token_text == "_" => UNDERSCORE,
            Tok::Ident => SyntaxKind::from_keyword(token_text, self.edition).unwrap_or(IDENT),
            Tok::InvalidIdent => {
                errors.push("Ident contains invalid characters".into());
                IDENT
            }
            Tok::RawIdent => IDENT,
            Tok::ForcedKeywordIdent if self.edition < Edition::E2021 => {
                len = 1;
                IDENT
            }
            Tok::ForcedKeywordIdent if token_text == "k#_" => UNDERSCORE,
            Tok::ForcedKeywordIdent => SyntaxKind::from_any_keyword(&token_text[2..])
                .unwrap_or_else(|| {
                    errors.push("invalid forced keyword".into());
                    ERROR
                }),
            Tok::GuardedStrPrefix if self.edition >= Edition::E2024 => {
                errors.push("Invalid string literal (reserved syntax)".into());
                ERROR
            }
            Tok::GuardedStrPrefix => {
                len = 1;
                POUND
            }
            Tok::Literal(lit) => {
                self.extend_literal(len, lit);
                return;
            }
            Tok::Lifetime { invalid } => {
                if invalid {
                    errors.push("Lifetime name contains invalid characters".into());
                }
                LIFETIME_IDENT
            }
            Tok::UnknownPrefixLifetime => {
                errors.push("Unknown lifetime prefix".into());
                LIFETIME_IDENT
            }
            Tok::RawLifetime => LIFETIME_IDENT,
            Tok::Punct(kind) => kind,
            Tok::Unknown => ERROR,
            Tok::UnknownPrefix if token_text == "builtin" => IDENT,
            Tok::UnknownPrefix => {
                let msg = if self.has_likely_unterminated_string() {
                    format!(
                        "unknown literal prefix `{token_text}` (note: check for unterminated string literal)"
                    )
                } else {
                    "unknown literal prefix".to_owned()
                };
                errors.push(msg);
                IDENT
            }
        };
        self.push(kind, len, errors);
    }

    fn extend_literal(&mut self, len: usize, lit: Lit) {
        let text = &self.text[self.offset..self.offset + len];
        let mut errors: Vec<String> = Vec::new();
        let invalid_raw = "Invalid raw string literal";
        let kind = match lit {
            Lit::Int { empty_int } => {
                if empty_int {
                    errors.push("Missing digits after the integer base prefix".into());
                }
                INT_NUMBER
            }
            Lit::Float { empty_exponent } => {
                if empty_exponent {
                    errors.push("Missing digits after the exponent symbol".into());
                }
                FLOAT_NUMBER
            }
            Lit::Char { terminated } => {
                if !terminated {
                    errors.push(no_end_quote('\'', "character"));
                } else {
                    let body = &text[1..];
                    let body = &body[..body.rfind('\'').unwrap_or(body.len())];
                    if let Err(e) = escape::unescape_char(body, escape::Mode::Char) {
                        errors.push(escape::message(e, escape::Mode::Char).into());
                    }
                }
                CHAR
            }
            Lit::Byte { terminated } => {
                if !terminated {
                    errors.push(no_end_quote('\'', "byte"));
                } else {
                    let body = &text[2..];
                    let body = &body[..body.rfind('\'').unwrap_or(body.len())];
                    if let Err(e) = escape::unescape_char(body, escape::Mode::Byte) {
                        errors.push(escape::message(e, escape::Mode::Byte).into());
                    }
                }
                BYTE
            }
            Lit::Str { terminated } => {
                if !terminated {
                    errors.push(no_end_quote('"', "string"));
                } else {
                    let body = &text[1..];
                    let body = &body[..body.rfind('"').unwrap_or(body.len())];
                    escape::unescape_str(body, escape::Mode::Str, &mut errors);
                }
                STRING
            }
            Lit::ByteStr { terminated } => {
                if !terminated {
                    errors.push(no_end_quote('"', "byte string"));
                } else {
                    let body = &text[2..];
                    let body = &body[..body.rfind('"').unwrap_or(body.len())];
                    escape::unescape_str(body, escape::Mode::ByteStr, &mut errors);
                }
                BYTE_STRING
            }
            Lit::CStr { terminated } => {
                if !terminated {
                    errors.push(no_end_quote('"', "C string"));
                } else {
                    let body = &text[2..];
                    let body = &body[..body.rfind('"').unwrap_or(body.len())];
                    escape::unescape_str(body, escape::Mode::CStr, &mut errors);
                }
                C_STRING
            }
            Lit::RawStr { valid } => {
                if !valid {
                    errors.push(invalid_raw.into());
                }
                STRING
            }
            Lit::RawByteStr { valid } => {
                if !valid {
                    errors.push(invalid_raw.into());
                }
                BYTE_STRING
            }
            Lit::RawCStr { valid } => {
                if !valid {
                    errors.push(invalid_raw.into());
                }
                C_STRING
            }
        };
        self.push(kind, len, errors);
    }
}

fn comment_kind(doc: Doc) -> SyntaxKind {
    match doc {
        Doc::Outer => OUTER_DOC_COMMENT,
        Doc::Inner => INNER_DOC_COMMENT,
        Doc::None => COMMENT,
    }
}

fn no_end_quote(c: char, kind: &str) -> String {
    format!("Missing trailing `{c}` symbol to terminate the {kind} literal")
}

/// Escape validation for literals, following the `rustc-literal-escaper` crate's rules and
/// rust-analyzer's error messages (`lexed_str.rs`, `err_to_msg`).
mod escape {
    #[derive(Clone, Copy, PartialEq, Eq)]
    pub(super) enum Mode {
        Char,
        Byte,
        Str,
        ByteStr,
        CStr,
    }

    impl Mode {
        fn allow_unicode_chars(self) -> bool {
            !matches!(self, Mode::Byte | Mode::ByteStr)
        }
        fn allow_unicode_escapes(self) -> bool {
            !matches!(self, Mode::Byte | Mode::ByteStr)
        }
        fn allow_high_bytes(self) -> bool {
            matches!(self, Mode::Byte | Mode::ByteStr | Mode::CStr)
        }
    }

    #[derive(Clone, Copy, PartialEq, Eq)]
    pub(super) enum Error {
        ZeroChars,
        MoreThanOneChar,
        LoneSlash,
        InvalidEscape,
        BareCarriageReturn,
        EscapeOnlyChar,
        TooShortHexEscape,
        InvalidCharInHexEscape,
        OutOfRangeHexEscape,
        NoBraceInUnicodeEscape,
        InvalidCharInUnicodeEscape,
        EmptyUnicodeEscape,
        UnclosedUnicodeEscape,
        LeadingUnderscoreUnicodeEscape,
        OverlongUnicodeEscape,
        LoneSurrogateUnicodeEscape,
        OutOfRangeUnicodeEscape,
        UnicodeEscapeInByte,
        NonAsciiCharInByte,
        NulInCStr,
    }

    pub(super) fn message(e: Error, mode: Mode) -> &'static str {
        match e {
            Error::ZeroChars => "empty character literal",
            Error::MoreThanOneChar => "character literal may only contain one codepoint",
            Error::LoneSlash => "",
            Error::InvalidEscape if matches!(mode, Mode::Byte | Mode::ByteStr) => {
                "unknown byte escape"
            }
            Error::InvalidEscape => "unknown character escape",
            Error::BareCarriageReturn => "",
            Error::EscapeOnlyChar if mode == Mode::Byte => "byte constant must be escaped",
            Error::EscapeOnlyChar => "character constant must be escaped",
            Error::TooShortHexEscape => "numeric character escape is too short",
            Error::InvalidCharInHexEscape => "invalid character in numeric character escape",
            Error::OutOfRangeHexEscape => "out of range hex escape",
            Error::NoBraceInUnicodeEscape => "incorrect unicode escape sequence",
            Error::InvalidCharInUnicodeEscape => "invalid character in unicode escape",
            Error::EmptyUnicodeEscape => "empty unicode escape",
            Error::UnclosedUnicodeEscape => "unterminated unicode escape",
            Error::LeadingUnderscoreUnicodeEscape => "invalid start of unicode escape",
            Error::OverlongUnicodeEscape => "overlong unicode escape",
            Error::LoneSurrogateUnicodeEscape => "invalid unicode character escape",
            Error::OutOfRangeUnicodeEscape => "invalid unicode character escape",
            Error::UnicodeEscapeInByte => "unicode escape in byte string",
            Error::NonAsciiCharInByte if mode == Mode::Byte => {
                "non-ASCII character in byte literal"
            }
            Error::NonAsciiCharInByte if mode == Mode::ByteStr => {
                "non-ASCII character in byte string literal"
            }
            Error::NonAsciiCharInByte => "non-ASCII character in raw byte string literal",
            Error::NulInCStr => "null character in C string literal",
        }
    }

    type Chars<'a> = std::iter::Peekable<std::str::Chars<'a>>;

    /// Validates the body of a char or byte literal (without quotes).
    pub(super) fn unescape_char(src: &str, mode: Mode) -> Result<u32, Error> {
        let mut chars = src.chars().peekable();
        let c = chars.next().ok_or(Error::ZeroChars)?;
        let res = match c {
            '\\' => scan_escape(&mut chars, mode)?,
            '\n' | '\t' | '\'' => return Err(Error::EscapeOnlyChar),
            '\r' => return Err(Error::BareCarriageReturn),
            _ => ascii_check(c, mode)?,
        };
        if chars.next().is_some() {
            return Err(Error::MoreThanOneChar);
        }
        Ok(res)
    }

    /// Validates the body of a string literal (without quotes), pushing one message per error.
    pub(super) fn unescape_str(src: &str, mode: Mode, errors: &mut Vec<String>) {
        let mut chars = src.chars().peekable();
        while let Some(c) = chars.next() {
            let res = match c {
                '\\' => {
                    if chars.peek() == Some(&'\n') {
                        while chars
                            .peek()
                            .is_some_and(|c| matches!(c, ' ' | '\t' | '\n' | '\r'))
                        {
                            chars.next();
                        }
                        continue;
                    }
                    scan_escape(&mut chars, mode)
                }
                '"' => Err(Error::EscapeOnlyChar),
                '\r' => Err(Error::BareCarriageReturn),
                _ => ascii_check(c, mode),
            };
            let res = match res {
                Ok(0) if mode == Mode::CStr => Err(Error::NulInCStr),
                other => other,
            };
            if let Err(e) = res {
                errors.push(message(e, mode).into());
            }
        }
    }

    fn ascii_check(c: char, mode: Mode) -> Result<u32, Error> {
        if mode.allow_unicode_chars() || c.is_ascii() {
            Ok(c as u32)
        } else {
            Err(Error::NonAsciiCharInByte)
        }
    }

    fn scan_escape(chars: &mut Chars<'_>, mode: Mode) -> Result<u32, Error> {
        let c = chars.next().ok_or(Error::LoneSlash)?;
        Ok(match c {
            '"' => '"' as u32,
            'n' => '\n' as u32,
            'r' => '\r' as u32,
            't' => '\t' as u32,
            '\\' => '\\' as u32,
            '\'' => '\'' as u32,
            '0' => 0,
            'x' => {
                let hi = chars.next().ok_or(Error::TooShortHexEscape)?;
                let hi = hi.to_digit(16).ok_or(Error::InvalidCharInHexEscape)?;
                let lo = chars.next().ok_or(Error::TooShortHexEscape)?;
                let lo = lo.to_digit(16).ok_or(Error::InvalidCharInHexEscape)?;
                let value = hi * 16 + lo;
                if !mode.allow_high_bytes() && value > 0x7F {
                    return Err(Error::OutOfRangeHexEscape);
                }
                value
            }
            'u' => scan_unicode(chars, mode.allow_unicode_escapes())?,
            _ => return Err(Error::InvalidEscape),
        })
    }

    fn scan_unicode(chars: &mut Chars<'_>, allow_unicode_escapes: bool) -> Result<u32, Error> {
        if chars.next() != Some('{') {
            return Err(Error::NoBraceInUnicodeEscape);
        }
        let mut n_digits = 1;
        let mut value: u32 = match chars.next().ok_or(Error::UnclosedUnicodeEscape)? {
            '_' => return Err(Error::LeadingUnderscoreUnicodeEscape),
            '}' => return Err(Error::EmptyUnicodeEscape),
            c => c.to_digit(16).ok_or(Error::InvalidCharInUnicodeEscape)?,
        };
        loop {
            match chars.next() {
                None => return Err(Error::UnclosedUnicodeEscape),
                Some('_') => continue,
                Some('}') => {
                    if n_digits > 6 {
                        return Err(Error::OverlongUnicodeEscape);
                    }
                    if !allow_unicode_escapes {
                        return Err(Error::UnicodeEscapeInByte);
                    }
                    return match char::from_u32(value) {
                        Some(c) => Ok(c as u32),
                        None if value > 0x10FFFF => Err(Error::OutOfRangeUnicodeEscape),
                        None => Err(Error::LoneSurrogateUnicodeEscape),
                    };
                }
                Some(c) => {
                    let digit = c.to_digit(16).ok_or(Error::InvalidCharInUnicodeEscape)?;
                    n_digits += 1;
                    if n_digits > 6 {
                        continue;
                    }
                    value = value * 16 + digit;
                }
            }
        }
    }
}
