//! Type information for type-aware rules: the [`TypeBackend`] trait, the rust-analyzer
//! backend and [`NoTypes`].

pub mod dev;
mod rust_analyzer;
pub mod text;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

pub use rust_analyzer::{Options, RustAnalyzer};

use crate::engine::Span;

/// Says that the language server has a client message waiting, so that a backend can give up
/// a batch of answers early (`nlint lsp`). Two shared counters: the thread that reads the
/// client bumps `arrived` before it queues a message, the loop bumps `taken` for each one it
/// takes. Clones share the counters.
#[derive(Clone, Debug, Default)]
pub struct Interrupt {
    arrived: Arc<AtomicUsize>,
    taken: Arc<AtomicUsize>,
}

impl Interrupt {
    /// A message is about to be queued.
    pub fn arrive(&self) {
        self.arrived.fetch_add(1, Ordering::SeqCst);
    }

    /// A queued message was taken.
    pub fn take(&self) {
        self.taken.fetch_add(1, Ordering::SeqCst);
    }

    /// Whether a message is waiting.
    pub fn is_set(&self) -> bool {
        self.arrived.load(Ordering::SeqCst) != self.taken.load(Ordering::SeqCst)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Readiness {
    Ready,
    /// Still indexing. Answers must not be trusted yet.
    Loading,
    /// Usable, but the backend reported an error.
    Degraded(String),
    /// No backend. Type-aware rules are skipped with a note.
    Unavailable(String),
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Query {
    TypeOf(Span),
    /// Where the type of the expression at `span` is defined, with its canonical path.
    TypeDefinition(Span),
    Definition(Span),
    Implementations(Span),
    /// Does the type of the expression at `span` implement `trait_path`?
    Implements {
        span: Span,
        trait_path: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Location {
    pub file: PathBuf,
    pub span: Span,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Answer {
    Type(String),
    /// The named type that an expression's type is (references and pointers are looked
    /// through; for a generic type, the outer one): its path (`alloc::vec::Vec`) and the
    /// location of its name. None for tuples, arrays, slices, closures and `impl`/`dyn` types.
    TypeDefinition {
        path: String,
        location: Location,
    },
    Locations(Vec<Location>),
    Holds,
    NotProven,
    Invalid,
    Unknown,
}

pub trait TypeBackend {
    /// Whether answers can be trusted. Asked when the backend starts and again after each
    /// file, so a backend that stops during the run must say so here.
    fn readiness(&mut self) -> Readiness;
    /// The text of `file` that the following `prefetch` and `query` calls are about. Called
    /// before every lint pass, so during `nlint fix` answers are about the text being fixed.
    fn open(&mut self, _file: &Path, _text: &str) {}
    /// Sends `queries` ahead of time so that later [`TypeBackend::query`] calls hit a cache.
    fn prefetch(&mut self, file: &Path, queries: &[Query]);
    fn query(&mut self, file: &Path, query: &Query) -> Answer;
    /// No more queries about `file` are expected for now: forget the text given to
    /// [`TypeBackend::open`] (a later `open` gives it again).
    fn done(&mut self, _file: &Path) {}
    /// How many queries were answered as unknown because the backend did not answer in time.
    fn timed_out(&self) -> usize {
        0
    }
}

/// The backend used when no type information is available.
#[derive(Clone, Copy, Debug, Default)]
pub struct NoTypes;

impl TypeBackend for NoTypes {
    fn readiness(&mut self) -> Readiness {
        Readiness::Unavailable("no type backend configured".to_string())
    }

    fn prefetch(&mut self, _file: &Path, _queries: &[Query]) {}

    fn query(&mut self, _file: &Path, _query: &Query) -> Answer {
        Answer::Unknown
    }
}
