//! Flows: call chains normalised into a subject plus ordered steps.
//!
//! One shape for "a value passed through calls", however the source spells it, so that one rule
//! catches every spelling. `x.iter().map(f).collect()`, `Iterator::map(x.iter(), f).collect()` and
//! `collect(map(iter(x), f))` all become subject `x` with steps `iter`, `map [f]`, `collect`.
//! This follows the piping-flow model of the Effect language service
//! (`internal/typeparser/piping_flow.go` and `docs/agents/piping-flows.md` in the public
//! Effect-TS/tsgo repository, not this one): a subject, ordered steps, `matches_prefix` /
//! `matches_exactly` / `find_sequences`, and a written list of what never becomes a step. See `README.md` in this directory for that list and the known gaps.
//!
//! Flows need no types. They are built from whatever tree is passed: the engine and the plugin host pass
//! the main tree with the macro overlay spliced in ([`crate::syntax::Overlay::merged`]), so flows inside
//! `vec![...]` and other parsed macro arguments are found too.

pub mod dev;

use crate::syntax::{Element, NodeId, SyntaxKind, Tree};
use std::ops::Range;

/// How a step was spelled in the source.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum StepKind {
    /// `x.f(a)`: the receiver is the input.
    Method,
    /// `T::f(x, a)`: a call through a type or trait. The qualifier's last segment is `Self`, a
    /// `<T as Trait>` anchor, a primitive type or starts with an upper-case letter. The first
    /// argument is the input.
    Path,
    /// `f(x, a)` or `mem::f(x, a)`: a free function, unqualified or qualified by a module path.
    /// The first argument is the input.
    Call,
    /// `x?`.
    Try,
    /// `x.await`.
    Await,
}

impl StepKind {
    pub fn as_str(self) -> &'static str {
        match self {
            StepKind::Method => "method",
            StepKind::Path => "path",
            StepKind::Call => "call",
            StepKind::Try => "try",
            StepKind::Await => "await",
        }
    }
}

/// One step of a flow.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Step<'t> {
    pub kind: StepKind,
    /// The expression node of this step (`METHOD_CALL_EXPR`, `CALL_EXPR`, `TRY_EXPR`,
    /// `AWAIT_EXPR`). Its input is inside it.
    pub node: NodeId,
    /// The called function's name: the method name, the last segment of the callee path, `?`
    /// for [`StepKind::Try`] and `await` for [`StepKind::Await`].
    pub name: &'t str,
    /// The callee as written: `map`, `Iterator::map`, `<T as Iterator>::map::<A>`; `?` and
    /// `await` for the operators.
    pub callee: &'t str,
    /// The arguments other than the input, in order. Closures are arguments, never steps.
    pub args: Vec<NodeId>,
    /// The turbofish of the method or function name (`::<T>` in `x.f::<T>()` and
    /// `T::f::<U>(x)`), a `GENERIC_ARG_LIST` with its `::`. `None` for the operators and when the
    /// type arguments belong to the qualifier (`Vec::<u8>::len(&v)`).
    pub type_args: Option<NodeId>,
    /// The part of the source that is this step, in UTF-8 bytes: from the method name to the
    /// end of the call (`map(f)` in `x.map(f)`), the whole call for path and free calls, the
    /// `?` token, and `.await`.
    pub span: Range<u32>,
}

/// A subject followed by at least one step.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Flow<'t> {
    /// The outermost expression of the flow: the last step's node.
    pub root: NodeId,
    /// The expression the steps start from, with parentheses, `&`, `&mut`, `&raw` and `*`
    /// removed.
    pub subject: NodeId,
    /// Steps in the order they apply to the subject.
    pub steps: Vec<Step<'t>>,
}

/// A run of consecutive steps matched by [`Flow::find_sequences`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Sequence {
    /// Index of the first matched step.
    pub start: usize,
    /// Number of matched steps.
    pub len: usize,
}

/// A predicate over one step.
pub type StepPredicate<'p> = &'p dyn Fn(&Step<'_>) -> bool;

impl<'t> Flow<'t> {
    /// The subject and the first steps match; more steps may follow. With no step predicates
    /// only the subject is checked.
    pub fn matches_prefix(
        &self,
        subject: impl Fn(NodeId) -> bool,
        steps: &[StepPredicate],
    ) -> bool {
        self.matches_shape(false, subject, steps)
    }

    /// The subject and every step match, and there are exactly as many steps as predicates.
    pub fn matches_exactly(
        &self,
        subject: impl Fn(NodeId) -> bool,
        steps: &[StepPredicate],
    ) -> bool {
        self.matches_shape(true, subject, steps)
    }

    fn matches_shape(
        &self,
        exact: bool,
        subject: impl Fn(NodeId) -> bool,
        steps: &[StepPredicate],
    ) -> bool {
        if self.steps.len() < steps.len() || exact && self.steps.len() != steps.len() {
            return false;
        }
        subject(self.subject) && steps.iter().zip(&self.steps).all(|(p, s)| p(s))
    }

    /// Every run of consecutive steps matching `steps` in order, overlaps included, by start
    /// index. Empty when `steps` is empty.
    pub fn find_sequences(&self, steps: &[StepPredicate]) -> Vec<Sequence> {
        if steps.is_empty() || steps.len() > self.steps.len() {
            return Vec::new();
        }
        (0..=self.steps.len() - steps.len())
            .filter(|&start| steps.iter().zip(&self.steps[start..]).all(|(p, s)| p(s)))
            .map(|start| Sequence {
                start,
                len: steps.len(),
            })
            .collect()
    }

    /// The steps of a matched sequence.
    pub fn sequence_steps(&self, seq: Sequence) -> &[Step<'t>] {
        &self.steps[seq.start..seq.start + seq.len]
    }
}

/// A predicate: the step's [`Step::name`] is `name`, whatever its kind.
pub fn named(name: &str) -> impl Fn(&Step<'_>) -> bool + '_ {
    move |s| s.name == name
}

/// A predicate: the step has `kind`.
pub fn of_kind(kind: StepKind) -> impl Fn(&Step<'_>) -> bool {
    move |s| s.kind == kind
}

/// Every flow of `tree`, in pre-order of their root nodes. Each step node belongs to exactly
/// one flow, and only maximal flows are returned: in `a.b().c()` there is one flow with two
/// steps, not also one for `a.b()`. Flows nested in arguments (`x.map(|v| v.f().g())`) and in
/// the subject's own sub-expressions are separate flows.
pub fn flows(tree: &Tree) -> Vec<Flow<'_>> {
    let mut out = Vec::new();
    for i in 0..tree.node_count() as u32 {
        let node = NodeId(i);
        if !is_step_kind(tree.syntax_kind(node)) {
            continue;
        }
        if let Some(flow) = flow_at(tree, node) {
            out.push(flow);
        }
    }
    out
}

/// The maximal flow rooted at `node`: `None` when `node` is not a step, or when it is the input
/// of an enclosing step (then it belongs to that step's flow).
pub fn flow_at(tree: &Tree, node: NodeId) -> Option<Flow<'_>> {
    if consumed(tree, node) {
        return None;
    }
    longest_flow_at(tree, node)
}

/// The longest flow whose last step is `node`, even when `node` is the input of an enclosing
/// step (as Effect's `LongestPipingFlowAt`). `None` when `node` is not a step.
pub fn longest_flow_at(tree: &Tree, node: NodeId) -> Option<Flow<'_>> {
    let mut steps = Vec::new();
    let mut cur = node;
    while let Some((step, input)) = step_at(tree, cur) {
        steps.push(step);
        cur = input;
    }
    if steps.is_empty() {
        return None;
    }
    steps.reverse();
    Some(Flow {
        root: node,
        subject: cur,
        steps,
    })
}

fn is_step_kind(kind: SyntaxKind) -> bool {
    matches!(
        kind,
        SyntaxKind::METHOD_CALL_EXPR
            | SyntaxKind::CALL_EXPR
            | SyntaxKind::TRY_EXPR
            | SyntaxKind::AWAIT_EXPR
    )
}

/// Whether `node` (a step) is the input of an enclosing step, looking through parentheses,
/// references and dereferences.
fn consumed(tree: &Tree, node: NodeId) -> bool {
    let mut outer = node;
    while let Some(p) = tree.parent(outer) {
        if !is_transparent(tree, p) {
            break;
        }
        outer = p;
    }
    let Some(mut parent) = tree.parent(outer) else {
        return false;
    };
    if tree.syntax_kind(parent) == SyntaxKind::ARG_LIST {
        match tree.parent(parent) {
            Some(call) => parent = call,
            None => return false,
        }
    }
    step_at(tree, parent).is_some_and(|(_, input)| input == node)
}

/// Whether a flow looks through `node` to its operand: parentheses, `&`, `&mut`, `&raw` and `*`.
/// `-` and `!` compute a new value, so they end a flow.
fn is_transparent(tree: &Tree, node: NodeId) -> bool {
    match tree.syntax_kind(node) {
        SyntaxKind::PAREN_EXPR | SyntaxKind::REF_EXPR => true,
        SyntaxKind::PREFIX_EXPR => tree.child_token(node, SyntaxKind::STAR).is_some(),
        _ => false,
    }
}

/// The input as a flow sees it: `((x))`, `&mut x` and `&*x` give `x`.
fn input_expr(tree: &Tree, mut node: NodeId) -> NodeId {
    while is_transparent(tree, node) {
        match tree
            .child_nodes(node)
            .find(|&c| tree.syntax_kind(c) != SyntaxKind::ATTR)
        {
            Some(inner) => node = inner,
            None => break,
        }
    }
    node
}

/// The step at `node` and its input expression (see [`input_expr`]), if `node` is a step.
fn step_at(tree: &Tree, node: NodeId) -> Option<(Step<'_>, NodeId)> {
    match tree.syntax_kind(node) {
        SyntaxKind::METHOD_CALL_EXPR => method_step(tree, node),
        SyntaxKind::CALL_EXPR => call_step(tree, node),
        SyntaxKind::TRY_EXPR => operator_step(tree, node, StepKind::Try),
        SyntaxKind::AWAIT_EXPR => operator_step(tree, node, StepKind::Await),
        _ => None,
    }
}

fn token_span(tree: &Tree, tok: u32) -> Range<u32> {
    let r = tree.token_range(tok);
    r.start as u32..r.end as u32
}

fn node_span(tree: &Tree, node: NodeId) -> Range<u32> {
    let r = tree.range(node);
    r.start as u32..r.end as u32
}

fn text(tree: &Tree, span: Range<u32>) -> &str {
    &tree.source[span.start as usize..span.end as usize]
}

/// `receiver.name::<T>(args)`.
fn method_step(tree: &Tree, node: NodeId) -> Option<(Step<'_>, NodeId)> {
    let mut children = tree.child_nodes(node);
    let receiver = children.next()?;
    // One pass over the rest: `NAME_REF`, then an optional `GENERIC_ARG_LIST`, then `ARG_LIST`.
    let (mut name, mut type_args, mut arg_list) = (None, None, None);
    for c in children {
        match tree.syntax_kind(c) {
            SyntaxKind::NAME_REF if name.is_none() => name = Some(c),
            SyntaxKind::GENERIC_ARG_LIST if type_args.is_none() => type_args = Some(c),
            SyntaxKind::ARG_LIST if arg_list.is_none() => arg_list = Some(c),
            _ => {}
        }
    }
    let (name, arg_list) = (name?, arg_list?);
    let name_span = node_span(tree, name);
    let name_text = text(tree, name_span.clone());
    let step = Step {
        kind: StepKind::Method,
        node,
        name: name_text,
        callee: name_text,
        args: tree.child_nodes(arg_list).collect(),
        type_args,
        span: name_span.start..node_span(tree, node).end,
    };
    Some((step, input_expr(tree, receiver)))
}

/// `f(x, args)` or `T::f(x, args)`: the first argument is the input.
fn call_step(tree: &Tree, node: NodeId) -> Option<(Step<'_>, NodeId)> {
    let callee = tree.child_nodes(node).next()?;
    if tree.syntax_kind(callee) != SyntaxKind::PATH_EXPR {
        return None;
    }
    let path = tree.child_of_kind(callee, SyntaxKind::PATH)?;
    let segment = tree.child_of_kind(path, SyntaxKind::PATH_SEGMENT)?;
    let name = tree.child_of_kind(segment, SyntaxKind::NAME_REF)?;
    let name_text = text(tree, node_span(tree, name));
    // Tuple-struct and enum-variant constructors (`Some(x)`, `Ok(x)`, `Wrapper(x)`) are not
    // calls of functions; by naming convention they start with an upper-case letter.
    if !name_text.starts_with(|c: char| c.is_lowercase() || c == '_') {
        return None;
    }
    let kind = match tree.child_of_kind(path, SyntaxKind::PATH) {
        Some(qualifier) if type_qualified(tree, qualifier) => StepKind::Path,
        _ => StepKind::Call,
    };
    let arg_list = tree.child_of_kind(node, SyntaxKind::ARG_LIST)?;
    let mut args = tree.child_nodes(arg_list);
    let input = args.next()?;
    let step = Step {
        kind,
        node,
        name: name_text,
        callee: text(tree, node_span(tree, callee)),
        args: args.collect(),
        type_args: tree.child_of_kind(segment, SyntaxKind::GENERIC_ARG_LIST),
        span: node_span(tree, node),
    };
    Some((step, input_expr(tree, input)))
}

/// The primitive types, which name a type in lower case (`u8::from(x)`, `str::len(s)`).
const PRIMITIVES: [&str; 19] = [
    "char", "bool", "str", "isize", "i8", "i16", "i32", "i64", "i128", "usize", "u8", "u16", "u32",
    "u64", "u128", "f16", "f32", "f64", "f128",
];

/// Whether the callee's qualifier names a type or trait rather than a module, by naming
/// convention: its last segment is `Self`, a `<T as Trait>` anchor, a primitive type, or starts
/// with an upper-case letter. `mem::drop`, `self::f` and `crate::util::f` name modules.
fn type_qualified(tree: &Tree, qualifier: NodeId) -> bool {
    let Some(segment) = tree.child_of_kind(qualifier, SyntaxKind::PATH_SEGMENT) else {
        return true;
    };
    let Some(name) = tree.child_of_kind(segment, SyntaxKind::NAME_REF) else {
        return true;
    };
    let name = tree.text(name);
    name == "Self" || name.starts_with(char::is_uppercase) || PRIMITIVES.contains(&name)
}

/// `x?` and `x.await`.
fn operator_step(tree: &Tree, node: NodeId, kind: StepKind) -> Option<(Step<'_>, NodeId)> {
    let input = tree.child_nodes(node).next()?;
    let (start_kind, name) = match kind {
        StepKind::Try => (SyntaxKind::QUESTION, "?"),
        _ => (SyntaxKind::DOT, "await"),
    };
    // The operator tokens come after the input, so search the direct child tokens.
    let start = tree.children(node).find_map(|e| match e {
        Element::Token(t) if tree.token_kind(t) == start_kind => Some(t),
        _ => None,
    })?;
    let step = Step {
        kind,
        node,
        name,
        callee: name,
        args: Vec::new(),
        type_args: None,
        span: token_span(tree, start).start..node_span(tree, node).end,
    };
    Some((step, input_expr(tree, input)))
}
