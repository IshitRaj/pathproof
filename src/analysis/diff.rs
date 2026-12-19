use std::time::Instant;

use serde::{Deserialize, Serialize};

use crate::DEFAULT_MAX_STATES;
use crate::analysis::explain::{ExplainReport, explain_path};
use crate::automata::{Alphabet, compile_ruleset, find_witnesses, shortest_witness};
use crate::dialect::Dialect;
use crate::error::{PathProofError, Result};
use crate::pattern::RuleSet;
use crate::reference;

/// Default maximum number of distinguishing witness paths returned per direction.
pub const DEFAULT_WITNESS_LIMIT: usize = 5;

/// Options controlling bounded equivalence proving and witness synthesis.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiffOptions {
    /// Maximum number of distinguishing witnesses to collect per direction.
    ///
    /// Setting this to `0` disables witness enumeration while still computing the exact
    /// equivalence verdict and set relation.
    pub witness_limit: usize,
    /// Hard upper bound on DFA states created in any single compilation or product pass.
    pub max_states: usize,
}

impl Default for DiffOptions {
    fn default() -> Self {
        Self {
            witness_limit: DEFAULT_WITNESS_LIMIT,
            max_states: DEFAULT_MAX_STATES,
        }
    }
}

/// High-level equivalence verdict produced by [`compare_rules`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    /// Both rule sets exclude the exact same set of relative file paths (`E_left == E_right`).
    Equivalent,
    /// At least one valid relative file path is handled differently by the two rule sets.
    NotEquivalent,
}

impl Verdict {
    /// Returns `true` when the two rule sets are proven equivalent.
    #[must_use]
    pub const fn is_equivalent(self) -> bool {
        matches!(self, Self::Equivalent)
    }
}

/// Exact set-theoretic relation between the excluded-file languages `E_left` and `E_right`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SetRelation {
    /// `E_left == E_right`.
    Equivalent,
    /// `E_left ⊂ E_right` (Right excludes every path Left excludes, plus strictly more).
    LeftSubsetOfRight,
    /// `E_right ⊂ E_left` (Left excludes every path Right excludes, plus strictly more).
    RightSubsetOfLeft,
    /// Neither set is a subset of the other (`E_left \ E_right ≠ ∅` and `E_right \ E_left ≠ ∅`).
    Incomparable,
}

/// Concrete distinguishing file path annotated with evaluation traces from both rule sets.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WitnessDetail {
    /// Normalized relative POSIX file path that separates the two rule sets.
    pub path: String,
    /// Step-by-step evaluation trace under the left rule set.
    pub left_trace: ExplainReport,
    /// Step-by-step evaluation trace under the right rule set.
    pub right_trace: ExplainReport,
}

/// Automaton size and timing diagnostics for a [`DiffReport`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiffStats {
    /// Number of compressed byte equivalence classes in the shared alphabet.
    pub alphabet_classes: usize,
    /// Number of states in the compiled left excluded-file DFA.
    pub left_states: usize,
    /// Number of states in the compiled right excluded-file DFA.
    pub right_states: usize,
    /// Number of states in the `E_left \ E_right` difference DFA.
    pub only_left_states: usize,
    /// Number of states in the `E_right \ E_left` difference DFA.
    pub only_right_states: usize,
    /// Wall-clock duration of the comparison in milliseconds.
    pub elapsed_ms: u64,
}

/// Complete equivalence proof report comparing two [`RuleSet`]s across all valid relative paths.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiffReport {
    /// Dialect of the left rule set.
    pub left_dialect: Dialect,
    /// Dialect of the right rule set.
    pub right_dialect: Dialect,
    /// High-level equivalence verdict (`Equivalent` vs `NotEquivalent`).
    pub verdict: Verdict,
    /// Exact set relation between `E_left` and `E_right`.
    pub relation: SetRelation,
    /// Distinguishing paths excluded by Left and included by Right (`E_left \ E_right`).
    pub only_left_witnesses: Vec<WitnessDetail>,
    /// Distinguishing paths excluded by Right and included by Left (`E_right \ E_left`).
    pub only_right_witnesses: Vec<WitnessDetail>,
    /// Automaton compilation stats and elapsed duration.
    pub stats: DiffStats,
}

impl DiffReport {
    /// Returns `true` when both rule sets are proven equivalent across all valid relative paths.
    #[must_use]
    pub const fn is_equivalent(&self) -> bool {
        self.verdict.is_equivalent()
    }
}

/// Compares `left` and `right` across the entire valid relative POSIX path universe,
/// supporting both same-dialect and cross-dialect comparisons.
///
/// Builds one shared compressed [`Alphabet`], compiles both rule sets under `options.max_states`,
/// checks exact language difference emptiness via [`shortest_witness`], synthesizes up to
/// `options.witness_limit` shortest witnesses per direction via [`find_witnesses`], and
/// self-verifies every witness against the independent [`crate::reference`] evaluator.
pub fn compare_rules(left: &RuleSet, right: &RuleSet, options: DiffOptions) -> Result<DiffReport> {
    let started = Instant::now();

    // Build a single shared alphabet so both compiled DFAs can be combined directly.
    let alphabet = Alphabet::from_rulesets(&[left, right]);
    let left_compiled = compile_ruleset(left, &alphabet, options.max_states)?;
    let right_compiled = compile_ruleset(right, &alphabet, options.max_states)?;

    let only_left_dfa = left_compiled
        .excluded_files
        .difference(&right_compiled.excluded_files, options.max_states)?;
    let only_right_dfa = right_compiled
        .excluded_files
        .difference(&left_compiled.excluded_files, options.max_states)?;

    // Determine exact emptiness directly via shortest_witness so witness_limit == 0
    // can never misclassify differing rule sets as Equivalent.
    let first_only_left = shortest_witness(&only_left_dfa, &alphabet);
    let first_only_right = shortest_witness(&only_right_dfa, &alphabet);

    if let Some(ref witness) = first_only_left {
        verify_witness_against_reference(left, right, witness, true)?;
    }
    if let Some(ref witness) = first_only_right {
        verify_witness_against_reference(left, right, witness, false)?;
    }

    let relation = match (first_only_left.is_some(), first_only_right.is_some()) {
        (false, false) => SetRelation::Equivalent,
        (false, true) => SetRelation::LeftSubsetOfRight,
        (true, false) => SetRelation::RightSubsetOfLeft,
        (true, true) => SetRelation::Incomparable,
    };
    let verdict = if relation == SetRelation::Equivalent {
        Verdict::Equivalent
    } else {
        Verdict::NotEquivalent
    };

    let only_left_paths = if first_only_left.is_some() {
        find_witnesses(&only_left_dfa, &alphabet, options.witness_limit)
    } else {
        Vec::new()
    };
    let only_right_paths = if first_only_right.is_some() {
        find_witnesses(&only_right_dfa, &alphabet, options.witness_limit)
    } else {
        Vec::new()
    };

    let only_left_witnesses = build_witness_details(left, right, only_left_paths, true)?;
    let only_right_witnesses = build_witness_details(left, right, only_right_paths, false)?;

    let elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);

    Ok(DiffReport {
        left_dialect: left.dialect,
        right_dialect: right.dialect,
        verdict,
        relation,
        only_left_witnesses,
        only_right_witnesses,
        stats: DiffStats {
            alphabet_classes: alphabet.num_classes(),
            left_states: left_compiled.excluded_files.state_count(),
            right_states: right_compiled.excluded_files.state_count(),
            only_left_states: only_left_dfa.state_count(),
            only_right_states: only_right_dfa.state_count(),
            elapsed_ms,
        },
    })
}

fn build_witness_details(
    left: &RuleSet,
    right: &RuleSet,
    paths: Vec<String>,
    expect_left_excluded: bool,
) -> Result<Vec<WitnessDetail>> {
    let mut details = Vec::with_capacity(paths.len());

    for path in paths {
        let left_trace = explain_path(left, &path).map_err(|err| {
            PathProofError::InternalInvariant(format!(
                "synthesized witness '{path}' failed left explain validation: {err}"
            ))
        })?;
        let right_trace = explain_path(right, &path).map_err(|err| {
            PathProofError::InternalInvariant(format!(
                "synthesized witness '{path}' failed right explain validation: {err}"
            ))
        })?;

        verify_witness_against_reference(left, right, &path, expect_left_excluded)?;

        let expect_right_excluded = !expect_left_excluded;
        if left_trace.excluded != expect_left_excluded
            || right_trace.excluded != expect_right_excluded
        {
            return Err(PathProofError::InternalInvariant(format!(
                "explain trace disagreed with reference verdict on witness '{path}'"
            )));
        }

        details.push(WitnessDetail {
            path,
            left_trace,
            right_trace,
        });
    }

    Ok(details)
}

fn verify_witness_against_reference(
    left: &RuleSet,
    right: &RuleSet,
    path: &str,
    expect_left_excluded: bool,
) -> Result<()> {
    let left_ref = reference::is_excluded(left, path);
    let right_ref = reference::is_excluded(right, path);
    let expect_right_excluded = !expect_left_excluded;

    if left_ref != expect_left_excluded || right_ref != expect_right_excluded {
        return Err(PathProofError::InternalInvariant(format!(
            "automata/reference mismatch on witness '{path}': expected (left={expect_left_excluded}, right={expect_right_excluded}), got (left={left_ref}, right={right_ref})"
        )));
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use crate::analysis::explain::{StepEffect, explain_path};
    use crate::dialect::Dialect;
    use crate::error::PathProofError;
    use crate::pattern::{ParseOptions, RuleSet};

    use super::{DiffOptions, SetRelation, Verdict, compare_rules};

    fn must_ok<T, E: std::fmt::Display>(res: std::result::Result<T, E>) -> T {
        match res {
            Ok(val) => val,
            Err(err) => panic!("unexpected error: {err}"),
        }
    }

    fn parse(input: &str, dialect: Dialect) -> RuleSet {
        must_ok(RuleSet::parse(input, dialect, ParseOptions::default()))
    }

    #[test]
    fn scenario_1_docker_secret_leak_env_is_strict_subset_with_a_dot_env() {
        let git = parse(".env\n", Dialect::GitIgnore);
        let docker = parse(".env\n", Dialect::DockerIgnore);

        let report = must_ok(compare_rules(&git, &docker, DiffOptions::default()));

        assert_eq!(report.verdict, Verdict::NotEquivalent);
        assert_eq!(report.relation, SetRelation::RightSubsetOfLeft);
        assert!(!report.is_equivalent());
        assert!(report.only_right_witnesses.is_empty());
        assert_eq!(
            report.only_left_witnesses.first().map(|w| w.path.as_str()),
            Some("a/.env")
        );

        let witness = &report.only_left_witnesses[0];
        assert!(witness.left_trace.excluded);
        assert!(!witness.right_trace.excluded);
        assert!(report.stats.alphabet_classes > 0);
        assert!(report.stats.left_states > 0);
        assert!(report.stats.right_states > 0);
    }

    #[test]
    fn scenario_2_dist_pruned_negation_git_vs_docker() {
        // Anchored `/dist/` isolates the exact dead-negation difference to `dist/manifest.json`.
        let anchored_rules = "/dist/\n!dist/manifest.json\n";
        let git_anchored = parse(anchored_rules, Dialect::GitIgnore);
        let docker_anchored = parse(anchored_rules, Dialect::DockerIgnore);

        let report = must_ok(compare_rules(
            &git_anchored,
            &docker_anchored,
            DiffOptions::default(),
        ));

        assert_eq!(report.verdict, Verdict::NotEquivalent);
        assert_eq!(report.relation, SetRelation::RightSubsetOfLeft);
        assert!(report.only_right_witnesses.is_empty());
        assert_eq!(
            report.only_left_witnesses.first().map(|w| w.path.as_str()),
            Some("dist/manifest.json")
        );

        let detail = &report.only_left_witnesses[0];
        assert!(detail.left_trace.excluded);
        assert_eq!(
            detail
                .left_trace
                .pruned_ancestor
                .as_ref()
                .map(|p| p.dir.as_str()),
            Some("dist")
        );
        assert_eq!(detail.left_trace.ineffective_negations().count(), 1);
        assert!(!detail.right_trace.excluded);
        assert!(detail.right_trace.pruned_ancestor.is_none());
        assert_eq!(
            detail.right_trace.steps.last().map(|s| s.effect),
            Some(StepEffect::Include)
        );

        // Unanchored `dist/` in GitIgnore ALSO differs on `a/dist/a` (shorter than `dist/manifest.json`),
        // while `dist/manifest.json` still demonstrates ancestor pruning vs Docker re-inclusion.
        let unanchored_rules = "dist/\n!dist/manifest.json\n";
        let git_unanchored = parse(unanchored_rules, Dialect::GitIgnore);
        let docker_unanchored = parse(unanchored_rules, Dialect::DockerIgnore);

        let unanchored_report = must_ok(compare_rules(
            &git_unanchored,
            &docker_unanchored,
            DiffOptions::default(),
        ));
        assert_eq!(unanchored_report.verdict, Verdict::NotEquivalent);
        assert_eq!(unanchored_report.relation, SetRelation::RightSubsetOfLeft);
        assert!(unanchored_report.only_right_witnesses.is_empty());
        assert!(!unanchored_report.only_left_witnesses.is_empty());

        let git_explain = must_ok(explain_path(&git_unanchored, "dist/manifest.json"));
        let docker_explain = must_ok(explain_path(&docker_unanchored, "dist/manifest.json"));
        assert!(git_explain.excluded);
        assert_eq!(
            git_explain.pruned_ancestor.as_ref().map(|p| p.dir.as_str()),
            Some("dist")
        );
        assert_eq!(git_explain.ineffective_negations().count(), 1);
        assert!(!docker_explain.excluded);
    }

    #[test]
    fn scenario_3_glob_refactor_star_vs_globstar_is_strict_subset_with_src_mod_rs() {
        let old_rules = parse("src/*/mod.rs\n", Dialect::Glob);
        let new_rules = parse("src/**/mod.rs\n", Dialect::Glob);

        let report = must_ok(compare_rules(
            &old_rules,
            &new_rules,
            DiffOptions::default(),
        ));

        assert_eq!(report.verdict, Verdict::NotEquivalent);
        assert_eq!(report.relation, SetRelation::LeftSubsetOfRight);
        assert!(report.only_left_witnesses.is_empty());
        assert_eq!(
            report.only_right_witnesses.first().map(|w| w.path.as_str()),
            Some("src/mod.rs")
        );

        let witness = &report.only_right_witnesses[0];
        assert!(!witness.left_trace.excluded);
        assert!(witness.right_trace.excluded);
    }

    #[test]
    fn classifies_equivalent_and_incomparable_rulesets() {
        // Different syntax, exact same language in GitIgnore.
        let bare = parse(".env\n", Dialect::GitIgnore);
        let globstar = parse("**/.env\n", Dialect::GitIgnore);

        let eq_report = must_ok(compare_rules(&bare, &globstar, DiffOptions::default()));
        assert_eq!(eq_report.verdict, Verdict::Equivalent);
        assert_eq!(eq_report.relation, SetRelation::Equivalent);
        assert!(eq_report.is_equivalent());
        assert!(eq_report.only_left_witnesses.is_empty());
        assert!(eq_report.only_right_witnesses.is_empty());

        // Incomparable rule sets (neither is a subset of the other).
        let logs = parse("*.log\n", Dialect::Glob);
        let tmps = parse("*.tmp\n", Dialect::Glob);

        let inc_report = must_ok(compare_rules(&logs, &tmps, DiffOptions::default()));
        assert_eq!(inc_report.verdict, Verdict::NotEquivalent);
        assert_eq!(inc_report.relation, SetRelation::Incomparable);
        assert!(!inc_report.only_left_witnesses.is_empty());
        assert!(!inc_report.only_right_witnesses.is_empty());
    }

    #[test]
    fn witness_limit_zero_still_classifies_non_equivalent_relations_accurately() {
        let cases = [
            (
                parse(".env\n", Dialect::GitIgnore),
                parse(".env\n", Dialect::DockerIgnore),
                SetRelation::RightSubsetOfLeft,
            ),
            (
                parse("src/*/mod.rs\n", Dialect::Glob),
                parse("src/**/mod.rs\n", Dialect::Glob),
                SetRelation::LeftSubsetOfRight,
            ),
            (
                parse("*.log\n", Dialect::Glob),
                parse("*.tmp\n", Dialect::Glob),
                SetRelation::Incomparable,
            ),
        ];

        let opts = DiffOptions {
            witness_limit: 0,
            ..DiffOptions::default()
        };

        for (left, right, expected_relation) in cases {
            let report = must_ok(compare_rules(&left, &right, opts));
            assert_eq!(report.verdict, Verdict::NotEquivalent);
            assert_eq!(report.relation, expected_relation);
            assert!(report.only_left_witnesses.is_empty());
            assert!(report.only_right_witnesses.is_empty());
        }
    }

    #[test]
    fn propagates_state_budget_exceeded_without_panicking() {
        let left = parse("src/**/mod.rs\n", Dialect::Glob);
        let right = parse("src/*/mod.rs\n", Dialect::Glob);

        let tiny_budget = DiffOptions {
            witness_limit: 5,
            max_states: 2,
        };

        let result = compare_rules(&left, &right, tiny_budget);
        assert!(matches!(
            result,
            Err(PathProofError::StateBudgetExceeded { limit: 2 })
        ));
    }
}
