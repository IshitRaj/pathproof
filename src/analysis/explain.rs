use serde::{Deserialize, Serialize};

use crate::dialect::Dialect;
use crate::error::Result;
use crate::pattern::{Rule, RuleSet};
use crate::reference::{ancestors, pattern_matches, rule_matches_file, validate_relative_path};

/// Reference to a specific rule line in a rule file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuleRef {
    /// 1-indexed line number in the source rule file.
    pub line: usize,
    /// Original raw rule line text.
    pub raw: String,
    /// Whether the rule carried a leading `!` negation marker.
    pub negated: bool,
}

impl RuleRef {
    fn from_rule(rule: &Rule) -> Self {
        Self {
            line: rule.line,
            raw: rule.raw.clone(),
            negated: rule.negated,
        }
    }
}

/// Strict ancestor directory pruned under [`Dialect::GitIgnore`] semantics.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrunedAncestor {
    /// Normalized relative path of the shallowest pruned ancestor directory.
    pub dir: String,
    /// Decisive rule that excluded this ancestor directory.
    pub rule: RuleRef,
}

/// Effect of a single matching rule recorded in an [`ExplainReport`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StepEffect {
    /// Rule matched and marked the target path (or ancestor subtree) excluded.
    Exclude,
    /// Negation rule matched and marked the target path (or ancestor subtree) included.
    Include,
    /// Rule excluded a strict ancestor directory in `GitIgnore`, pruning all descendants.
    PruneAncestor,
    /// Rule matched the target file or a descendant directory, but had no effect because
    /// a strict ancestor directory was pruned in `GitIgnore` (for example, an unreachable `!`
    /// negation rule).
    SkippedPrunedAncestor,
}

/// Single matching rule step in an [`ExplainReport`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TraceStep {
    /// 1-indexed line number in the source rule file.
    pub line: usize,
    /// Original raw rule line text.
    pub raw: String,
    /// Whether the rule was a `!` negation rule.
    pub negated: bool,
    /// Whether the rule carried a trailing `/` directory-only marker.
    pub dir_only: bool,
    /// Path (target file or strict ancestor directory) matched by this rule.
    pub matched_path: String,
    /// Resulting effect of this rule in the evaluation trace.
    pub effect: StepEffect,
    /// Human-readable one-line explanation of this step.
    pub note: String,
}

impl TraceStep {
    /// Returns `true` when this step represents a `!` negation (file or descendant directory)
    /// rendered ineffective by a pruned parent directory in `GitIgnore`.
    #[must_use]
    pub const fn is_ineffective_negation(&self) -> bool {
        self.negated && matches!(self.effect, StepEffect::SkippedPrunedAncestor)
    }
}

/// Structured, rule-by-rule explanation of how a [`RuleSet`] evaluates one relative path.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExplainReport {
    /// Normalized relative POSIX file path.
    pub path: String,
    /// Dialect under which the rule set was evaluated.
    pub dialect: Dialect,
    /// Final verdict: `true` if excluded/ignored, `false` if included.
    pub excluded: bool,
    /// Decisive rule responsible for the final verdict, or `None` if no rule matched.
    pub decisive_rule: Option<RuleRef>,
    /// Shallowest strict ancestor directory pruned in `GitIgnore`, if any.
    pub pruned_ancestor: Option<PrunedAncestor>,
    /// Ordered trace of matching rules explaining how the verdict was reached.
    pub steps: Vec<TraceStep>,
}

impl ExplainReport {
    /// Iterates over any `!` negation steps rendered ineffective by a pruned ancestor directory.
    pub fn ineffective_negations(&self) -> impl Iterator<Item = &TraceStep> {
        self.steps
            .iter()
            .filter(|step| step.is_ineffective_negation())
    }
}

/// Validates and normalizes `raw_path`, then produces a step-by-step evaluation trace
/// matching [`crate::reference::eval_path`] across all supported dialects.
pub fn explain_path(rules: &RuleSet, raw_path: &str) -> Result<ExplainReport> {
    let path = validate_relative_path(raw_path)?;

    let report = match rules.dialect {
        Dialect::GitIgnore => explain_gitignore(rules, &path),
        Dialect::DockerIgnore | Dialect::Glob => explain_sequential(rules, &path),
    };

    Ok(report)
}

fn explain_gitignore(rules: &RuleSet, path: &str) -> ExplainReport {
    let ancestor_dirs: Vec<&str> = ancestors(path).collect();

    // Check strict ancestors from shallowest to deepest; Git stops descending at the first
    // directory that ends up excluded in D.
    if let Some((pruned_idx, decisive)) = find_pruned_ancestor(rules, &ancestor_dirs) {
        let pruned_dir = ancestor_dirs[pruned_idx];
        let descendant_dirs = &ancestor_dirs[pruned_idx + 1..];
        let mut steps = Vec::new();

        // Emit all relevant steps in original source rule order (increasing rule.line).
        for rule in &rules.rules {
            if pattern_matches(&rule.pattern, pruned_dir, Dialect::GitIgnore) {
                let is_decisive = rule.line == decisive.line;
                let (effect, note) = if is_decisive {
                    (
                        StepEffect::PruneAncestor,
                        format!(
                            "excludes ancestor directory '{pruned_dir}' (pruning all descendants)"
                        ),
                    )
                } else if rule.negated {
                    (
                        StepEffect::Include,
                        format!("re-includes ancestor directory '{pruned_dir}'"),
                    )
                } else {
                    (
                        StepEffect::Exclude,
                        format!("excludes ancestor directory '{pruned_dir}'"),
                    )
                };

                steps.push(TraceStep {
                    line: rule.line,
                    raw: rule.raw.clone(),
                    negated: rule.negated,
                    dir_only: rule.dir_only,
                    matched_path: pruned_dir.to_string(),
                    effect,
                    note,
                });
                continue;
            }

            if let Some(&desc_dir) = descendant_dirs
                .iter()
                .find(|&&dir| pattern_matches(&rule.pattern, dir, Dialect::GitIgnore))
            {
                let note = if rule.negated {
                    format!(
                        "negation matches directory '{desc_dir}', but is ineffective because ancestor directory '{pruned_dir}' is pruned"
                    )
                } else {
                    format!(
                        "matches directory '{desc_dir}', but is unreachable because ancestor directory '{pruned_dir}' is already pruned"
                    )
                };

                steps.push(TraceStep {
                    line: rule.line,
                    raw: rule.raw.clone(),
                    negated: rule.negated,
                    dir_only: rule.dir_only,
                    matched_path: desc_dir.to_string(),
                    effect: StepEffect::SkippedPrunedAncestor,
                    note,
                });
                continue;
            }

            if rule_matches_file(rule, path, Dialect::GitIgnore) {
                let note = if rule.negated {
                    format!(
                        "negation matches '{path}', but is ineffective because ancestor directory '{pruned_dir}' is pruned"
                    )
                } else {
                    format!(
                        "matches '{path}', but is unreachable because ancestor directory '{pruned_dir}' is already pruned"
                    )
                };

                steps.push(TraceStep {
                    line: rule.line,
                    raw: rule.raw.clone(),
                    negated: rule.negated,
                    dir_only: rule.dir_only,
                    matched_path: path.to_string(),
                    effect: StepEffect::SkippedPrunedAncestor,
                    note,
                });
            }
        }

        let decisive_ref = RuleRef::from_rule(decisive);
        return ExplainReport {
            path: path.to_string(),
            dialect: Dialect::GitIgnore,
            excluded: true,
            decisive_rule: Some(decisive_ref.clone()),
            pruned_ancestor: Some(PrunedAncestor {
                dir: pruned_dir.to_string(),
                rule: decisive_ref,
            }),
            steps,
        };
    }

    // No ancestor directory was pruned; evaluate file-level rules sequentially.
    let mut excluded = false;
    let mut decisive_rule = None;
    let mut steps = Vec::new();

    for rule in &rules.rules {
        if !rule_matches_file(rule, path, Dialect::GitIgnore) {
            continue;
        }

        excluded = !rule.negated;
        decisive_rule = Some(RuleRef::from_rule(rule));
        let (effect, note) = if rule.negated {
            (StepEffect::Include, format!("re-includes file '{path}'"))
        } else {
            (StepEffect::Exclude, format!("excludes file '{path}'"))
        };

        steps.push(TraceStep {
            line: rule.line,
            raw: rule.raw.clone(),
            negated: rule.negated,
            dir_only: rule.dir_only,
            matched_path: path.to_string(),
            effect,
            note,
        });
    }

    ExplainReport {
        path: path.to_string(),
        dialect: Dialect::GitIgnore,
        excluded,
        decisive_rule,
        pruned_ancestor: None,
        steps,
    }
}

fn find_pruned_ancestor<'a>(
    rules: &'a RuleSet,
    ancestor_dirs: &[&str],
) -> Option<(usize, &'a Rule)> {
    for (idx, &dir) in ancestor_dirs.iter().enumerate() {
        let mut excluded = false;
        let mut last_rule = None;

        for rule in &rules.rules {
            if pattern_matches(&rule.pattern, dir, Dialect::GitIgnore) {
                excluded = !rule.negated;
                last_rule = Some(rule);
            }
        }

        if excluded {
            if let Some(decisive) = last_rule {
                return Some((idx, decisive));
            }
        }
    }

    None
}

fn explain_sequential(rules: &RuleSet, path: &str) -> ExplainReport {
    let mut excluded = false;
    let mut decisive_rule = None;
    let mut steps = Vec::new();

    for rule in &rules.rules {
        let Some((matched_path, via_ancestor)) = match_target_sequential(rule, path, rules.dialect)
        else {
            continue;
        };

        excluded = !rule.negated;
        decisive_rule = Some(RuleRef::from_rule(rule));

        let (effect, note) = match (rule.negated, via_ancestor) {
            (false, false) => (
                StepEffect::Exclude,
                format!("excludes file '{matched_path}'"),
            ),
            (false, true) => (
                StepEffect::Exclude,
                format!("excludes subtree under ancestor directory '{matched_path}'"),
            ),
            (true, false) => (
                StepEffect::Include,
                format!("re-includes file '{matched_path}'"),
            ),
            (true, true) => (
                StepEffect::Include,
                format!("re-includes subtree under ancestor directory '{matched_path}'"),
            ),
        };

        steps.push(TraceStep {
            line: rule.line,
            raw: rule.raw.clone(),
            negated: rule.negated,
            dir_only: rule.dir_only,
            matched_path: matched_path.to_string(),
            effect,
            note,
        });
    }

    ExplainReport {
        path: path.to_string(),
        dialect: rules.dialect,
        excluded,
        decisive_rule,
        pruned_ancestor: None,
        steps,
    }
}

fn match_target_sequential<'a>(
    rule: &Rule,
    path: &'a str,
    dialect: Dialect,
) -> Option<(&'a str, bool)> {
    match dialect {
        Dialect::DockerIgnore => {
            if !rule.dir_only && pattern_matches(&rule.pattern, path, Dialect::DockerIgnore) {
                return Some((path, false));
            }
            ancestors(path)
                .find(|dir| pattern_matches(&rule.pattern, dir, Dialect::DockerIgnore))
                .map(|dir| (dir, true))
        }
        Dialect::Glob => {
            if rule.dir_only {
                ancestors(path)
                    .find(|dir| pattern_matches(&rule.pattern, dir, Dialect::Glob))
                    .map(|dir| (dir, true))
            } else if pattern_matches(&rule.pattern, path, Dialect::Glob) {
                Some((path, false))
            } else {
                None
            }
        }
        Dialect::GitIgnore => None,
    }
}

#[cfg(test)]
mod tests {
    use crate::dialect::Dialect;
    use crate::error::PathProofError;
    use crate::pattern::{ParseOptions, RuleSet};
    use crate::reference::eval_path;

    use super::{StepEffect, explain_path};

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
    fn explains_git_pruned_ancestor_vs_docker_reinclusion() {
        let rules_text = "dist/\n!dist/manifest.json\n";
        let git_rules = parse(rules_text, Dialect::GitIgnore);
        let docker_rules = parse(rules_text, Dialect::DockerIgnore);

        let git_report = must_ok(explain_path(&git_rules, "dist/manifest.json"));
        assert!(git_report.excluded);
        assert_eq!(git_report.dialect, Dialect::GitIgnore);
        assert_eq!(
            git_report.pruned_ancestor.as_ref().map(|p| p.dir.as_str()),
            Some("dist")
        );
        assert_eq!(git_report.decisive_rule.as_ref().map(|r| r.line), Some(1));
        assert_eq!(git_report.steps.len(), 2);
        assert_eq!(git_report.steps[0].effect, StepEffect::PruneAncestor);
        assert_eq!(git_report.steps[0].matched_path, "dist");
        assert_eq!(
            git_report.steps[1].effect,
            StepEffect::SkippedPrunedAncestor
        );
        assert!(git_report.steps[1].is_ineffective_negation());
        assert_eq!(git_report.ineffective_negations().count(), 1);

        let docker_report = must_ok(explain_path(&docker_rules, "dist/manifest.json"));
        assert!(!docker_report.excluded);
        assert_eq!(docker_report.dialect, Dialect::DockerIgnore);
        assert!(docker_report.pruned_ancestor.is_none());
        assert_eq!(
            docker_report.decisive_rule.as_ref().map(|r| r.line),
            Some(2)
        );
        assert_eq!(docker_report.steps.len(), 2);
        assert_eq!(docker_report.steps[0].effect, StepEffect::Exclude);
        assert_eq!(docker_report.steps[0].matched_path, "dist");
        assert_eq!(docker_report.steps[1].effect, StepEffect::Include);
        assert_eq!(docker_report.steps[1].matched_path, "dist/manifest.json");
    }

    #[test]
    fn explain_excluded_matches_reference_eval_across_dialects_and_tricky_cases() {
        let cases = [
            (Dialect::GitIgnore, ".env\n", "a/.env", true, Some(1)),
            (Dialect::DockerIgnore, ".env\n", "a/.env", false, None),
            (
                Dialect::DockerIgnore,
                ".env\n",
                ".env/secret",
                true,
                Some(1),
            ),
            (
                Dialect::GitIgnore,
                "*\n!dist/\n!dist/manifest.json\n",
                "dist/manifest.json",
                false,
                Some(3),
            ),
            (
                Dialect::GitIgnore,
                "dist/\n!dist/\ndist/\n!dist/manifest.json\n",
                "dist/manifest.json",
                true,
                Some(3),
            ),
            (Dialect::GitIgnore, "dist/\n", "dist", false, None),
            (Dialect::Glob, "src/*/mod.rs\n", "./src/mod.rs", false, None),
            (
                Dialect::Glob,
                "src/**/mod.rs\n",
                "./src/mod.rs",
                true,
                Some(1),
            ),
            (
                Dialect::Glob,
                "build/\n!build/keep.txt\n",
                "build/keep.txt",
                false,
                Some(2),
            ),
        ];

        for (dialect, input, raw_path, expected_excluded, expected_line) in cases {
            let rules = parse(input, dialect);
            let report = must_ok(explain_path(&rules, raw_path));
            let reference_excluded = must_ok(eval_path(&rules, raw_path));

            assert_eq!(
                report.excluded, reference_excluded,
                "explain/reference mismatch for {dialect} on '{raw_path}'"
            );
            assert_eq!(report.excluded, expected_excluded);
            assert_eq!(report.decisive_rule.as_ref().map(|r| r.line), expected_line);
        }
    }

    #[test]
    fn reports_unreachable_descendant_dir_and_file_negations_in_source_order() {
        let rules = parse("dist/\n!dist/sub/\n!dist/sub/file\n", Dialect::GitIgnore);
        let report = must_ok(explain_path(&rules, "dist/sub/file"));

        assert!(report.excluded);
        assert_eq!(report.excluded, must_ok(eval_path(&rules, "dist/sub/file")));
        assert_eq!(
            report.pruned_ancestor.as_ref().map(|p| p.dir.as_str()),
            Some("dist")
        );
        assert_eq!(report.decisive_rule.as_ref().map(|r| r.line), Some(1));

        let lines: Vec<usize> = report.steps.iter().map(|s| s.line).collect();
        assert_eq!(lines, vec![1, 2, 3]);

        assert_eq!(report.steps[0].effect, StepEffect::PruneAncestor);
        assert_eq!(report.steps[0].matched_path, "dist");

        assert_eq!(report.steps[1].effect, StepEffect::SkippedPrunedAncestor);
        assert_eq!(report.steps[1].matched_path, "dist/sub");
        assert!(report.steps[1].is_ineffective_negation());

        assert_eq!(report.steps[2].effect, StepEffect::SkippedPrunedAncestor);
        assert_eq!(report.steps[2].matched_path, "dist/sub/file");
        assert!(report.steps[2].is_ineffective_negation());
        assert_eq!(report.ineffective_negations().count(), 2);
    }

    #[test]
    fn preserves_source_line_order_for_interleaved_ancestor_and_file_matches() {
        let rules = parse(
            "!dist/manifest.json\ndist/\n*.json\n!dist/\ndist/\n!dist/manifest.json\n",
            Dialect::GitIgnore,
        );
        let report = must_ok(explain_path(&rules, "dist/manifest.json"));

        assert!(report.excluded);
        assert_eq!(
            report.excluded,
            must_ok(eval_path(&rules, "dist/manifest.json"))
        );
        assert_eq!(report.decisive_rule.as_ref().map(|r| r.line), Some(5));

        let summary: Vec<(usize, StepEffect, &str)> = report
            .steps
            .iter()
            .map(|s| (s.line, s.effect, s.matched_path.as_str()))
            .collect();
        assert_eq!(
            summary,
            vec![
                (1, StepEffect::SkippedPrunedAncestor, "dist/manifest.json"),
                (2, StepEffect::Exclude, "dist"),
                (3, StepEffect::SkippedPrunedAncestor, "dist/manifest.json"),
                (4, StepEffect::Include, "dist"),
                (5, StepEffect::PruneAncestor, "dist"),
                (6, StepEffect::SkippedPrunedAncestor, "dist/manifest.json"),
            ]
        );
    }

    #[test]
    fn rejects_invalid_paths_with_typed_error() {
        let rules = parse("*.log\n", Dialect::GitIgnore);

        for invalid in [
            "",
            "/abs.log",
            "dir/",
            "a//b",
            "../a.log",
            "bad\n.log",
            "café",
        ] {
            let err = explain_path(&rules, invalid);
            assert!(
                matches!(err, Err(PathProofError::InvalidInput(_))),
                "expected InvalidInput for '{invalid}'"
            );
        }
    }
}
