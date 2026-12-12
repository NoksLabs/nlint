//! Shared JSON value, parser and writer (JSONC for config). Implemented in M6.

/// A JSON value. Object members keep their source order.
#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Null,
    Bool(bool),
    Number(f64),
    String(String),
    Array(Vec<Value>),
    Object(Vec<(String, Value)>),
}
