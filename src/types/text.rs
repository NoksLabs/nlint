//! Conversions between UTF-8 byte offsets and LSP positions, and between paths and
//! `file://` URIs.

use std::path::{Path, PathBuf};

/// The position encoding negotiated with the server.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Encoding {
    /// `character` counts UTF-8 bytes. Offered by rust-analyzer when the client asks.
    Utf8,
    /// `character` counts UTF-16 code units. The LSP default.
    Utf16,
}

impl Encoding {
    pub fn name(self) -> &'static str {
        match self {
            Encoding::Utf8 => "utf-8",
            Encoding::Utf16 => "utf-16",
        }
    }
}

/// Line starts of a text, for offset and position conversion. Lines end at `\n`; a `\r`
/// before it stays part of the line, which does not change any position before it.
#[derive(Clone, Debug)]
pub struct LineIndex {
    starts: Vec<u32>,
}

impl LineIndex {
    pub fn new(text: &str) -> LineIndex {
        let mut starts = vec![0];
        starts.extend(
            text.bytes()
                .enumerate()
                .filter(|&(_, b)| b == b'\n')
                .map(|(i, _)| i as u32 + 1),
        );
        LineIndex { starts }
    }

    /// The LSP `(line, character)` of byte `offset`. Offsets past the end clamp to the end,
    /// and offsets inside a UTF-8 sequence round down to its start.
    pub fn position(&self, text: &str, offset: u32, enc: Encoding) -> (u32, u32) {
        let mut offset = (offset as usize).min(text.len());
        while !text.is_char_boundary(offset) {
            offset -= 1;
        }
        let line = self.starts.partition_point(|&s| s as usize <= offset) - 1;
        let start = self.starts[line] as usize;
        let prefix = &text[start..offset];
        let character = match enc {
            Encoding::Utf8 => prefix.len(),
            Encoding::Utf16 => prefix.chars().map(char::len_utf16).sum(),
        };
        (line as u32, character as u32)
    }

    /// The byte offset of an LSP position, or `None` if the line does not exist. A
    /// `character` past the end of the line clamps to the line end, as LSP requires.
    pub fn offset(&self, text: &str, line: u32, character: u32, enc: Encoding) -> Option<u32> {
        let start = *self.starts.get(line as usize)? as usize;
        let end = self
            .starts
            .get(line as usize + 1)
            .map_or(text.len(), |&s| s as usize - 1);
        let line_text = &text[start..end];
        let within = match enc {
            Encoding::Utf8 => {
                let mut c = (character as usize).min(line_text.len());
                while !line_text.is_char_boundary(c) {
                    c -= 1;
                }
                c
            }
            Encoding::Utf16 => {
                let mut units = 0;
                let mut bytes = line_text.len();
                for (i, ch) in line_text.char_indices() {
                    if units >= character as usize {
                        bytes = i;
                        break;
                    }
                    units += ch.len_utf16();
                }
                bytes
            }
        };
        Some((start + within) as u32)
    }
}

/// A `file://` URI for an absolute path.
pub fn path_to_uri(path: &Path) -> String {
    let s = path.to_string_lossy().replace('\\', "/");
    let mut out = String::from("file://");
    // Windows paths (`C:/x`) need a leading slash: `file:///C:/x`.
    if !s.starts_with('/') {
        out.push('/');
    }
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~/:".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// The path of a `file://` URI, or `None` for another scheme.
pub fn uri_to_path(uri: &str) -> Option<PathBuf> {
    let rest = uri.strip_prefix("file://")?;
    // Skip an authority such as `localhost`.
    let rest = &rest[rest.find('/')?..];
    let bytes = rest.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && let (Some(hi), Some(lo)) = (hex(bytes.get(i + 1)), hex(bytes.get(i + 2)))
        {
            out.push(hi * 16 + lo);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    let mut s = String::from_utf8(out).ok()?;
    // `/C:/x` on Windows.
    if cfg!(windows) && s.len() >= 3 && s.as_bytes()[2] == b':' {
        s.remove(0);
    }
    Some(PathBuf::from(s))
}

fn hex(b: Option<&u8>) -> Option<u8> {
    let b = *b?;
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// An absolute, symlink-free path where possible. Strips the `\\?\` prefix that
/// `canonicalize` adds on Windows, which rust-analyzer does not expect.
pub fn normalize(path: &Path) -> PathBuf {
    let abs = match std::fs::canonicalize(path) {
        Ok(p) => p,
        Err(_) => std::env::current_dir().map_or(path.to_path_buf(), |d| d.join(path)),
    };
    let s = abs.to_string_lossy();
    match s.strip_prefix(r"\\?\") {
        Some(rest) if !rest.starts_with("UNC") => PathBuf::from(rest),
        _ => abs,
    }
}
