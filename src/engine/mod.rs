//! Rule registry, dispatch, directives, severity, fixer and output. Implemented in M2.

use crate::syntax::Kind;

/// A byte range in UTF-8 source, `start..end`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Span {
    pub start: u32,
    pub end: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Severity {
    Off,
    Warn,
    Error,
}

/// Replace `span` with `text`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Edit {
    pub span: Span,
    pub text: String,
}

/// A set of edits applied together.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Fix {
    pub message: String,
    pub edits: Vec<Edit>,
}

/// A secondary span with its own message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Label {
    pub span: Span,
    pub message: String,
}

/// What a rule reports. Severity and directives are applied by the engine afterwards.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Diagnostic {
    pub rule: String,
    pub span: Span,
    pub message: String,
    pub labels: Vec<Label>,
    pub fix: Option<Fix>,
    pub suggestions: Vec<Fix>,
}

/// Which kind of fix a rule may offer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FixKind {
    None,
    Fix,
    Suggestion,
    Dangerous,
}

/// Extra inputs a rule needs beyond the syntax tree.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Needs {
    pub types: bool,
    pub flows: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RuleMeta {
    pub name: String,
    pub group: String,
    pub default_severity: Severity,
    pub fix: FixKind,
    pub needs: Needs,
    /// Node kinds the rule visits. The rule is skipped when none are present.
    pub kinds: Vec<Kind>,
    pub replaced_by: Option<String>,
    pub docs: String,
}
