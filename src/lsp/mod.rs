//! `Content-Length` framing over a byte stream, shared by the rust-analyzer client and
//! the plugin host. Implemented in M6.

use std::io::{self, BufRead, Write};

/// Reads and writes `Content-Length: N\r\n\r\n<body>` messages.
pub struct Framing<R, W> {
    pub reader: R,
    pub writer: W,
}

impl<R: BufRead, W: Write> Framing<R, W> {
    pub fn new(reader: R, writer: W) -> Self {
        Framing { reader, writer }
    }

    /// Reads one message body. `Ok(None)` at end of stream.
    pub fn read(&mut self) -> io::Result<Option<Vec<u8>>> {
        Err(not_implemented())
    }

    /// Writes one message body with its header and flushes.
    pub fn write(&mut self, _body: &[u8]) -> io::Result<()> {
        Err(not_implemented())
    }
}

fn not_implemented() -> io::Error {
    io::Error::new(io::ErrorKind::Unsupported, "lsp framing is not implemented")
}
