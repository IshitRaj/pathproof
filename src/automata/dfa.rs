use std::collections::HashMap;

use crate::automata::alphabet::Alphabet;
use crate::automata::nfa::{Nfa, NfaState, append_path_universe_fragment};
use crate::dialect::Dialect;
use crate::error::{PathProofError, Result};
use crate::pattern::RuleSet;

/// Total deterministic finite automaton bound to a specific compressed [`Alphabet`].
///
/// Transitions are stored in a flat row-major table of length `state_count * num_classes`
/// so complement, union, intersection, and set difference run in a single deterministic
/// pass while enforcing a hard state cap.
///
/// # Alphabet Compatibility Invariant
/// Two DFAs can only be combined (via `union`, `intersection`, or `difference`) when their
/// underlying [`Alphabet`] mappings are structurally identical — class count alone is never
/// sufficient, because two alphabets with the same number of classes can assign completely
/// different bytes to the same class ID. When comparing two rule sets, construct a single
/// shared alphabet with [`Alphabet::from_rulesets`] before compiling both sides.
///
/// # Resource Budget (`max_states`)
/// `max_states` strictly caps the number of DFA states created in any single determinization
/// or product operation, returning [`PathProofError::StateBudgetExceeded`] before inserting
/// a state beyond the limit. Note that `max_states` is a state-count bound rather than an
/// exact memory-byte ceiling, because total memory also scales with `num_classes`, temporary
/// NFA subsets, and intermediate automata held during compilation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dfa {
    start: usize,
    alphabet: Alphabet,
    transitions: Vec<usize>,
    accepting: Vec<bool>,
}

/// Compiled automaton representation of a [`RuleSet`] over a shared [`Alphabet`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompiledRuleSet {
    /// Dialect semantics used to compile the rule set.
    pub dialect: Dialect,
    /// Effective excluded-file DFA (`E ⊆ U`) over canonical normalized relative POSIX paths.
    pub excluded_files: Dfa,
    /// Final excluded-directory DFA (`D ⊆ U`) for [`Dialect::GitIgnore`], or `None` for
    /// dialects without parent-directory pruning.
    pub excluded_dirs: Option<Dfa>,
}

impl CompiledRuleSet {
    /// Alphabet shared by the compiled automaton(s) in this rule set.
    #[must_use]
    pub fn alphabet(&self) -> &Alphabet {
        self.excluded_files.alphabet()
    }

    /// Returns `true` if the canonical normalized `path` is excluded by this compiled rule set.
    ///
    /// Uses the compiled rule set's own [`Alphabet`], eliminating any risk of passing an
    /// incompatible alphabet. Returns `false` for paths containing bytes outside the alphabet's
    /// supported printable ASCII domain.
    #[must_use]
    pub fn matches(&self, path: &str) -> bool {
        self.excluded_files.matches(path)
    }

    /// Evaluates whether `path` is excluded after verifying `alphabet` is compatible with
    /// this compiled rule set, returning [`PathProofError::InvalidInput`] on mismatch.
    pub fn matches_with_alphabet(&self, alphabet: &Alphabet, path: &str) -> Result<bool> {
        self.excluded_files.matches_with_alphabet(alphabet, path)
    }
}

impl Dfa {
    /// Constructs a 1-state total DFA accepting the empty language (`∅`) bound to `alphabet`.
    #[must_use]
    pub fn empty(alphabet: &Alphabet) -> Self {
        let num_classes = alphabet.num_classes();
        Self {
            start: 0,
            alphabet: alphabet.clone(),
            transitions: vec![0; num_classes],
            accepting: vec![false],
        }
    }

    /// Constructs the total DFA accepting the canonical normalized relative POSIX path
    /// universe `U` over `alphabet` (rejecting empty segments, leading/trailing `/`, `.`, `..`).
    pub fn path_universe(alphabet: &Alphabet, max_states: usize) -> Result<Self> {
        let universe_nfa = Nfa::path_universe(alphabet);
        Self::from_nfa(&universe_nfa, max_states)
    }

    /// Determinizes `nfa` via subset construction with deterministic state ordering,
    /// inheriting `nfa.alphabet()`.
    ///
    /// Returns [`PathProofError::StateBudgetExceeded`] if subset construction requires
    /// more than `max_states` DFA states.
    pub fn from_nfa(nfa: &Nfa, max_states: usize) -> Result<Self> {
        subset_construct(
            nfa.states(),
            nfa.start(),
            nfa.accept(),
            nfa.alphabet(),
            max_states,
        )
    }

    /// Alphabet this DFA's transition table is indexed over.
    #[must_use]
    pub fn alphabet(&self) -> &Alphabet {
        &self.alphabet
    }

    /// Start state index.
    #[must_use]
    pub const fn start(&self) -> usize {
        self.start
    }

    /// Total number of states in this DFA.
    #[must_use]
    pub fn state_count(&self) -> usize {
        self.accepting.len()
    }

    /// Number of compressed alphabet classes in the transition table.
    #[must_use]
    pub fn num_classes(&self) -> usize {
        self.alphabet.num_classes()
    }

    /// Returns `true` if `state` is an accepting state.
    #[must_use]
    pub fn is_accepting(&self, state: usize) -> bool {
        self.accepting.get(state).copied().unwrap_or(false)
    }

    /// Returns the target state reached from `state` on `class_id`, or `None` if either
    /// index is out of bounds.
    #[must_use]
    pub fn transition(&self, state: usize, class_id: usize) -> Option<usize> {
        let num_classes = self.num_classes();
        if class_id >= num_classes {
            return None;
        }
        let idx = state.checked_mul(num_classes)?.checked_add(class_id)?;
        self.transitions.get(idx).copied()
    }

    /// Returns the raw complement DFA over all strings in this DFA's alphabet (`Σ* \ L(self)`).
    ///
    /// Preserves the exact state count and alphabet. For file-path complement over valid
    /// normalized paths, intersect the result with [`Dfa::path_universe`].
    #[must_use]
    pub fn complement(&self) -> Self {
        Self {
            start: self.start,
            alphabet: self.alphabet.clone(),
            transitions: self.transitions.clone(),
            accepting: self.accepting.iter().map(|&acc| !acc).collect(),
        }
    }

    /// Computes the union DFA `L(self) ∪ L(other)`, enforcing alphabet compatibility and `max_states`.
    pub fn union(&self, other: &Self, max_states: usize) -> Result<Self> {
        self.product(other, max_states, |a, b| a || b)
    }

    /// Computes the intersection DFA `L(self) ∩ L(other)`, enforcing alphabet compatibility and `max_states`.
    pub fn intersection(&self, other: &Self, max_states: usize) -> Result<Self> {
        self.product(other, max_states, |a, b| a && b)
    }

    /// Computes the set-difference DFA `L(self) \ L(other)`, enforcing alphabet compatibility and `max_states`.
    pub fn difference(&self, other: &Self, max_states: usize) -> Result<Self> {
        self.product(other, max_states, |a, b| a && !b)
    }

    /// Evaluates whether this DFA accepts `path` under the DFA's own [`Alphabet`].
    ///
    /// Returns `false` immediately if any byte falls outside this DFA's supported printable
    /// ASCII domain (`self.alphabet.class_of(byte) == None`), including control characters,
    /// non-ASCII UTF-8 bytes, or `' '` when `!self.alphabet.allows_space()`.
    #[must_use]
    pub fn matches(&self, path: &str) -> bool {
        if self.accepting.is_empty() {
            return false;
        }

        let mut state = self.start;
        for &byte in path.as_bytes() {
            let Some(class_id) = self.alphabet.class_of(byte) else {
                return false;
            };
            let Some(next) = self.transition(state, class_id) else {
                return false;
            };
            state = next;
        }

        self.is_accepting(state)
    }

    /// Evaluates whether this DFA accepts `path` after verifying `alphabet` is structurally
    /// compatible with `self.alphabet()`, returning [`PathProofError::InvalidInput`] on mismatch.
    pub fn matches_with_alphabet(&self, alphabet: &Alphabet, path: &str) -> Result<bool> {
        if !self.alphabet.is_compatible_with(alphabet) {
            return Err(PathProofError::InvalidInput(
                "cannot match DFA using an incompatible alphabet".into(),
            ));
        }
        Ok(self.matches(path))
    }

    /// Builds a DFA accepting `L(self) · "/" · U`, matching every canonical normalized path
    /// strictly underneath a directory accepted by `self`.
    ///
    /// Lifts this DFA's transitions into an NFA, wires each accepting state on `'/'` into the
    /// canonical normalized path-universe fragment `U`, and determinizes back under `max_states`.
    /// Returns [`PathProofError::InvalidInput`] if `alphabet` is incompatible with `self.alphabet()`.
    pub fn append_slash_u(&self, alphabet: &Alphabet, max_states: usize) -> Result<Self> {
        if !self.alphabet.is_compatible_with(alphabet) {
            return Err(PathProofError::InvalidInput(
                "cannot append subtree using an incompatible alphabet".into(),
            ));
        }
        if max_states == 0 {
            return Err(PathProofError::StateBudgetExceeded { limit: max_states });
        }
        if !self.accepting.iter().any(|&acc| acc) {
            return Ok(Self::empty(&self.alphabet));
        }

        let dfa_states = self.state_count();
        let num_classes = self.num_classes();
        let slash_class = alphabet.slash_class();
        let total_nfa_states = dfa_states
            .checked_add(4)
            .ok_or(PathProofError::StateBudgetExceeded { limit: max_states })?;

        let mut nfa_states = Vec::with_capacity(total_nfa_states);
        let u_start_placeholder = dfa_states;
        for state in 0..dfa_states {
            let mut transitions = Vec::with_capacity(num_classes.saturating_add(1));
            for class_id in 0..num_classes {
                if let Some(target) = self.transition(state, class_id) {
                    transitions.push((class_id, target));
                }
            }
            if self.is_accepting(state) {
                transitions.push((slash_class, u_start_placeholder));
            }
            nfa_states.push(NfaState {
                epsilons: Vec::new(),
                transitions,
            });
        }

        // Reuse the canonical 4-state normalized path-universe fragment for `U` after `'/'`.
        let (u_start, u_accept) = append_path_universe_fragment(&mut nfa_states, alphabet);
        if u_start != u_start_placeholder {
            return Err(PathProofError::InternalInvariant(
                "path universe fragment start index mismatch".into(),
            ));
        }

        subset_construct(&nfa_states, self.start, u_accept, alphabet, max_states)
    }

    fn product(
        &self,
        other: &Self,
        max_states: usize,
        combine: impl Fn(bool, bool) -> bool,
    ) -> Result<Self> {
        if !self.alphabet.is_compatible_with(&other.alphabet) {
            return Err(PathProofError::InvalidInput(
                "cannot combine DFAs compiled over incompatible alphabets; build a shared alphabet with Alphabet::from_rulesets"
                    .into(),
            ));
        }
        if max_states == 0 {
            return Err(PathProofError::StateBudgetExceeded { limit: max_states });
        }

        let num_classes = self.num_classes();
        let start_pair = (self.start, other.start);
        let mut pairs = vec![start_pair];
        let mut pair_to_id = HashMap::from([(start_pair, 0usize)]);
        let mut accepting = vec![combine(
            self.is_accepting(start_pair.0),
            other.is_accepting(start_pair.1),
        )];
        let mut transitions = Vec::new();

        // Explore reachable (left, right) state pairs in deterministic BFS order so state IDs
        // are stable and unreachable product states never consume the state budget.
        let mut state_id = 0;
        while state_id < pairs.len() {
            let (left_state, right_state) = pairs[state_id];

            for class_id in 0..num_classes {
                let next_left = self.transition(left_state, class_id).ok_or_else(|| {
                    PathProofError::InternalInvariant(
                        "left DFA transition table missing entry".into(),
                    )
                })?;
                let next_right = other.transition(right_state, class_id).ok_or_else(|| {
                    PathProofError::InternalInvariant(
                        "right DFA transition table missing entry".into(),
                    )
                })?;
                let next_pair = (next_left, next_right);

                let target_id = if let Some(&existing_id) = pair_to_id.get(&next_pair) {
                    existing_id
                } else {
                    if pairs.len() >= max_states {
                        return Err(PathProofError::StateBudgetExceeded { limit: max_states });
                    }
                    let new_id = pairs.len();
                    if new_id
                        .checked_add(1)
                        .and_then(|n| n.checked_mul(num_classes))
                        .is_none()
                    {
                        return Err(PathProofError::StateBudgetExceeded { limit: max_states });
                    }
                    pair_to_id.insert(next_pair, new_id);
                    pairs.push(next_pair);
                    accepting.push(combine(
                        self.is_accepting(next_left),
                        other.is_accepting(next_right),
                    ));
                    new_id
                };

                transitions.push(target_id);
            }

            state_id += 1;
        }

        Ok(Self {
            start: 0,
            alphabet: self.alphabet.clone(),
            transitions,
            accepting,
        })
    }
}

/// Compiles a parsed [`RuleSet`] into its exact effective excluded-file DFA over `alphabet`
/// according to the dialect semantics in SPEC §3.4, strictly enforcing `max_states`.
///
/// Validates upfront that every rule in `rules` lies within the supported printable ASCII
/// proof domain and is represented without byte aliasing in `alphabet`. When comparing two
/// rule sets, construct a shared alphabet via [`Alphabet::from_rulesets`] and pass it to both
/// `compile_ruleset` calls.
///
/// The resulting effective language is intersected with the canonical normalized relative
/// POSIX path universe `U` (rejecting empty segments, `.`, and `..`). For [`Dialect::GitIgnore`],
/// the final directory-exclusion DFA `D ⊆ U` is also retained for downstream lint analysis.
pub fn compile_ruleset(
    rules: &RuleSet,
    alphabet: &Alphabet,
    max_states: usize,
) -> Result<CompiledRuleSet> {
    if max_states == 0 {
        return Err(PathProofError::StateBudgetExceeded { limit: max_states });
    }

    alphabet.validate_ruleset(rules)?;

    if rules.rules.is_empty() {
        return Ok(CompiledRuleSet {
            dialect: rules.dialect,
            excluded_files: Dfa::empty(alphabet),
            excluded_dirs: (rules.dialect == Dialect::GitIgnore).then(|| Dfa::empty(alphabet)),
        });
    }

    let universe = Dfa::path_universe(alphabet, max_states)?;

    match rules.dialect {
        Dialect::GitIgnore => compile_gitignore(rules, alphabet, &universe, max_states),
        Dialect::DockerIgnore | Dialect::Glob => {
            compile_sequential(rules, alphabet, &universe, max_states)
        }
    }
}

fn compile_gitignore(
    rules: &RuleSet,
    alphabet: &Alphabet,
    universe: &Dfa,
    max_states: usize,
) -> Result<CompiledRuleSet> {
    let mut files = Dfa::empty(alphabet);
    let mut dirs = Dfa::empty(alphabet);

    for rule in &rules.rules {
        if rule.pattern.is_empty() {
            continue;
        }
        let nfa = Nfa::from_pattern(&rule.pattern, alphabet)?;
        let match_dfa = Dfa::from_nfa(&nfa, max_states)?.intersection(universe, max_states)?;

        match (rule.negated, rule.dir_only) {
            (false, false) => {
                files = files.union(&match_dfa, max_states)?;
                dirs = dirs.union(&match_dfa, max_states)?;
            }
            (false, true) => {
                dirs = dirs.union(&match_dfa, max_states)?;
            }
            (true, false) => {
                files = files.difference(&match_dfa, max_states)?;
                dirs = dirs.difference(&match_dfa, max_states)?;
            }
            (true, true) => {
                dirs = dirs.difference(&match_dfa, max_states)?;
            }
        }
    }

    // Effective GitIgnore language: E = F ∪ ((D · "/" · U) ∩ U).
    let pruned_files = dirs
        .append_slash_u(alphabet, max_states)?
        .intersection(universe, max_states)?;
    let excluded_files = files
        .union(&pruned_files, max_states)?
        .intersection(universe, max_states)?;

    Ok(CompiledRuleSet {
        dialect: Dialect::GitIgnore,
        excluded_files,
        excluded_dirs: Some(dirs),
    })
}

fn compile_sequential(
    rules: &RuleSet,
    alphabet: &Alphabet,
    universe: &Dfa,
    max_states: usize,
) -> Result<CompiledRuleSet> {
    let mut files = Dfa::empty(alphabet);

    for rule in &rules.rules {
        if rule.pattern.is_empty() {
            continue;
        }

        let nfa = Nfa::from_pattern(&rule.pattern, alphabet)?;
        let rule_lang = match (rules.dialect, rule.dir_only) {
            // DockerIgnore non-dir rules match both the path itself and its strict subtree (M_i ∪ S_i).
            (Dialect::DockerIgnore, false) => {
                let direct = Dfa::from_nfa(&nfa, max_states)?.intersection(universe, max_states)?;
                let subtree_nfa = nfa.concat_slash_u(alphabet)?;
                let subtree =
                    Dfa::from_nfa(&subtree_nfa, max_states)?.intersection(universe, max_states)?;
                direct.union(&subtree, max_states)?
            }
            // Directory-only rules in DockerIgnore and Glob match strict subtrees S_i = (M_i · "/" · U) ∩ U.
            (Dialect::DockerIgnore | Dialect::Glob, true) => {
                let subtree_nfa = nfa.concat_slash_u(alphabet)?;
                Dfa::from_nfa(&subtree_nfa, max_states)?.intersection(universe, max_states)?
            }
            // Non-dir Glob rules match only M_i ∩ U without subtree expansion.
            (Dialect::Glob, false) => {
                Dfa::from_nfa(&nfa, max_states)?.intersection(universe, max_states)?
            }
            (Dialect::GitIgnore, _) => {
                return Err(PathProofError::InternalInvariant(
                    "GitIgnore must be compiled via compile_gitignore".into(),
                ));
            }
        };

        files = if rule.negated {
            files.difference(&rule_lang, max_states)?
        } else {
            files.union(&rule_lang, max_states)?
        };
    }

    let excluded_files = files.intersection(universe, max_states)?;

    Ok(CompiledRuleSet {
        dialect: rules.dialect,
        excluded_files,
        excluded_dirs: None,
    })
}

fn subset_construct(
    states: &[NfaState],
    start: usize,
    accept: usize,
    alphabet: &Alphabet,
    max_states: usize,
) -> Result<Dfa> {
    if max_states == 0 {
        return Err(PathProofError::StateBudgetExceeded { limit: max_states });
    }

    let num_classes = alphabet.num_classes();
    let mut visited = vec![false; states.len()];
    let mut stack = Vec::new();
    let start_subset = epsilon_closure(states, &[start], &mut visited, &mut stack);

    let mut subsets = vec![start_subset.clone()];
    let mut subset_to_id = HashMap::from([(start_subset, 0usize)]);
    let mut accepting = vec![subsets[0].binary_search(&accept).is_ok()];
    let mut transitions = Vec::new();
    let mut class_buckets: Vec<Vec<usize>> = vec![Vec::new(); num_classes];

    // Powersets are expanded in deterministic FIFO order over classes 0..num_classes;
    // empty target sets collapse into a single shared dead sink state for totality.
    let mut state_id = 0;
    while state_id < subsets.len() {
        for bucket in &mut class_buckets {
            bucket.clear();
        }

        for &nfa_state_id in &subsets[state_id] {
            let Some(nfa_state) = states.get(nfa_state_id) else {
                continue;
            };
            for &(class_id, target) in &nfa_state.transitions {
                if let Some(bucket) = class_buckets.get_mut(class_id) {
                    bucket.push(target);
                }
            }
        }

        for bucket in &class_buckets {
            let next_subset = if bucket.is_empty() {
                Vec::new()
            } else {
                epsilon_closure(states, bucket, &mut visited, &mut stack)
            };

            let target_id = if let Some(&existing_id) = subset_to_id.get(&next_subset) {
                existing_id
            } else {
                if subsets.len() >= max_states {
                    return Err(PathProofError::StateBudgetExceeded { limit: max_states });
                }
                let new_id = subsets.len();
                if new_id
                    .checked_add(1)
                    .and_then(|n| n.checked_mul(num_classes))
                    .is_none()
                {
                    return Err(PathProofError::StateBudgetExceeded { limit: max_states });
                }
                let is_acc = next_subset.binary_search(&accept).is_ok();
                subset_to_id.insert(next_subset.clone(), new_id);
                subsets.push(next_subset);
                accepting.push(is_acc);
                new_id
            };

            transitions.push(target_id);
        }

        state_id += 1;
    }

    Ok(Dfa {
        start: 0,
        alphabet: alphabet.clone(),
        transitions,
        accepting,
    })
}

fn epsilon_closure(
    states: &[NfaState],
    seeds: &[usize],
    visited: &mut [bool],
    stack: &mut Vec<usize>,
) -> Vec<usize> {
    let mut closure = Vec::new();
    stack.clear();

    for &seed in seeds {
        if let Some(slot) = visited.get_mut(seed) {
            if !*slot {
                *slot = true;
                stack.push(seed);
                closure.push(seed);
            }
        }
    }

    while let Some(state_id) = stack.pop() {
        let Some(state) = states.get(state_id) else {
            continue;
        };
        for &target in &state.epsilons {
            if let Some(slot) = visited.get_mut(target) {
                if !*slot {
                    *slot = true;
                    stack.push(target);
                    closure.push(target);
                }
            }
        }
    }

    // Reset only visited entries so the scratch buffer is reusable in O(|closure|).
    for &state_id in &closure {
        if let Some(slot) = visited.get_mut(state_id) {
            *slot = false;
        }
    }

    closure.sort_unstable();
    closure
}

#[cfg(test)]
mod tests {
    use crate::DEFAULT_MAX_STATES;
    use crate::automata::alphabet::Alphabet;
    use crate::automata::nfa::Nfa;
    use crate::dialect::Dialect;
    use crate::error::PathProofError;
    use crate::pattern::{ParseOptions, RuleSet};
    use crate::reference::{is_dir_excluded_git, is_excluded};

    use super::{Dfa, compile_ruleset};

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
    fn finding_a_rejects_same_class_count_incompatible_alphabets() {
        // Same class count (4 classes each: '/', '.', literal, other), different byte meanings.
        let rules_a = parse("a\n", Dialect::Glob);
        let rules_b = parse("b\n", Dialect::Glob);
        let alpha_a = Alphabet::from_rulesets(&[&rules_a]);
        let alpha_b = Alphabet::from_rulesets(&[&rules_b]);
        assert_eq!(alpha_a.num_classes(), alpha_b.num_classes());

        let compiled_a = must_ok(compile_ruleset(&rules_a, &alpha_a, DEFAULT_MAX_STATES));
        let compiled_b = must_ok(compile_ruleset(&rules_b, &alpha_b, DEFAULT_MAX_STATES));

        assert!(matches!(
            compiled_a
                .excluded_files
                .difference(&compiled_b.excluded_files, DEFAULT_MAX_STATES),
            Err(PathProofError::InvalidInput(_))
        ));
        assert!(matches!(
            compiled_a
                .excluded_files
                .union(&compiled_b.excluded_files, DEFAULT_MAX_STATES),
            Err(PathProofError::InvalidInput(_))
        ));
        assert!(matches!(
            compiled_a
                .excluded_files
                .intersection(&compiled_b.excluded_files, DEFAULT_MAX_STATES),
            Err(PathProofError::InvalidInput(_))
        ));

        // Same class count, different character-class mappings (`[a-z]` vs `[0-9]`).
        let cc_alpha_rs = parse("[a-z]\n", Dialect::Glob);
        let cc_digit_rs = parse("[0-9]\n", Dialect::Glob);
        let alpha_cc1 = Alphabet::from_rulesets(&[&cc_alpha_rs]);
        let alpha_cc2 = Alphabet::from_rulesets(&[&cc_digit_rs]);
        assert_eq!(alpha_cc1.num_classes(), alpha_cc2.num_classes());

        let dfa_cc1 = must_ok(compile_ruleset(
            &cc_alpha_rs,
            &alpha_cc1,
            DEFAULT_MAX_STATES,
        ));
        let dfa_cc2 = must_ok(compile_ruleset(
            &cc_digit_rs,
            &alpha_cc2,
            DEFAULT_MAX_STATES,
        ));
        assert!(matches!(
            dfa_cc1
                .excluded_files
                .difference(&dfa_cc2.excluded_files, DEFAULT_MAX_STATES),
            Err(PathProofError::InvalidInput(_))
        ));

        // Incompatible alphabet supplied to matching, subtree construction, and empty automata.
        assert!(matches!(
            compiled_a.matches_with_alphabet(&alpha_b, "a"),
            Err(PathProofError::InvalidInput(_))
        ));
        assert!(matches!(
            compiled_a
                .excluded_files
                .append_slash_u(&alpha_b, DEFAULT_MAX_STATES),
            Err(PathProofError::InvalidInput(_))
        ));
        let empty_a = Dfa::empty(&alpha_a);
        assert!(matches!(
            empty_a.union(&compiled_b.excluded_files, DEFAULT_MAX_STATES),
            Err(PathProofError::InvalidInput(_))
        ));
    }

    #[test]
    fn finding_a_accepts_identical_and_shared_alphabets_and_rejects_insufficient_ones() {
        let rules_a = parse("a\n", Dialect::Glob);
        let rules_b = parse("b\n", Dialect::Glob);
        let rules_extra = parse("extra/file.txt\n", Dialect::Glob);

        // Independently constructed structurally identical alphabets remain compatible.
        let alpha_a1 = Alphabet::from_rulesets(&[&rules_a]);
        let alpha_a2 = Alphabet::from_rulesets(&[&parse("a\n", Dialect::Glob)]);
        let comp1 = must_ok(compile_ruleset(&rules_a, &alpha_a1, DEFAULT_MAX_STATES));
        let comp2 = must_ok(compile_ruleset(&rules_a, &alpha_a2, DEFAULT_MAX_STATES));
        let self_diff = must_ok(
            comp1
                .excluded_files
                .difference(&comp2.excluded_files, DEFAULT_MAX_STATES),
        );
        assert!(!self_diff.matches("a"));
        assert!(must_ok(comp1.matches_with_alphabet(&alpha_a2, "a")));

        // Insufficient alphabet supplied to rule-set compilation is rejected.
        assert!(matches!(
            compile_ruleset(&rules_b, &alpha_a1, DEFAULT_MAX_STATES),
            Err(PathProofError::InvalidInput(_))
        ));

        // Shared alphabet with additional distinctions supports both `a` and `b`.
        let shared = Alphabet::from_rulesets(&[&rules_a, &rules_b, &rules_extra]);
        let left = must_ok(compile_ruleset(&rules_a, &shared, DEFAULT_MAX_STATES));
        let right = must_ok(compile_ruleset(&rules_b, &shared, DEFAULT_MAX_STATES));

        let only_left = must_ok(
            left.excluded_files
                .difference(&right.excluded_files, DEFAULT_MAX_STATES),
        );
        let only_right = must_ok(
            right
                .excluded_files
                .difference(&left.excluded_files, DEFAULT_MAX_STATES),
        );

        assert!(only_left.matches("a"));
        assert!(!only_left.matches("b"));
        assert!(only_right.matches("b"));
        assert!(!only_right.matches("a"));
    }

    #[test]
    fn finding_b_normalized_path_universe_rejects_dot_and_dotdot_everywhere() {
        let valid_paths = [
            "a",
            ".env",
            ".gitignore",
            "...",
            "..config",
            "a.b",
            "a..b",
            "a/.env",
            "src/mod.rs",
            "src/.../mod.rs",
            "src/.hidden/file.txt",
        ];
        let invalid_paths = [
            "", "/", "/a", "a/", "a//b", ".", "..", "a/.", "a/..", "./a", "../a", "a/./b",
            "a/../b", "a/b/../c",
        ];

        // 1. Path-universe DFA.
        let broad_glob = parse("**\n", Dialect::Glob);
        let alpha = Alphabet::from_rulesets(&[&broad_glob]);
        let universe_dfa = must_ok(Dfa::path_universe(&alpha, DEFAULT_MAX_STATES));
        for path in valid_paths {
            assert!(universe_dfa.matches(path), "U DFA should accept '{path}'");
        }
        for path in invalid_paths {
            assert!(!universe_dfa.matches(path), "U DFA should reject '{path}'");
        }

        // 2. Compiled broad-match rule sets (`**` and `*` across dialects).
        for (dialect, src) in [
            (Dialect::Glob, "**\n"),
            (Dialect::GitIgnore, "**\n"),
            (Dialect::DockerIgnore, "**\n"),
            (Dialect::GitIgnore, "*\n"),
        ] {
            let rs = parse(src, dialect);
            let rs_alpha = Alphabet::from_rulesets(&[&rs]);
            let compiled = must_ok(compile_ruleset(&rs, &rs_alpha, DEFAULT_MAX_STATES));

            for path in valid_paths {
                assert!(
                    compiled.matches(path),
                    "broad rule '{src}' ({dialect}) should accept '{path}'"
                );
            }
            for path in invalid_paths {
                assert!(
                    !compiled.matches(path),
                    "broad rule '{src}' ({dialect}) should reject '{path}'"
                );
            }
        }

        // 3. Directory subtree construction (`append_slash_u`).
        let dist_rules = parse("dist\n", Dialect::DockerIgnore);
        let dist_alpha = Alphabet::from_rulesets(&[&dist_rules]);
        let base_nfa = must_ok(Nfa::from_pattern(&dist_rules.rules[0].pattern, &dist_alpha));
        let base_dfa = must_ok(Dfa::from_nfa(&base_nfa, DEFAULT_MAX_STATES));
        let subtree = must_ok(base_dfa.append_slash_u(&dist_alpha, DEFAULT_MAX_STATES));

        for valid_sub in [
            "dist/a",
            "dist/.env",
            "dist/...",
            "dist/..config",
            "dist/a/b.js",
            "dist/.../file.txt",
        ] {
            assert!(subtree.matches(valid_sub), "should accept '{valid_sub}'");
        }
        for invalid_sub in [
            "dist",
            "dist/",
            "dist//a",
            "dist/a/",
            "dist/.",
            "dist/..",
            "dist/a/.",
            "dist/a/..",
            "dist/a/./b",
            "dist/a/../b",
            "dist2/a",
        ] {
            assert!(
                !subtree.matches(invalid_sub),
                "should reject '{invalid_sub}'"
            );
        }

        // Empty DFA stays empty under append_slash_u.
        let empty = Dfa::empty(&dist_alpha);
        let empty_sub = must_ok(empty.append_slash_u(&dist_alpha, DEFAULT_MAX_STATES));
        assert!(!empty_sub.matches("dist/a"));
    }

    #[test]
    fn finding_c_ascii_and_shared_space_policy_are_consistent() {
        // Non-ASCII literal rules fail compilation explicitly instead of compiling to empty.
        for non_ascii_rule in ["café\n", "résumé.txt\n", "[é]\n"] {
            let rs = parse(non_ascii_rule, Dialect::Glob);
            let alpha = Alphabet::from_rulesets(&[&rs]);
            assert!(
                matches!(
                    compile_ruleset(&rs, &alpha, DEFAULT_MAX_STATES),
                    Err(PathProofError::InvalidInput(_))
                ),
                "expected non-ASCII rule {non_ascii_rule:?} to fail compilation"
            );
        }

        // Compiled broad DFA rejects non-ASCII, NUL, controls, and DEL safely.
        let broad = parse("**\n", Dialect::Glob);
        let broad_alpha = Alphabet::from_rulesets(&[&broad]);
        let broad_compiled = must_ok(compile_ruleset(&broad, &broad_alpha, DEFAULT_MAX_STATES));
        for unsupported in [
            "café",
            "résumé.txt",
            "src/文件.rs",
            "bad\0path",
            "bad\x01path",
            "bad\rpath",
            "bad\npath",
            "bad\x7fpath",
            "my file.txt", // space not referenced in `broad`
        ] {
            assert!(
                !broad_compiled.matches(unsupported),
                "should reject '{unsupported}'"
            );
        }
        assert!(broad_compiled.matches("ordinary_file-1.txt"));

        // Space explicitly referenced in ONE rule set propagates across the shared comparison alphabet.
        let left_space = parse("foo\\ \nmy file.txt\n", Dialect::Glob);
        let right_wild = parse("foo*\n", Dialect::Glob);
        let shared = Alphabet::from_rulesets(&[&left_space, &right_wild]);
        assert!(shared.allows_space());

        let left_c = must_ok(compile_ruleset(&left_space, &shared, DEFAULT_MAX_STATES));
        let right_c = must_ok(compile_ruleset(&right_wild, &shared, DEFAULT_MAX_STATES));
        let only_left = must_ok(
            left_c
                .excluded_files
                .difference(&right_c.excluded_files, DEFAULT_MAX_STATES),
        );
        let only_right = must_ok(
            right_c
                .excluded_files
                .difference(&left_c.excluded_files, DEFAULT_MAX_STATES),
        );

        for path in ["foo ", "fooa", "my file.txt", "bar"] {
            assert_eq!(left_c.matches(path), is_excluded(&left_space, path));
            assert_eq!(right_c.matches(path), is_excluded(&right_wild, path));
        }
        assert!(!only_left.matches("foo "));
        assert!(only_left.matches("my file.txt"));
        assert!(only_right.matches("fooa"));
        assert!(!only_right.matches("foo "));
    }

    #[test]
    fn finding_d_state_budget_boundaries_and_determinism() {
        let rs = parse("src/automata/dfa.rs\n*.log\n", Dialect::GitIgnore);
        let alpha = Alphabet::from_rulesets(&[&rs]);
        let nfa = must_ok(Nfa::from_pattern(&rs.rules[0].pattern, &alpha));

        // Zero budget fails cleanly everywhere.
        assert!(matches!(
            Dfa::from_nfa(&nfa, 0),
            Err(PathProofError::StateBudgetExceeded { limit: 0 })
        ));
        assert!(matches!(
            compile_ruleset(&rs, &alpha, 0),
            Err(PathProofError::StateBudgetExceeded { limit: 0 })
        ));

        // Exact required state count succeeds; one below fails cleanly.
        let dfa_a = must_ok(Dfa::from_nfa(&nfa, DEFAULT_MAX_STATES));
        let exact = dfa_a.state_count();
        assert!(exact > 1);
        let dfa_exact = must_ok(Dfa::from_nfa(&nfa, exact));
        assert_eq!(dfa_exact, dfa_a); // Deterministic across repeated constructions.
        assert!(matches!(
            Dfa::from_nfa(&nfa, exact - 1),
            Err(PathProofError::StateBudgetExceeded { limit }) if limit == exact - 1
        ));

        // Product construction exact boundary vs one below.
        let nfa_b = must_ok(Nfa::from_pattern(&rs.rules[1].pattern, &alpha));
        let dfa_b = must_ok(Dfa::from_nfa(&nfa_b, DEFAULT_MAX_STATES));
        let full_union = must_ok(dfa_a.union(&dfa_b, DEFAULT_MAX_STATES));
        let union_exact = full_union.state_count();
        assert_eq!(must_ok(dfa_a.union(&dfa_b, union_exact)), full_union);
        assert!(matches!(
            dfa_a.union(&dfa_b, union_exact - 1),
            Err(PathProofError::StateBudgetExceeded { limit }) if limit == union_exact - 1
        ));

        // Subtree construction exceeding limit fails cleanly.
        let full_sub = must_ok(dfa_a.append_slash_u(&alpha, DEFAULT_MAX_STATES));
        let sub_exact = full_sub.state_count();
        assert_eq!(must_ok(dfa_a.append_slash_u(&alpha, sub_exact)), full_sub);
        assert!(matches!(
            dfa_a.append_slash_u(&alpha, sub_exact - 1),
            Err(PathProofError::StateBudgetExceeded { limit }) if limit == sub_exact - 1
        ));

        // Rule-set compilation exceeding a modest limit fails cleanly.
        let many_rules = parse(
            "alpha/one.txt\nbeta/two.txt\ngamma/three.txt\ndelta/four.txt\n*.log\n!keep.log\n",
            Dialect::GitIgnore,
        );
        let many_alpha = Alphabet::from_rulesets(&[&many_rules]);
        assert!(matches!(
            compile_ruleset(&many_rules, &many_alpha, 12),
            Err(PathProofError::StateBudgetExceeded { limit: 12 })
        ));
    }

    #[test]
    fn boolean_laws_and_canonical_dialect_scenarios_match_reference() {
        // Boolean laws over compatible DFAs A and B.
        let rs_a = parse("*.rs\n", Dialect::Glob);
        let rs_b = parse("src/**\n", Dialect::Glob);
        let alpha = Alphabet::from_rulesets(&[&rs_a, &rs_b]);
        let a = must_ok(compile_ruleset(&rs_a, &alpha, DEFAULT_MAX_STATES)).excluded_files;
        let b = must_ok(compile_ruleset(&rs_b, &alpha, DEFAULT_MAX_STATES)).excluded_files;
        let empty = Dfa::empty(&alpha);
        let universe = must_ok(Dfa::path_universe(&alpha, DEFAULT_MAX_STATES));

        let a_or_a = must_ok(a.union(&a, DEFAULT_MAX_STATES));
        let a_and_a = must_ok(a.intersection(&a, DEFAULT_MAX_STATES));
        let a_minus_a = must_ok(a.difference(&a, DEFAULT_MAX_STATES));
        let a_minus_empty = must_ok(a.difference(&empty, DEFAULT_MAX_STATES));
        let a_and_empty = must_ok(a.intersection(&empty, DEFAULT_MAX_STATES));
        let a_minus_b = must_ok(a.difference(&b, DEFAULT_MAX_STATES));
        let b_minus_a = must_ok(b.difference(&a, DEFAULT_MAX_STATES));
        let a_comp_in_u = must_ok(a.complement().intersection(&universe, DEFAULT_MAX_STATES));

        let sample_paths = [
            "lib.rs",
            "main.txt",
            "src/lib.rs",
            "src/a/mod.rs",
            "notes.md",
        ];
        for path in sample_paths {
            assert_eq!(a_or_a.matches(path), a.matches(path));
            assert_eq!(a_and_a.matches(path), a.matches(path));
            assert!(!a_minus_a.matches(path));
            assert_eq!(a_minus_empty.matches(path), a.matches(path));
            assert!(!a_and_empty.matches(path));
            assert_eq!(a_comp_in_u.matches(path), !a.matches(path));
        }
        assert!(a_minus_b.matches("lib.rs"));
        assert!(!a_minus_b.matches("src/lib.rs"));
        assert!(b_minus_a.matches("src/lib.rs"));
        assert!(!b_minus_a.matches("lib.rs"));
        // Complement intersected with U still rejects invalid paths.
        assert!(!a_comp_in_u.matches(""));
        assert!(!a_comp_in_u.matches("a/../b"));

        // Accessor bounds safety check.
        assert_eq!(a.start(), 0);
        assert_eq!(a.num_classes(), alpha.num_classes());
        assert!(a.transition(a.start(), 0).is_some());
        assert_eq!(a.transition(a.start(), a.num_classes()), None);
        assert_eq!(a.transition(a.state_count(), 0), None);
        assert!(!a.is_accepting(a.state_count()));

        // GitIgnore vs DockerIgnore: dist/ + !dist/manifest.json
        let dist_src = "dist/\n!dist/manifest.json\n";
        let git_dist = parse(dist_src, Dialect::GitIgnore);
        let docker_dist = parse(dist_src, Dialect::DockerIgnore);
        let dist_alpha = Alphabet::from_rulesets(&[&git_dist, &docker_dist]);
        let git_c = must_ok(compile_ruleset(&git_dist, &dist_alpha, DEFAULT_MAX_STATES));
        let docker_c = must_ok(compile_ruleset(
            &docker_dist,
            &dist_alpha,
            DEFAULT_MAX_STATES,
        ));
        assert!(git_c.matches("dist/manifest.json"));
        assert!(git_c.matches("dist/bundle.js"));
        assert!(!docker_c.matches("dist/manifest.json"));
        assert!(docker_c.matches("dist/bundle.js"));

        // Nested .env: GitIgnore vs DockerIgnore
        let git_env = parse(".env\n", Dialect::GitIgnore);
        let docker_env = parse(".env\n", Dialect::DockerIgnore);
        let env_alpha = Alphabet::from_rulesets(&[&git_env, &docker_env]);
        let git_env_c = must_ok(compile_ruleset(&git_env, &env_alpha, DEFAULT_MAX_STATES));
        let docker_env_c = must_ok(compile_ruleset(&docker_env, &env_alpha, DEFAULT_MAX_STATES));
        assert!(git_env_c.matches(".env"));
        assert!(git_env_c.matches("a/.env"));
        assert!(docker_env_c.matches(".env"));
        assert!(!docker_env_c.matches("a/.env"));

        // Globstar: src/**/mod.rs
        let globstar = parse("src/**/mod.rs\n", Dialect::Glob);
        let gs_alpha = Alphabet::from_rulesets(&[&globstar]);
        let gs_c = must_ok(compile_ruleset(&globstar, &gs_alpha, DEFAULT_MAX_STATES));
        for m in ["src/mod.rs", "src/a/mod.rs", "src/a/b/mod.rs"] {
            assert!(gs_c.matches(m), "should match '{m}'");
        }
        for nm in ["src/mod.js", "src/a/mod.txt"] {
            assert!(!gs_c.matches(nm), "should not match '{nm}'");
        }
    }

    #[test]
    fn gitignore_directory_pruning_and_docker_glob_cases_match_reference() {
        let git_cases = [
            "dist/\n!dist/manifest.json\n",
            "dir/**\n!dir/a/b\n!dir/x\n",
            "*\n!dir/\n!dir/keep.txt\n",
            ".env\n!a/.env\n",
            "build/\n!build/\nbuild/tmp/\n",
            "",
        ];
        let paths = [
            "dist",
            "dist/manifest.json",
            "dist/bundle.js",
            "pkg/dist/manifest.json",
            "dir",
            "dir/x",
            "dir/a",
            "dir/a/b",
            "dir/a/c",
            "dir/keep.txt",
            "dir/drop.txt",
            "other/dir/keep.txt",
            ".env",
            "a/.env",
            "b/.env",
            "build/app.o",
            "build/tmp/cache",
        ];

        for source in git_cases {
            let rs = parse(source, Dialect::GitIgnore);
            let alpha = Alphabet::from_rulesets(&[&rs]);
            let compiled = must_ok(compile_ruleset(&rs, &alpha, DEFAULT_MAX_STATES));
            let Some(dirs) = compiled.excluded_dirs.as_ref() else {
                panic!("gitignore must retain excluded_dirs");
            };

            for path in paths {
                assert_eq!(compiled.matches(path), is_excluded(&rs, path));
                assert_eq!(dirs.matches(path), is_dir_excluded_git(&rs, path));
            }
        }

        let glob_rs = parse("src/**/*.rs\n!src/gen/\n!src/main.rs\n", Dialect::Glob);
        let glob_alpha = Alphabet::from_rulesets(&[&glob_rs]);
        let glob_c = must_ok(compile_ruleset(&glob_rs, &glob_alpha, DEFAULT_MAX_STATES));
        assert!(glob_c.excluded_dirs.is_none());
        for path in [
            "src/main.rs",
            "src/lib.rs",
            "src/a/mod.rs",
            "src/gen/out.rs",
            "src/gen/nested/out.rs",
            "src/gen",
            "tests/lib.rs",
        ] {
            assert_eq!(glob_c.matches(path), is_excluded(&glob_rs, path));
        }
    }
}
