//! Type information for type-aware rules. The rust-analyzer backend lands in M6.

use std::path::{Path, PathBuf};

use crate::engine::Span;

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
    Locations(Vec<Location>),
    Holds,
    NotProven,
    Invalid,
    Unknown,
}

pub trait TypeBackend {
    fn readiness(&mut self) -> Readiness;
    /// Sends `queries` ahead of time so that later [`TypeBackend::query`] calls hit a cache.
    fn prefetch(&mut self, file: &Path, queries: &[Query]);
    fn query(&mut self, file: &Path, query: &Query) -> Answer;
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
