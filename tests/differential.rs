use std::collections::HashSet;

use proptest::prelude::*;

use pathproof::automata::{Alphabet, compile_ruleset, find_witnesses, shortest_witness};
use pathproof::dialect::Dialect;
use pathproof::error::PathProofError;
use pathproof::pattern::{ParseOptions, RuleSet};
use pathproof::reference::{is_excluded, validate_relative_path_with_space};

const DIFF_MAX_STATES: usize = 25_000;

fn arb_dialect() -> impl Strategy<Value = Dialect> {
    prop_oneof![
        Just(Dialect::GitIgnore),
        Just(Dialect::DockerIgnore),
        Just(Dialect::Glob),
    ]
}

fn arb_pattern_token() -> impl Strategy<Value = String> {
    prop_oneof![
        4 => prop::sample::select(vec![
            "a", "b", "c", "0", "1", ".", "_", "-", ".env", "log", "dist", "src", "mod.rs",
        ])
        .prop_map(str::to_string),
        2 => Just("*".to_string()),
        2 => Just("?".to_string()),
        2 => prop::sample::select(vec![
            "[ab]", "[a-c]", "[0-1]", "[!a-b]", "[^a-b]", "[a0.]", "[!0-9]", "[^0-9]",
        ])
        .prop_map(str::to_string),
    ]
}

fn arb_pattern_segment() -> impl Strategy<Value = String> {
    prop_oneof![
        2 => Just("**".to_string()),
        6 => prop::collection::vec(arb_pattern_token(), 1..=3)
            .prop_map(|tokens| tokens.concat()),
    ]
}

fn arb_rule_line() -> impl Strategy<Value = String> {
    (
        prop::bool::weighted(0.30),
        prop::sample::select(vec!["", "/", "./"]),
        prop::collection::vec(arb_pattern_segment(), 1..=3),
        prop::bool::weighted(0.30),
    )
        .prop_map(|(negated, prefix, segments, dir_only)| {
            let mut line = String::new();
            if negated {
                line.push('!');
            }
            line.push_str(prefix);
            line.push_str(&segments.join("/"));
            if dir_only {
                line.push('/');
            }
            line
        })
}

fn arb_rule_lines() -> impl Strategy<Value = Vec<String>> {
    prop::collection::vec(arb_rule_line(), 0..=6)
}

fn arb_path_segment() -> impl Strategy<Value = String> {
    let raw_segment = prop_oneof![
        3 => prop::sample::select(vec![
            "a", "b", "c", "0", "1", ".env", "a.log", "dist", "src", "mod.rs", "..x", "...",
        ])
        .prop_map(str::to_string),
        5 => prop::collection::vec(
            prop::sample::select(vec!['a', 'b', 'c', '0', '1', '.', '_', '-']),
            1..=4,
        )
        .prop_map(|chars| chars.into_iter().collect::<String>()),
    ];

    raw_segment.prop_filter("reject unnormalized dot segments", |seg| {
        !seg.is_empty() && seg != "." && seg != ".."
    })
}

fn arb_valid_path() -> impl Strategy<Value = String> {
    prop::collection::vec(arb_path_segment(), 1..=4).prop_map(|segs| segs.join("/"))
}

fn parse_rules(lines: &[String], dialect: Dialect) -> RuleSet {
    let src = lines.join("\n");
    RuleSet::parse(&src, dialect, ParseOptions::default())
        .expect("non-strict parser must never fail on valid UTF-8")
}

fn verify_directional_witnesses(
    diff_dfa: &pathproof::automata::Dfa,
    alphabet: &Alphabet,
    expected_excluded: &RuleSet,
    expected_included: &RuleSet,
    direction_label: &str,
) -> std::result::Result<(), TestCaseError> {
    let shortest = shortest_witness(diff_dfa, alphabet);
    let many = find_witnesses(diff_dfa, alphabet, 3);

    match &shortest {
        None => {
            prop_assert!(
                many.is_empty(),
                "{direction_label}: shortest_witness returned None but find_witnesses returned {many:?}"
            );
        }
        Some(first) => {
            prop_assert_eq!(
                many.first(),
                Some(first),
                "{}: find_witnesses[0] must match shortest_witness",
                direction_label
            );
        }
    }

    let mut seen = HashSet::new();
    for witness in &many {
        prop_assert!(
            seen.insert(witness.as_str()),
            "{direction_label}: duplicate witness '{witness}'"
        );

        let normalized = validate_relative_path_with_space(witness, alphabet.allows_space()).ok();
        prop_assert_eq!(
            normalized.as_deref(),
            Some(witness.as_str()),
            "{}: witness '{}' is not a canonical normalized relative path",
            direction_label,
            witness
        );

        prop_assert!(
            diff_dfa.matches(witness),
            "{direction_label}: diff DFA must accept its own witness '{witness}'"
        );
        prop_assert!(
            is_excluded(expected_excluded, witness),
            "{direction_label}: expected witness '{witness}' to be excluded by {:?} rules",
            expected_excluded.dialect
        );
        prop_assert!(
            !is_excluded(expected_included, witness),
            "{direction_label}: expected witness '{witness}' to be included by {:?} rules",
            expected_included.dialect
        );
    }

    Ok(())
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(80))]

    #[test]
    fn dfa_agrees_with_reference_matcher_across_all_dialects(
        dialect in arb_dialect(),
        lines in arb_rule_lines(),
        paths in prop::collection::vec(arb_valid_path(), 1..=12),
    ) {
        let rules = parse_rules(&lines, dialect);
        let alphabet = Alphabet::from_rulesets(&[&rules]);

        let compiled = match compile_ruleset(&rules, &alphabet, DIFF_MAX_STATES) {
            Ok(compiled) => compiled,
            Err(PathProofError::StateBudgetExceeded { .. }) => return Ok(()),
            Err(err) => {
                prop_assert!(false, "unexpected compile error for {dialect}: {err}");
                unreachable!();
            }
        };

        for path in paths {
            let dfa_excluded = compiled
                .excluded_files
                .matches_with_alphabet(&alphabet, &path)
                .expect("alphabet must match compiled DFA");
            let ref_excluded = is_excluded(&rules, &path);

            prop_assert_eq!(
                dfa_excluded,
                ref_excluded,
                "mismatch for dialect={}, path='{}', rules={:?}",
                dialect,
                path,
                lines
            );
        }
    }

    #[test]
    fn diff_witnesses_are_valid_paths_where_reference_disagrees(
        left_dialect in arb_dialect(),
        left_lines in arb_rule_lines(),
        right_dialect in arb_dialect(),
        right_lines in arb_rule_lines(),
    ) {
        let left_rules = parse_rules(&left_lines, left_dialect);
        let right_rules = parse_rules(&right_lines, right_dialect);
        let alphabet = Alphabet::from_rulesets(&[&left_rules, &right_rules]);

        let left_compiled = match compile_ruleset(&left_rules, &alphabet, DIFF_MAX_STATES) {
            Ok(c) => c,
            Err(PathProofError::StateBudgetExceeded { .. }) => return Ok(()),
            Err(err) => {
                prop_assert!(false, "unexpected left compile error: {err}");
                unreachable!();
            }
        };
        let right_compiled = match compile_ruleset(&right_rules, &alphabet, DIFF_MAX_STATES) {
            Ok(c) => c,
            Err(PathProofError::StateBudgetExceeded { .. }) => return Ok(()),
            Err(err) => {
                prop_assert!(false, "unexpected right compile error: {err}");
                unreachable!();
            }
        };

        let only_left = match left_compiled
            .excluded_files
            .difference(&right_compiled.excluded_files, DIFF_MAX_STATES)
        {
            Ok(dfa) => dfa,
            Err(PathProofError::StateBudgetExceeded { .. }) => return Ok(()),
            Err(err) => {
                prop_assert!(false, "unexpected only_left diff error: {err}");
                unreachable!();
            }
        };

        let only_right = match right_compiled
            .excluded_files
            .difference(&left_compiled.excluded_files, DIFF_MAX_STATES)
        {
            Ok(dfa) => dfa,
            Err(PathProofError::StateBudgetExceeded { .. }) => return Ok(()),
            Err(err) => {
                prop_assert!(false, "unexpected only_right diff error: {err}");
                unreachable!();
            }
        };

        verify_directional_witnesses(
            &only_left,
            &alphabet,
            &left_rules,
            &right_rules,
            "only_left",
        )?;
        verify_directional_witnesses(
            &only_right,
            &alphabet,
            &right_rules,
            &left_rules,
            "only_right",
        )?;
    }
}
