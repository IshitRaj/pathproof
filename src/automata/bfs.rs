use std::collections::VecDeque;

use crate::automata::alphabet::Alphabet;
use crate::automata::dfa::Dfa;

/// Defensive ceiling on BFS queue pops in [`find_witnesses`] to guarantee bounded latency
/// even on large DFAs with high witness limits.
const MAX_WITNESS_QUEUE_POPS: usize = 200_000;

/// Arena node storing one explored path prefix without cloning byte buffers per transition.
struct PathNode {
    state: usize,
    parent: Option<usize>,
    byte: u8,
}

/// Finds the shortest, lexicographically canonical string accepted by `dfa` over `alphabet`.
///
/// Runs standard state-visited BFS from `dfa.start()`, iterating `class_id` in ascending order
/// `0..alphabet.num_classes()` (which already follows `Alphabet`'s readability priority:
/// `a-z`, `0-9`, `_`, `-`, `.`, `A-Z`, other printable ASCII, `' '`). Returns `None` if the
/// language is empty or if `alphabet` is incompatible with `dfa.alphabet()`.
#[must_use]
pub fn shortest_witness(dfa: &Dfa, alphabet: &Alphabet) -> Option<String> {
    if !is_valid_input(dfa, alphabet) {
        return None;
    }

    let state_count = dfa.state_count();
    let num_classes = alphabet.num_classes();
    let start = dfa.start();

    if dfa.is_accepting(start) {
        return Some(String::new());
    }

    let mut visited = vec![false; state_count];
    let mut parent: Vec<Option<(usize, u8)>> = vec![None; state_count];
    let mut queue = VecDeque::new();

    visited[start] = true;
    queue.push_back(start);

    while let Some(state) = queue.pop_front() {
        for class_id in 0..num_classes {
            let Some(next) = dfa.transition(state, class_id) else {
                continue;
            };
            if next >= state_count || visited[next] {
                continue;
            }
            let Some(rep) = alphabet.representative(class_id) else {
                continue;
            };

            visited[next] = true;
            parent[next] = Some((state, rep));

            if dfa.is_accepting(next) {
                return reconstruct_shortest_path(start, next, &parent);
            }

            queue.push_back(next);
        }
    }

    None
}

/// Finds up to `limit` distinct shortest strings accepted by `dfa` in length-first canonical order.
///
/// Seeds the result with [`shortest_witness`] first so a non-empty language is guaranteed to
/// return at least its shortest canonical witness even if the budgeted enumeration hits
/// `MAX_WITNESS_QUEUE_POPS` on a high-branching prefix. Precomputes co-reachable states via
/// reverse BFS so dead sinks are never expanded and finite languages terminate cleanly.
#[must_use]
pub fn find_witnesses(dfa: &Dfa, alphabet: &Alphabet, limit: usize) -> Vec<String> {
    if limit == 0 {
        return Vec::new();
    }

    let Some(first) = shortest_witness(dfa, alphabet) else {
        return Vec::new();
    };
    if limit == 1 {
        return vec![first];
    }

    let state_count = dfa.state_count();
    let num_classes = alphabet.num_classes();
    let start = dfa.start();

    let mut results = Vec::with_capacity(limit.min(64));
    results.push(first);

    // Only expand transitions into states that can still reach some accepting state.
    let co_reachable = compute_co_reachable(dfa);
    if !co_reachable[start] {
        return results;
    }

    let mut nodes = vec![PathNode {
        state: start,
        parent: None,
        byte: 0,
    }];
    let mut queue = VecDeque::from([0usize]);
    let mut visits = vec![0usize; state_count];
    visits[start] = 1;

    let mut pops = 0usize;

    while let Some(node_idx) = queue.pop_front() {
        if pops >= MAX_WITNESS_QUEUE_POPS {
            break;
        }
        pops += 1;

        let Some(state) = nodes.get(node_idx).map(|node| node.state) else {
            continue;
        };

        if dfa.is_accepting(state) {
            if let Some(path) = reconstruct_node_path(&nodes, node_idx) {
                if results.first().map(String::as_str) != Some(path.as_str()) {
                    results.push(path);
                    if results.len() >= limit {
                        break;
                    }
                }
            }
        }

        for class_id in 0..num_classes {
            let Some(next) = dfa.transition(state, class_id) else {
                continue;
            };
            if next >= state_count || !co_reachable[next] || visits[next] >= limit {
                continue;
            }
            let Some(byte) = alphabet.representative(class_id) else {
                continue;
            };

            visits[next] += 1;
            let child_idx = nodes.len();
            nodes.push(PathNode {
                state: next,
                parent: Some(node_idx),
                byte,
            });
            queue.push_back(child_idx);
        }
    }

    results
}

fn is_valid_input(dfa: &Dfa, alphabet: &Alphabet) -> bool {
    dfa.state_count() > 0
        && dfa.start() < dfa.state_count()
        && dfa.alphabet().is_compatible_with(alphabet)
}

fn compute_co_reachable(dfa: &Dfa) -> Vec<bool> {
    let state_count = dfa.state_count();
    let num_classes = dfa.num_classes();
    let mut rev_adj = vec![Vec::new(); state_count];

    for state in 0..state_count {
        for class_id in 0..num_classes {
            if let Some(next) = dfa.transition(state, class_id) {
                if next < state_count {
                    rev_adj[next].push(state);
                }
            }
        }
    }

    let mut co_reachable = vec![false; state_count];
    let mut queue = VecDeque::new();

    for (state, reachable) in co_reachable.iter_mut().enumerate() {
        if dfa.is_accepting(state) {
            *reachable = true;
            queue.push_back(state);
        }
    }

    while let Some(state) = queue.pop_front() {
        for &prev in &rev_adj[state] {
            if !co_reachable[prev] {
                co_reachable[prev] = true;
                queue.push_back(prev);
            }
        }
    }

    co_reachable
}

fn reconstruct_shortest_path(
    start: usize,
    accept: usize,
    parent: &[Option<(usize, u8)>],
) -> Option<String> {
    let mut bytes = Vec::new();
    let mut cur = accept;

    while cur != start {
        let (prev, byte) = (*parent.get(cur)?)?;
        bytes.push(byte);
        cur = prev;
    }

    bytes.reverse();
    String::from_utf8(bytes).ok()
}

fn reconstruct_node_path(nodes: &[PathNode], node_idx: usize) -> Option<String> {
    let mut bytes = Vec::new();
    let mut cur = Some(node_idx);

    while let Some(idx) = cur {
        let node = nodes.get(idx)?;
        if node.parent.is_some() {
            bytes.push(node.byte);
        }
        cur = node.parent;
    }

    bytes.reverse();
    String::from_utf8(bytes).ok()
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use crate::DEFAULT_MAX_STATES;
    use crate::automata::alphabet::Alphabet;
    use crate::automata::dfa::{Dfa, compile_ruleset};
    use crate::dialect::Dialect;
    use crate::pattern::{ParseOptions, RuleSet};
    use crate::reference::validate_relative_path_with_space;

    use super::{find_witnesses, shortest_witness};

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
    fn empty_language_returns_none_and_empty_vec() {
        let rules = parse("", Dialect::GitIgnore);
        let alpha = Alphabet::from_rulesets(&[&rules]);
        let empty = Dfa::empty(&alpha);

        assert_eq!(shortest_witness(&empty, &alpha), None);
        assert!(find_witnesses(&empty, &alpha, 5).is_empty());
        assert!(find_witnesses(&empty, &alpha, 0).is_empty());

        // Self-difference of a non-empty rule set is also empty.
        let non_empty = parse("*.log\n!keep.log\n", Dialect::GitIgnore);
        let alpha2 = Alphabet::from_rulesets(&[&non_empty]);
        let compiled = must_ok(compile_ruleset(&non_empty, &alpha2, DEFAULT_MAX_STATES));
        let diff = must_ok(
            compiled
                .excluded_files
                .difference(&compiled.excluded_files, DEFAULT_MAX_STATES),
        );

        assert_eq!(shortest_witness(&diff, &alpha2), None);
        assert!(find_witnesses(&diff, &alpha2, 5).is_empty());
    }

    #[test]
    fn finite_language_terminates_when_limit_exceeds_total_accepted_paths() {
        let rules = parse("b\na\nab\n", Dialect::Glob);
        let alpha = Alphabet::from_rulesets(&[&rules]);
        let compiled = must_ok(compile_ruleset(&rules, &alpha, DEFAULT_MAX_STATES));

        assert_eq!(
            shortest_witness(&compiled.excluded_files, &alpha).as_deref(),
            Some("a")
        );
        assert!(find_witnesses(&compiled.excluded_files, &alpha, 0).is_empty());

        let witnesses = find_witnesses(&compiled.excluded_files, &alpha, 10);
        assert_eq!(witnesses, vec!["a", "b", "ab"]);
    }

    #[test]
    fn infinite_language_returns_five_distinct_shortest_canonical_witnesses() {
        let rules = parse("*.log\n", Dialect::Glob);
        let alpha = Alphabet::from_rulesets(&[&rules]);
        let compiled = must_ok(compile_ruleset(&rules, &alpha, DEFAULT_MAX_STATES));

        let shortest = shortest_witness(&compiled.excluded_files, &alpha);
        let witnesses = find_witnesses(&compiled.excluded_files, &alpha, 5);

        assert_eq!(witnesses.len(), 5);
        assert_eq!(shortest.as_deref(), Some(".log"));
        assert_eq!(witnesses.first().map(String::as_str), shortest.as_deref());

        let unique: HashSet<&str> = witnesses.iter().map(String::as_str).collect();
        assert_eq!(unique.len(), 5);

        for pair in witnesses.windows(2) {
            assert!(pair[0].len() <= pair[1].len());
        }
        for w in &witnesses {
            assert!(compiled.matches(w), "witness '{w}' must be accepted by DFA");
            assert_eq!(
                validate_relative_path_with_space(w, alpha.allows_space())
                    .ok()
                    .as_deref(),
                Some(w.as_str())
            );
        }
    }

    #[test]
    fn synthesizes_readable_a_dot_env_for_gitignore_vs_dockerignore() {
        let git = parse(".env\n", Dialect::GitIgnore);
        let docker = parse(".env\n", Dialect::DockerIgnore);
        let alpha = Alphabet::from_rulesets(&[&git, &docker]);

        let git_dfa = must_ok(compile_ruleset(&git, &alpha, DEFAULT_MAX_STATES));
        let docker_dfa = must_ok(compile_ruleset(&docker, &alpha, DEFAULT_MAX_STATES));

        let only_git = must_ok(
            git_dfa
                .excluded_files
                .difference(&docker_dfa.excluded_files, DEFAULT_MAX_STATES),
        );
        let only_docker = must_ok(
            docker_dfa
                .excluded_files
                .difference(&git_dfa.excluded_files, DEFAULT_MAX_STATES),
        );

        assert_eq!(
            shortest_witness(&only_git, &alpha).as_deref(),
            Some("a/.env")
        );
        assert_eq!(shortest_witness(&only_docker, &alpha), None);
    }

    #[test]
    fn synthesizes_src_mod_rs_for_star_vs_globstar_refactor() {
        let old_rules = parse("src/*/mod.rs\n", Dialect::Glob);
        let new_rules = parse("src/**/mod.rs\n", Dialect::Glob);
        let alpha = Alphabet::from_rulesets(&[&old_rules, &new_rules]);

        let old_dfa = must_ok(compile_ruleset(&old_rules, &alpha, DEFAULT_MAX_STATES));
        let new_dfa = must_ok(compile_ruleset(&new_rules, &alpha, DEFAULT_MAX_STATES));

        let only_old = must_ok(
            old_dfa
                .excluded_files
                .difference(&new_dfa.excluded_files, DEFAULT_MAX_STATES),
        );
        let only_new = must_ok(
            new_dfa
                .excluded_files
                .difference(&old_dfa.excluded_files, DEFAULT_MAX_STATES),
        );

        assert_eq!(shortest_witness(&only_old, &alpha), None);
        assert_eq!(
            shortest_witness(&only_new, &alpha).as_deref(),
            Some("src/mod.rs")
        );
    }

    #[test]
    fn handles_exponential_diamond_and_incompatible_alphabet_safely() {
        // `!b` isolates `'b'` from `'a'` in the alphabet without matching length-12 paths,
        // producing 2^12 = 4096 distinct class paths; per-state visit cap avoids blowup.
        let diamond = parse(
            "[ab][ab][ab][ab][ab][ab][ab][ab][ab][ab][ab][ab]\n!b\n",
            Dialect::Glob,
        );
        let alpha = Alphabet::from_rulesets(&[&diamond]);
        let compiled = must_ok(compile_ruleset(&diamond, &alpha, DEFAULT_MAX_STATES));

        let top5 = find_witnesses(&compiled.excluded_files, &alpha, 5);
        assert_eq!(
            top5,
            vec![
                "aaaaaaaaaaaa",
                "aaaaaaaaaaab",
                "aaaaaaaaaaba",
                "aaaaaaaaaabb",
                "aaaaaaaaabaa",
            ]
        );

        // Incompatible alphabet returns None / empty Vec without panicking.
        let other_rules = parse("z\n", Dialect::Glob);
        let other_alpha = Alphabet::from_rulesets(&[&other_rules]);
        assert_eq!(
            shortest_witness(&compiled.excluded_files, &other_alpha),
            None
        );
        assert!(find_witnesses(&compiled.excluded_files, &other_alpha, 3).is_empty());
    }

    #[test]
    fn find_witnesses_preserves_shortest_witness_when_pop_budget_exhausts_early() {
        // 18 binary-branching classes yield 2^18 - 1 = 262,143 prefix nodes before depth 18,
        // exhausting MAX_WITNESS_QUEUE_POPS (200,000) when limit is high.
        let pattern = format!("{}\n!b\n", "[ab]".repeat(18));
        let rules = parse(&pattern, Dialect::Glob);
        let alpha = Alphabet::from_rulesets(&[&rules]);
        let compiled = must_ok(compile_ruleset(&rules, &alpha, DEFAULT_MAX_STATES));

        let shortest = shortest_witness(&compiled.excluded_files, &alpha);
        assert_eq!(shortest.as_deref(), Some("aaaaaaaaaaaaaaaaaa"));

        let witnesses = find_witnesses(&compiled.excluded_files, &alpha, 300_000);
        assert_eq!(witnesses.first().map(String::as_str), shortest.as_deref());
        assert_eq!(witnesses.len(), 1);
    }
}
