//! Semantic analysis: formal equivalence proving (`diff`), dead-rule linting (`lint`),
//! and step-by-step path tracing (`explain`).

pub mod diff;
pub mod explain;
pub mod lint;

pub use diff::{
    DEFAULT_WITNESS_LIMIT, DiffOptions, DiffReport, DiffStats, SetRelation, Verdict, WitnessDetail,
    compare_rules,
};
pub use explain::{ExplainReport, PrunedAncestor, RuleRef, StepEffect, TraceStep, explain_path};
pub use lint::{IssueKind, LintIssue, LintOptions, LintReport, LintStats, Severity, lint_rules};
