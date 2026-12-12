//! Native rules over flows ([`crate::flow`]).
//!
//! A flow rule visits `SOURCE_FILE` once per file, builds the file's flows and matches steps by
//! name, so that every spelling of a call chain is caught by one predicate.

use crate::engine::rules::{Check, Ctx, Rule};
use crate::engine::syntax_api::{NodeId, kinds};
use crate::engine::{Diagnostic, FixKind, Needs, RuleMeta, Severity, Span};
use crate::flow::{self, named};

pub const FLOW_DEMO_MAP_UNWRAP: &str = "nlint/flow-demo-map-unwrap";

/// The flow rules, in registration order.
pub fn rules() -> Vec<Rule> {
    vec![Rule {
        meta: RuleMeta {
            name: FLOW_DEMO_MAP_UNWRAP.to_string(),
            group: "flow-demo".to_string(),
            default_severity: Severity::Off,
            fix: FixKind::None,
            needs: Needs {
                types: false,
                flows: true,
            },
            kinds: vec![kinds::SOURCE_FILE],
            replaced_by: None,
            docs: "Demonstrates flows: a step named `map` followed directly by a step named \
                   `unwrap`, however it is spelled (`opt.map(f).unwrap()`, \
                   `Option::map(opt, f).unwrap()`, `unwrap(map(opt, f))`). Off by default."
                .to_string(),
        },
        check: Check::Node(map_unwrap),
    }]
}

/// `map` directly followed by `unwrap` in any flow of the file. Reported over both steps.
fn map_unwrap(ctx: &Ctx<'_>, _file: NodeId, out: &mut Vec<Diagnostic>) {
    for f in flow::flows(ctx.tree) {
        for seq in f.find_sequences(&[&named("map"), &named("unwrap")]) {
            let steps = f.sequence_steps(seq);
            let span = Span {
                start: steps.iter().map(|s| s.span.start).min().unwrap_or(0),
                end: steps.iter().map(|s| s.span.end).max().unwrap_or(0),
            };
            out.push(ctx.diagnostic(
                span,
                "`map` followed by `unwrap` (flow demo rule)".to_string(),
            ));
        }
    }
}
