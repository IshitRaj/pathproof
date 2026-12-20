#![forbid(unsafe_code)]
#![deny(clippy::unwrap_used, clippy::expect_used)]

//! `pathproof`: formal equivalence prover, dead-rule linter, and path tracer
//! for `.gitignore`, `.dockerignore`, and CI glob rule files.

pub mod analysis;
pub mod automata;
pub mod cli;
pub mod dialect;
pub mod error;
pub mod pattern;
pub mod reference;
pub mod ui;

pub use analysis::{
    DEFAULT_WITNESS_LIMIT, DiffOptions, DiffReport, DiffStats, ExplainReport, IssueKind, LintIssue,
    LintOptions, LintReport, LintStats, PrunedAncestor, RuleRef, SetRelation, Severity, StepEffect,
    TraceStep, Verdict, WitnessDetail, compare_rules, explain_path, lint_rules,
};
pub use automata::{Alphabet, CompiledRuleSet, Dfa, Nfa, compile_ruleset};
pub use dialect::Dialect;
pub use error::{PathProofError, Result};
pub use pattern::{
    Atom, CharClass, CharRange, ParseOptions, Pattern, Rule, RuleSet, SyntaxWarning, WarningKind,
};
pub use reference::{
    eval_path, is_excluded, pattern_matches, validate_relative_path,
    validate_relative_path_with_space,
};
pub use ui::{
    DfaGraph, GraphEdge, GraphNode, MAX_GRAPH_NODES, ServerConfig, ServerShutdown, WorkbenchServer,
    export_dfa_graph, export_ruleset_graph,
};

/// Crate version reported by CLI and web workbench diagnostics.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Default maximum DFA state budget before returning [`PathProofError::StateBudgetExceeded`].
pub const DEFAULT_MAX_STATES: usize = 100_000;

#[cfg(test)]
mod tests {
    use super::VERSION;

    #[test]
    fn version_is_non_empty() {
        assert!(!VERSION.is_empty());
    }
}
