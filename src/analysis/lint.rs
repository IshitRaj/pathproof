use std::time::Instant;

use serde::{Deserialize, Serialize};

use crate::DEFAULT_MAX_STATES;
use crate::automata::{Alphabet, Dfa, Nfa, shortest_witness};
use crate::dialect::Dialect;
use crate::error::{PathProofError, Result};
use crate::pattern::{Rule, RuleSet};

/// Options controlling bounded rule-set linting.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct LintOptions {
    /// Hard upper bound on DFA states created in any single compilation or product pass.
    pub max_states: usize,
}

impl Default for LintOptions {
    fn default() -> Self {
        Self {
            max_states: DEFAULT_MAX_STATES,
        }
    }
}

/// Severity level assigned to a [`LintIssue`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    /// Logic bug where a rule cannot behave as written (e.g. negation inside a pruned directory).
    Error,
    /// Rule has no net effect, is completely superseded, or contains a non-fatal syntax hazard.
    Warning,
}

/// Classification of semantic bugs and syntax hazards detected by [`lint_rules`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IssueKind {
    /// A `!` negation rule in `GitIgnore` is unreachable because a parent directory remains pruned.
    DeadNegationPruned,
    /// A `!` negation rule matches nothing excluded by earlier rules.
    DeadNegationNoEffect,
    /// An exclude rule adds zero new paths beyond what earlier rules already cover.
    RedundantRule,
    /// A rule initially matches paths, yet 100% of its effect is undone by later rules.
    OverriddenRule,
    /// Non-fatal syntax hazard reported by the parser (trailing whitespace, unclosed `[`, etc.).
    SyntaxWarning,
}

impl IssueKind {
    /// Default severity level associated with this finding kind.
    #[must_use]
    pub const fn severity(self) -> Severity {
        match self {
            Self::DeadNegationPruned => Severity::Error,
            Self::DeadNegationNoEffect
            | Self::RedundantRule
            | Self::OverriddenRule
            | Self::SyntaxWarning => Severity::Warning,
        }
    }

    const fn sort_rank(self) -> u8 {
        match self {
            Self::SyntaxWarning => 0,
            Self::DeadNegationPruned => 1,
            Self::DeadNegationNoEffect => 2,
            Self::RedundantRule => 3,
            Self::OverriddenRule => 4,
        }
    }
}

/// Single semantic or syntax diagnostic tied to a 1-indexed source line.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LintIssue {
    /// 1-indexed line number in the rule file.
    pub line: usize,
    /// Exact classification of the diagnostic.
    pub kind: IssueKind,
    /// Severity level (`error` or `warning`).
    pub severity: Severity,
    /// Original raw rule line text (empty if the warning line produced no active rule).
    pub raw: String,
    /// Human-readable explanation of the issue.
    pub message: String,
    /// Concrete shortest witness path demonstrating the issue, when applicable.
    pub witness: Option<String>,
}

/// Automaton size and timing diagnostics for a [`LintReport`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LintStats {
    /// Number of compressed byte equivalence classes in the alphabet.
    pub alphabet_classes: usize,
    /// Total number of active rules analyzed.
    pub rule_count: usize,
    /// State count of the final compiled excluded-file DFA.
    pub final_states: usize,
    /// Wall-clock duration of the lint analysis in milliseconds.
    pub elapsed_ms: u64,
}

/// Complete rule-set lint report produced by [`lint_rules`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LintReport {
    /// Dialect under which the rule set was analyzed.
    pub dialect: Dialect,
    /// All semantic and syntax findings sorted by ascending 1-indexed line number.
    pub issues: Vec<LintIssue>,
    /// Automaton compilation stats and elapsed duration.
    pub stats: LintStats,
}

impl LintReport {
    /// Returns `true` when zero issues were detected.
    #[must_use]
    pub fn is_clean(&self) -> bool {
        self.issues.is_empty()
    }
}

struct GitRuleRecord {
    rule_idx: usize,
    match_dfa: Dfa,
    rule_effective_files: Dfa,
    delta_f: Dfa,
    delta_d: Dfa,
    delta_e_empty: bool,
}

struct SeqRuleRecord {
    rule_idx: usize,
    rule_lang: Dfa,
    delta_f: Dfa,
}

/// Analyzes `rules` using exact DFA equivalence and emptiness checks bounded by `options.max_states`,
/// returning all syntax warnings and semantic rule bugs in source line order.
pub fn lint_rules(rules: &RuleSet, options: LintOptions) -> Result<LintReport> {
    if options.max_states == 0 {
        return Err(PathProofError::StateBudgetExceeded { limit: 0 });
    }

    let started = Instant::now();
    let alphabet = Alphabet::from_rulesets(&[rules]);
    alphabet.validate_ruleset(rules)?;

    let mut issues = collect_syntax_warnings(rules);

    let final_states = if rules.rules.is_empty() {
        1
    } else {
        let universe = Dfa::path_universe(&alphabet, options.max_states)?;
        match rules.dialect {
            Dialect::GitIgnore => {
                lint_gitignore(rules, &alphabet, &universe, options.max_states, &mut issues)?
            }
            Dialect::DockerIgnore | Dialect::Glob => {
                lint_sequential(rules, &alphabet, &universe, options.max_states, &mut issues)?
            }
        }
    };

    issues.sort_by_key(|issue| (issue.line, issue.kind.sort_rank()));
    let elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);

    Ok(LintReport {
        dialect: rules.dialect,
        issues,
        stats: LintStats {
            alphabet_classes: alphabet.num_classes(),
            rule_count: rules.rules.len(),
            final_states,
            elapsed_ms,
        },
    })
}

fn collect_syntax_warnings(rules: &RuleSet) -> Vec<LintIssue> {
    rules
        .warnings
        .iter()
        .map(|warning| {
            let raw = rules
                .rules
                .iter()
                .find(|rule| rule.line == warning.line)
                .map(|rule| rule.raw.clone())
                .unwrap_or_default();

            LintIssue {
                line: warning.line,
                kind: IssueKind::SyntaxWarning,
                severity: IssueKind::SyntaxWarning.severity(),
                raw,
                message: warning.message.clone(),
                witness: None,
            }
        })
        .collect()
}

fn lint_gitignore(
    rules: &RuleSet,
    alphabet: &Alphabet,
    universe: &Dfa,
    max_states: usize,
    issues: &mut Vec<LintIssue>,
) -> Result<usize> {
    let mut files = Dfa::empty(alphabet);
    let mut dirs = Dfa::empty(alphabet);
    let mut cached_effective: Option<Dfa> = Some(Dfa::empty(alphabet));
    let mut records = Vec::with_capacity(rules.rules.len());

    // Pass 1: step through rules tracking exact file (F), directory (D), and running
    // effective excluded-file (E = F ∪ ((D · "/" · U) ∩ U)) state deltas.
    for (rule_idx, rule) in rules.rules.iter().enumerate() {
        let match_dfa = compile_pattern_dfa(rule, alphabet, universe, max_states)?;

        if rule.negated {
            let (delta_f, delta_d) = if rule.dir_only {
                let dd = dirs.intersection(&match_dfa, max_states)?;
                dirs = dirs.difference(&match_dfa, max_states)?;
                (Dfa::empty(alphabet), dd)
            } else {
                let df = files.intersection(&match_dfa, max_states)?;
                let dd = dirs.intersection(&match_dfa, max_states)?;
                files = files.difference(&match_dfa, max_states)?;
                dirs = dirs.difference(&match_dfa, max_states)?;
                (df, dd)
            };

            // Removing from D invalidates the cached effective language E.
            cached_effective = None;

            records.push(GitRuleRecord {
                rule_idx,
                match_dfa,
                rule_effective_files: Dfa::empty(alphabet),
                delta_f,
                delta_d,
                delta_e_empty: false,
            });
            continue;
        }

        let effective_before = match cached_effective.take() {
            Some(eff) => eff,
            None => compute_git_effective(&files, &dirs, alphabet, universe, max_states)?,
        };

        let rule_pruned = match_dfa
            .append_slash_u(alphabet, max_states)?
            .intersection(universe, max_states)?;
        let rule_effective_files = if rule.dir_only {
            rule_pruned
        } else {
            match_dfa.union(&rule_pruned, max_states)?
        };

        let delta_e = rule_effective_files.difference(&effective_before, max_states)?;
        let delta_e_empty = is_empty(&delta_e, alphabet);
        let effective_after = if delta_e_empty {
            effective_before
        } else {
            effective_before.union(&delta_e, max_states)?
        };
        cached_effective = Some(effective_after);

        let (delta_f, delta_d) = if rule.dir_only {
            let dd = match_dfa.difference(&dirs, max_states)?;
            dirs = dirs.union(&match_dfa, max_states)?;
            (Dfa::empty(alphabet), dd)
        } else {
            let df = match_dfa.difference(&files, max_states)?;
            let dd = match_dfa.difference(&dirs, max_states)?;
            files = files.union(&match_dfa, max_states)?;
            dirs = dirs.union(&match_dfa, max_states)?;
            (df, dd)
        };

        records.push(GitRuleRecord {
            rule_idx,
            match_dfa,
            rule_effective_files,
            delta_f,
            delta_d,
            delta_e_empty,
        });
    }

    // Final GitIgnore effective language: E_final = F_final ∪ P_final, P_final = (D_final / U) ∩ U.
    let pruned_final = dirs
        .append_slash_u(alphabet, max_states)?
        .intersection(universe, max_states)?;
    let excluded_final = files
        .union(&pruned_final, max_states)?
        .intersection(universe, max_states)?;

    // Pass 2: classify dead negations, redundant rules, and completely overridden rules.
    for rec in &records {
        let rule = &rules.rules[rec.rule_idx];

        if rule.negated {
            classify_git_negation(
                rule,
                rec,
                &excluded_final,
                &dirs,
                &pruned_final,
                alphabet,
                max_states,
                issues,
            )?;
        } else {
            classify_git_exclude(
                rules,
                &records,
                rule,
                rec,
                &excluded_final,
                &files,
                &dirs,
                alphabet,
                universe,
                max_states,
                issues,
            )?;
        }
    }

    Ok(excluded_final.state_count())
}

#[allow(clippy::too_many_arguments)]
fn classify_git_negation(
    rule: &Rule,
    rec: &GitRuleRecord,
    excluded_final: &Dfa,
    dirs_final: &Dfa,
    pruned_final: &Dfa,
    alphabet: &Alphabet,
    max_states: usize,
    issues: &mut Vec<LintIssue>,
) -> Result<()> {
    let delta_any = rec.delta_f.union(&rec.delta_d, max_states)?;
    let delta_empty = is_empty(&delta_any, alphabet);

    // DeadNegationPruned: either 100% of M_i lies under a finally-pruned parent directory,
    // or every path this negation actually removed from (F, D) remains under a pruned parent.
    if let Some(match_witness) = shortest_witness(&rec.match_dfa, alphabet) {
        if is_subset(&rec.match_dfa, pruned_final, alphabet, max_states)? {
            issues.push(make_issue(
                rule,
                IssueKind::DeadNegationPruned,
                format!(
                    "negation '{}' is unreachable because a parent directory remains pruned (e.g. '{}')",
                    rule.raw, match_witness
                ),
                Some(match_witness),
            ));
            return Ok(());
        }
    }

    if !delta_empty && is_subset(&delta_any, pruned_final, alphabet, max_states)? {
        let witness = shortest_witness(&delta_any, alphabet);
        let detail = witness
            .as_deref()
            .map(|w| format!(" (e.g. '{w}')"))
            .unwrap_or_default();
        issues.push(make_issue(
            rule,
            IssueKind::DeadNegationPruned,
            format!(
                "negation '{}' is unreachable because a parent directory remains pruned{detail}",
                rule.raw
            ),
            witness,
        ));
        return Ok(());
    }

    // DeadNegationNoEffect: negation removed zero paths from both F and D.
    if delta_empty {
        let witness = shortest_witness(&rec.match_dfa, alphabet);
        issues.push(make_issue(
            rule,
            IssueKind::DeadNegationNoEffect,
            format!(
                "negation '{}' matches nothing excluded by earlier rules",
                rule.raw
            ),
            witness,
        ));
        return Ok(());
    }

    // OverriddenRule: 100% of the files and directories rescued by this negation were
    // re-excluded by later rules (preserves live `!dir/` rules that keep dirs out of D_final).
    let files_undone = is_subset(&rec.delta_f, excluded_final, alphabet, max_states)?;
    let dirs_undone = is_subset(&rec.delta_d, dirs_final, alphabet, max_states)?;

    if files_undone && dirs_undone {
        let witness = shortest_witness(&delta_any, alphabet);
        let detail = witness
            .as_deref()
            .map(|w| format!(" (e.g. '{w}')"))
            .unwrap_or_default();
        issues.push(make_issue(
            rule,
            IssueKind::OverriddenRule,
            format!(
                "negation '{}' is completely overridden by later rules{detail}",
                rule.raw
            ),
            witness,
        ));
    }

    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn classify_git_exclude(
    rules: &RuleSet,
    records: &[GitRuleRecord],
    rule: &Rule,
    rec: &GitRuleRecord,
    excluded_final: &Dfa,
    files_final: &Dfa,
    dirs_final: &Dfa,
    alphabet: &Alphabet,
    universe: &Dfa,
    max_states: usize,
    issues: &mut Vec<LintIssue>,
) -> Result<()> {
    let delta_any = rec.delta_f.union(&rec.delta_d, max_states)?;

    // RedundantRule if the rule adds nothing to either F or D.
    if is_empty(&delta_any, alphabet) {
        let witness = redundant_git_witness(rule, rec, alphabet);
        issues.push(make_issue(
            rule,
            IssueKind::RedundantRule,
            format!(
                "rule '{}' is redundant (all matching paths are already covered by earlier rules)",
                rule.raw
            ),
            witness,
        ));
        return Ok(());
    }

    // Also RedundantRule if the positive rule adds zero new file paths to the running effective
    // exclusion language E (e.g. `/dir/**` followed by `/dir/`), UNLESS a later negation rule
    // depends on the (F, D) distinction it introduced (e.g. `/dir/**`, `/dir/`, `!dir/a`).
    if rec.delta_e_empty {
        let has_later_negation = rules.rules[rec.rule_idx + 1..].iter().any(|r| r.negated);
        let redundant_overall = if has_later_negation {
            let without = compile_git_effective_without(
                rules,
                records,
                rec.rule_idx,
                alphabet,
                universe,
                max_states,
            )?;
            are_equivalent(&without, excluded_final, alphabet, max_states)?
        } else {
            true
        };

        if redundant_overall {
            let witness = redundant_git_witness(rule, rec, alphabet);
            issues.push(make_issue(
                rule,
                IssueKind::RedundantRule,
                format!(
                    "rule '{}' is redundant (all matching paths are already covered by earlier rules)",
                    rule.raw
                ),
                witness,
            ));
            return Ok(());
        }
    }

    // OverriddenRule: 100% of the files and directories added to (F, D) by this rule
    // were undone by later negations (check `files_final`, not `excluded_final`, so an
    // unrelated pruned directory like `dist/` does not mask an overridden unanchored rule).
    let surviving_files = rec.delta_f.intersection(files_final, max_states)?;
    let surviving_dirs = rec.delta_d.intersection(dirs_final, max_states)?;

    if is_empty(&surviving_files, alphabet) && is_empty(&surviving_dirs, alphabet) {
        let witness = shortest_witness(&delta_any, alphabet);
        let detail = witness
            .as_deref()
            .map(|w| format!(" (e.g. '{w}')"))
            .unwrap_or_default();
        issues.push(make_issue(
            rule,
            IssueKind::OverriddenRule,
            format!(
                "rule '{}' is completely overridden by later rules{detail}",
                rule.raw
            ),
            witness,
        ));
    }

    Ok(())
}

fn redundant_git_witness(rule: &Rule, rec: &GitRuleRecord, alphabet: &Alphabet) -> Option<String> {
    if rule.dir_only {
        shortest_witness(&rec.rule_effective_files, alphabet)
            .or_else(|| shortest_witness(&rec.match_dfa, alphabet))
    } else {
        shortest_witness(&rec.match_dfa, alphabet)
    }
}

fn compute_git_effective(
    files: &Dfa,
    dirs: &Dfa,
    alphabet: &Alphabet,
    universe: &Dfa,
    max_states: usize,
) -> Result<Dfa> {
    let pruned = dirs
        .append_slash_u(alphabet, max_states)?
        .intersection(universe, max_states)?;
    files
        .union(&pruned, max_states)?
        .intersection(universe, max_states)
}

fn compile_git_effective_without(
    rules: &RuleSet,
    records: &[GitRuleRecord],
    skip_idx: usize,
    alphabet: &Alphabet,
    universe: &Dfa,
    max_states: usize,
) -> Result<Dfa> {
    let mut files = Dfa::empty(alphabet);
    let mut dirs = Dfa::empty(alphabet);

    for rec in records {
        if rec.rule_idx == skip_idx {
            continue;
        }
        let rule = &rules.rules[rec.rule_idx];
        match (rule.negated, rule.dir_only) {
            (false, false) => {
                files = files.union(&rec.match_dfa, max_states)?;
                dirs = dirs.union(&rec.match_dfa, max_states)?;
            }
            (false, true) => {
                dirs = dirs.union(&rec.match_dfa, max_states)?;
            }
            (true, false) => {
                files = files.difference(&rec.match_dfa, max_states)?;
                dirs = dirs.difference(&rec.match_dfa, max_states)?;
            }
            (true, true) => {
                dirs = dirs.difference(&rec.match_dfa, max_states)?;
            }
        }
    }

    compute_git_effective(&files, &dirs, alphabet, universe, max_states)
}

fn lint_sequential(
    rules: &RuleSet,
    alphabet: &Alphabet,
    universe: &Dfa,
    max_states: usize,
    issues: &mut Vec<LintIssue>,
) -> Result<usize> {
    let mut files = Dfa::empty(alphabet);
    let mut records = Vec::with_capacity(rules.rules.len());

    // Pass 1: step through sequential DockerIgnore / Glob rules tracking exact deltas on F.
    for (rule_idx, rule) in rules.rules.iter().enumerate() {
        let rule_lang =
            compile_sequential_rule_dfa(rule, rules.dialect, alphabet, universe, max_states)?;

        let delta_f = if rule.negated {
            let removed = files.intersection(&rule_lang, max_states)?;
            files = files.difference(&rule_lang, max_states)?;
            removed
        } else {
            let added = rule_lang.difference(&files, max_states)?;
            files = files.union(&rule_lang, max_states)?;
            added
        };

        records.push(SeqRuleRecord {
            rule_idx,
            rule_lang,
            delta_f,
        });
    }

    let excluded_final = files.intersection(universe, max_states)?;

    // Pass 2: classify dead negations, redundant rules, and completely overridden rules.
    for rec in &records {
        let rule = &rules.rules[rec.rule_idx];

        if is_empty(&rec.delta_f, alphabet) {
            let witness = shortest_witness(&rec.rule_lang, alphabet);
            let (kind, message) = if rule.negated {
                (
                    IssueKind::DeadNegationNoEffect,
                    format!(
                        "negation '{}' matches nothing excluded by earlier rules",
                        rule.raw
                    ),
                )
            } else {
                (
                    IssueKind::RedundantRule,
                    format!(
                        "rule '{}' is redundant (all matching paths are already covered by earlier rules)",
                        rule.raw
                    ),
                )
            };
            issues.push(make_issue(rule, kind, message, witness));
            continue;
        }

        let overridden = if rule.negated {
            is_subset(&rec.delta_f, &excluded_final, alphabet, max_states)?
        } else {
            let surviving = rec.delta_f.intersection(&excluded_final, max_states)?;
            is_empty(&surviving, alphabet)
        };

        if overridden {
            let witness = shortest_witness(&rec.delta_f, alphabet);
            let detail = witness
                .as_deref()
                .map(|w| format!(" (e.g. '{w}')"))
                .unwrap_or_default();
            let label = if rule.negated { "negation" } else { "rule" };
            issues.push(make_issue(
                rule,
                IssueKind::OverriddenRule,
                format!(
                    "{label} '{}' is completely overridden by later rules{detail}",
                    rule.raw
                ),
                witness,
            ));
        }
    }

    Ok(excluded_final.state_count())
}

fn compile_pattern_dfa(
    rule: &Rule,
    alphabet: &Alphabet,
    universe: &Dfa,
    max_states: usize,
) -> Result<Dfa> {
    if rule.pattern.is_empty() {
        return Ok(Dfa::empty(alphabet));
    }
    let nfa = Nfa::from_pattern(&rule.pattern, alphabet)?;
    Dfa::from_nfa(&nfa, max_states)?.intersection(universe, max_states)
}

fn compile_sequential_rule_dfa(
    rule: &Rule,
    dialect: Dialect,
    alphabet: &Alphabet,
    universe: &Dfa,
    max_states: usize,
) -> Result<Dfa> {
    if rule.pattern.is_empty() {
        return Ok(Dfa::empty(alphabet));
    }

    let nfa = Nfa::from_pattern(&rule.pattern, alphabet)?;
    match (dialect, rule.dir_only) {
        (Dialect::DockerIgnore, false) => {
            let direct = Dfa::from_nfa(&nfa, max_states)?.intersection(universe, max_states)?;
            let subtree_nfa = nfa.concat_slash_u(alphabet)?;
            let subtree =
                Dfa::from_nfa(&subtree_nfa, max_states)?.intersection(universe, max_states)?;
            direct.union(&subtree, max_states)
        }
        (Dialect::DockerIgnore | Dialect::Glob, true) => {
            let subtree_nfa = nfa.concat_slash_u(alphabet)?;
            Dfa::from_nfa(&subtree_nfa, max_states)?.intersection(universe, max_states)
        }
        (Dialect::Glob, false) => {
            Dfa::from_nfa(&nfa, max_states)?.intersection(universe, max_states)
        }
        (Dialect::GitIgnore, _) => Err(PathProofError::InternalInvariant(
            "GitIgnore rules must be linted via lint_gitignore".into(),
        )),
    }
}

fn is_empty(dfa: &Dfa, alphabet: &Alphabet) -> bool {
    shortest_witness(dfa, alphabet).is_none()
}

fn is_subset(left: &Dfa, right: &Dfa, alphabet: &Alphabet, max_states: usize) -> Result<bool> {
    let diff = left.difference(right, max_states)?;
    Ok(is_empty(&diff, alphabet))
}

fn are_equivalent(left: &Dfa, right: &Dfa, alphabet: &Alphabet, max_states: usize) -> Result<bool> {
    Ok(is_subset(left, right, alphabet, max_states)?
        && is_subset(right, left, alphabet, max_states)?)
}

fn make_issue(rule: &Rule, kind: IssueKind, message: String, witness: Option<String>) -> LintIssue {
    LintIssue {
        line: rule.line,
        kind,
        severity: kind.severity(),
        raw: rule.raw.clone(),
        message,
        witness,
    }
}

#[cfg(test)]
mod tests {
    use crate::dialect::Dialect;
    use crate::error::PathProofError;
    use crate::pattern::{ParseOptions, RuleSet};

    use super::{IssueKind, LintOptions, Severity, lint_rules};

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
    fn dist_pruned_negation_is_dead_in_gitignore_and_live_in_dockerignore() {
        let input = "dist/\n!dist/manifest.json\n";

        let git_report = must_ok(lint_rules(
            &parse(input, Dialect::GitIgnore),
            LintOptions::default(),
        ));
        assert!(!git_report.is_clean());
        assert_eq!(git_report.issues.len(), 1);
        assert_eq!(git_report.issues[0].line, 2);
        assert_eq!(git_report.issues[0].kind, IssueKind::DeadNegationPruned);
        assert_eq!(git_report.issues[0].severity, Severity::Error);
        assert_eq!(
            git_report.issues[0].witness.as_deref(),
            Some("dist/manifest.json")
        );

        let docker_report = must_ok(lint_rules(
            &parse(input, Dialect::DockerIgnore),
            LintOptions::default(),
        ));
        assert!(
            docker_report.is_clean(),
            "expected zero lint issues in DockerIgnore, got: {:?}",
            docker_report.issues
        );
    }

    #[test]
    fn gitignore_dir_reinclusion_is_not_falsely_flagged_as_redundant_or_dead() {
        let rules = parse("*\n!dir/\n!dir/a\n", Dialect::GitIgnore);
        let report = must_ok(lint_rules(&rules, LintOptions::default()));

        assert!(
            report.is_clean(),
            "expected live !dir/ + !dir/a chain to be clean, got: {:?}",
            report.issues
        );
    }

    #[test]
    fn gitignore_dir_only_rule_after_globstar_is_redundant_unless_blocking_later_negation() {
        // `/dir/**` already excludes every file under `dir/`; `/dir/` adds nothing to E.
        let redundant = parse("/dir/**\n/dir/\n", Dialect::GitIgnore);
        let report = must_ok(lint_rules(&redundant, LintOptions::default()));
        assert_eq!(report.issues.len(), 1);
        assert_eq!(report.issues[0].line, 2);
        assert_eq!(report.issues[0].kind, IssueKind::RedundantRule);
        assert_eq!(report.issues[0].witness.as_deref(), Some("dir/a"));

        // When a later `!dir/a` exists, `/dir/` changes D in a way that blocks `!dir/a`
        // (removing `/dir/` would flip `dir/a` from excluded to included), so line 2 is NOT
        // redundant while line 3 is flagged as `DeadNegationPruned`.
        let blocking = parse("/dir/**\n/dir/\n!dir/a\n", Dialect::GitIgnore);
        let blocking_report = must_ok(lint_rules(&blocking, LintOptions::default()));
        let actual: Vec<(usize, IssueKind)> = blocking_report
            .issues
            .iter()
            .map(|issue| (issue.line, issue.kind))
            .collect();
        assert_eq!(actual, vec![(3, IssueKind::DeadNegationPruned)]);
    }

    #[test]
    fn detects_redundant_overridden_and_no_effect_rules_across_dialects() {
        let cases = [
            (
                Dialect::GitIgnore,
                "*.log\napp.log\n",
                vec![(2, IssueKind::RedundantRule)],
            ),
            (
                Dialect::GitIgnore,
                ".env\n**/.env\n",
                vec![(2, IssueKind::RedundantRule)],
            ),
            (
                Dialect::Glob,
                "*.log\napp.log\n",
                vec![(2, IssueKind::RedundantRule)],
            ),
            (
                Dialect::DockerIgnore,
                "dist/\ndist/sub/\n",
                vec![(2, IssueKind::RedundantRule)],
            ),
            (
                Dialect::GitIgnore,
                "*.txt\n!*.log\n",
                vec![(2, IssueKind::DeadNegationNoEffect)],
            ),
            (
                Dialect::Glob,
                "*.txt\n!*.log\n",
                vec![(2, IssueKind::DeadNegationNoEffect)],
            ),
            (
                Dialect::DockerIgnore,
                "!never.log\n",
                vec![(1, IssueKind::DeadNegationNoEffect)],
            ),
            (
                Dialect::Glob,
                "*.log\n!*.log\n",
                vec![(1, IssueKind::OverriddenRule)],
            ),
            (
                Dialect::DockerIgnore,
                "app.log\n!*.log\n",
                vec![(1, IssueKind::OverriddenRule)],
            ),
            (
                Dialect::GitIgnore,
                "dist/\n!dist/\n",
                vec![(1, IssueKind::OverriddenRule)],
            ),
            (
                Dialect::GitIgnore,
                "*.log\n!app.log\napp.log\n",
                vec![(2, IssueKind::OverriddenRule)],
            ),
            (
                Dialect::GitIgnore,
                "dist/\ntemp.bak\n!temp.bak\n",
                vec![(2, IssueKind::OverriddenRule)],
            ),
        ];

        for (dialect, input, expected) in cases {
            let report = must_ok(lint_rules(&parse(input, dialect), LintOptions::default()));
            let actual: Vec<(usize, IssueKind)> = report
                .issues
                .iter()
                .map(|issue| (issue.line, issue.kind))
                .collect();
            assert_eq!(
                actual, expected,
                "unexpected findings for {dialect} input:\n{input}"
            );
        }
    }

    #[test]
    fn surfaces_syntax_warnings_with_accurate_line_numbers() {
        let input = "[^a-z].log\nfoo.tmp   \n[unclosed\n";
        let rules = parse(input, Dialect::GitIgnore);
        let report = must_ok(lint_rules(&rules, LintOptions::default()));

        let syntax_lines: Vec<usize> = report
            .issues
            .iter()
            .filter(|issue| issue.kind == IssueKind::SyntaxWarning)
            .map(|issue| issue.line)
            .collect();
        assert_eq!(syntax_lines, vec![1, 2, 3]);
        assert!(
            report
                .issues
                .iter()
                .filter(|issue| issue.kind == IssueKind::SyntaxWarning)
                .all(|issue| issue.severity == Severity::Warning)
        );
    }

    #[test]
    fn propagates_state_budget_exceeded_without_panicking() {
        let rules = parse("src/**/mod.rs\n!src/a/mod.rs\n", Dialect::Glob);
        let result = lint_rules(&rules, LintOptions { max_states: 2 });

        assert!(matches!(
            result,
            Err(PathProofError::StateBudgetExceeded { limit: 2 })
        ));
    }
}
