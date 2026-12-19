use crate::automata::alphabet::Alphabet;
use crate::error::{PathProofError, Result};
use crate::pattern::{Atom, Pattern};

/// Single state in a Thompson NFA over compressed [`Alphabet`] class IDs.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NfaState {
    /// Epsilon (`ε`) transitions to target state indices.
    pub epsilons: Vec<usize>,
    /// Labeled transitions `(class_id, target_state)` consuming one alphabet class.
    pub transitions: Vec<(usize, usize)>,
}

/// Thompson nondeterministic finite automaton bound to a specific [`Alphabet`].
///
/// Storing an [`Alphabet`] handle (cheap `Arc` clone) guarantees that determinization,
/// subtree concatenation, and matching always interpret class IDs against the exact
/// byte-to-class mapping used during compilation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Nfa {
    states: Vec<NfaState>,
    start: usize,
    accept: usize,
    alphabet: Alphabet,
}

/// Appends the canonical 4-state normalized path-universe fragment `U` to `states`,
/// returning `(seg_start, valid_seg)`.
///
/// Accepted paths are canonical normalized relative POSIX paths (`seg ('/' seg)*`) over
/// `alphabet`, where each segment is non-empty and never equal to `"."` or `".."`:
/// - `seg_start`: beginning of a segment (non-accepting; `'/'` is forbidden)
/// - `one_dot`: segment is currently `"."` (non-accepting; `'/'` is forbidden)
/// - `two_dots`: segment is currently `".."` (non-accepting; `'/'` is forbidden)
/// - `valid_seg`: segment is valid and non-special (accepting; `'/'` returns to `seg_start`)
///
/// Reusing this single fragment across [`Nfa::path_universe`], globstar compilation,
/// [`Nfa::concat_slash_u`], and [`crate::automata::Dfa::append_slash_u`] guarantees one
/// consistent definition of `U` across the entire automata engine.
pub(crate) fn append_path_universe_fragment(
    states: &mut Vec<NfaState>,
    alphabet: &Alphabet,
) -> (usize, usize) {
    let seg_start = states.len();
    let one_dot = seg_start + 1;
    let two_dots = seg_start + 2;
    let valid_seg = seg_start + 3;

    let dot = alphabet.dot_class();
    let slash = alphabet.slash_class();

    let mut start_state = NfaState::default();
    let mut one_dot_state = NfaState::default();
    let mut two_dots_state = NfaState::default();
    let mut valid_state = NfaState::default();

    // Track `.` and `..` separately so `/` can never terminate a special dot segment,
    // while a third `.` (`...`) or any non-dot byte (`.env`, `..config`) promotes to valid.
    start_state.transitions.push((dot, one_dot));
    one_dot_state.transitions.push((dot, two_dots));
    two_dots_state.transitions.push((dot, valid_seg));
    valid_state.transitions.push((dot, valid_seg));

    for class_id in alphabet.other_segment_classes() {
        start_state.transitions.push((class_id, valid_seg));
        one_dot_state.transitions.push((class_id, valid_seg));
        two_dots_state.transitions.push((class_id, valid_seg));
        valid_state.transitions.push((class_id, valid_seg));
    }

    valid_state.transitions.push((slash, seg_start));

    states.push(start_state);
    states.push(one_dot_state);
    states.push(two_dots_state);
    states.push(valid_state);

    (seg_start, valid_seg)
}

impl Nfa {
    /// Constructs an NFA accepting the empty language (`∅`) bound to `alphabet`.
    #[must_use]
    pub fn empty(alphabet: &Alphabet) -> Self {
        Self {
            states: vec![NfaState::default(), NfaState::default()],
            start: 0,
            accept: 1,
            alphabet: alphabet.clone(),
        }
    }

    /// Constructs an NFA accepting the canonical normalized relative POSIX path universe `U`
    /// over `alphabet` (rejecting empty segments, leading/trailing `/`, `.`, and `..`).
    #[must_use]
    pub fn path_universe(alphabet: &Alphabet) -> Self {
        let mut states = Vec::with_capacity(4);
        let (seg_start, valid_seg) = append_path_universe_fragment(&mut states, alphabet);
        Self {
            states,
            start: seg_start,
            accept: valid_seg,
            alphabet: alphabet.clone(),
        }
    }

    /// Compiles a parsed [`Pattern`] (anchored or unanchored) into a Thompson NFA over `alphabet`.
    ///
    /// Validates first that every literal and character-class predicate in `pattern` lies within
    /// the supported printable ASCII proof domain and is represented exactly (without byte
    /// aliasing) in `alphabet`.
    pub fn from_pattern(pattern: &Pattern, alphabet: &Alphabet) -> Result<Self> {
        alphabet.validate_pattern(pattern)?;

        if pattern.is_empty() {
            return Ok(Self::empty(alphabet));
        }

        let mut nfa = Self {
            states: Vec::new(),
            start: 0,
            accept: 0,
            alphabet: alphabet.clone(),
        };

        let start = nfa.add_state();
        let mut cur_end = start;

        // Unanchored patterns match at the root or after any `(valid_seg '/')+` directory prefix.
        let needs_unanchored_prefix = !pattern.anchored
            && !matches!(pattern.atoms.first(), Some(Atom::GlobStarPrefix))
            && pattern.atoms.as_slice() != [Atom::GlobStarTail];

        if needs_unanchored_prefix {
            let (frag_start, frag_end) = nfa.build_globstar_prefix_fragment(alphabet);
            nfa.add_epsilon(cur_end, frag_start);
            cur_end = frag_end;
        }

        for atom in &pattern.atoms {
            let (frag_start, frag_end) = nfa.build_atom_fragment(atom, alphabet);
            nfa.add_epsilon(cur_end, frag_start);
            cur_end = frag_end;
        }

        nfa.start = start;
        nfa.accept = cur_end;
        Ok(nfa)
    }

    /// Returns a new NFA accepting `L(self) · "/" · U`, matching every canonical path strictly
    /// underneath a directory matched by `self`.
    ///
    /// Returns [`PathProofError::InvalidInput`] if `alphabet` is incompatible with `self.alphabet()`.
    pub fn concat_slash_u(&self, alphabet: &Alphabet) -> Result<Self> {
        if !self.alphabet.is_compatible_with(alphabet) {
            return Err(PathProofError::InvalidInput(
                "cannot concatenate subtree using an incompatible alphabet".into(),
            ));
        }

        let mut combined = self.clone();
        let old_accept = combined.accept;
        let (u_start, u_accept) = append_path_universe_fragment(&mut combined.states, alphabet);
        combined.add_transition(old_accept, alphabet.slash_class(), u_start);
        combined.accept = u_accept;
        Ok(combined)
    }

    /// Alphabet this NFA was compiled over.
    #[must_use]
    pub fn alphabet(&self) -> &Alphabet {
        &self.alphabet
    }

    /// Start state index.
    #[must_use]
    pub const fn start(&self) -> usize {
        self.start
    }

    /// Accepting state index.
    #[must_use]
    pub const fn accept(&self) -> usize {
        self.accept
    }

    /// Number of states in this NFA.
    #[must_use]
    pub fn num_states(&self) -> usize {
        self.states.len()
    }

    /// Number of alphabet equivalence classes this NFA was built over.
    #[must_use]
    pub fn num_classes(&self) -> usize {
        self.alphabet.num_classes()
    }

    /// Read-only view of all NFA states indexed by state ID.
    #[must_use]
    pub fn states(&self) -> &[NfaState] {
        &self.states
    }

    /// Computes the sorted, deduplicated epsilon-closure of `seeds`.
    #[must_use]
    pub fn epsilon_closure(&self, seeds: &[usize]) -> Vec<usize> {
        let mut visited = vec![false; self.states.len()];
        let mut stack = Vec::new();
        let mut closure = Vec::new();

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
            let Some(state) = self.states.get(state_id) else {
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

        closure.sort_unstable();
        closure
    }

    /// Simulates this NFA directly over `path` using the NFA's own [`Alphabet`].
    ///
    /// Returns `false` immediately if `path` contains any byte outside this NFA's supported
    /// printable ASCII domain (including control characters, non-ASCII UTF-8 bytes, or `' '`
    /// when `!self.alphabet().allows_space()`).
    #[must_use]
    pub fn matches(&self, path: &str) -> bool {
        let mut current = self.epsilon_closure(&[self.start]);
        let mut next_seeds = Vec::new();

        for &byte in path.as_bytes() {
            let Some(class_id) = self.alphabet.class_of(byte) else {
                return false;
            };

            next_seeds.clear();
            for &state_id in &current {
                let Some(state) = self.states.get(state_id) else {
                    continue;
                };
                for &(trans_class, target) in &state.transitions {
                    if trans_class == class_id {
                        next_seeds.push(target);
                    }
                }
            }

            if next_seeds.is_empty() {
                return false;
            }
            current = self.epsilon_closure(&next_seeds);
        }

        current.contains(&self.accept)
    }

    /// Simulates this NFA over `path` after verifying that `alphabet` is compatible with
    /// `self.alphabet()`, returning [`PathProofError::InvalidInput`] on mismatch.
    pub fn matches_with_alphabet(&self, alphabet: &Alphabet, path: &str) -> Result<bool> {
        if !self.alphabet.is_compatible_with(alphabet) {
            return Err(PathProofError::InvalidInput(
                "cannot match NFA using an incompatible alphabet".into(),
            ));
        }
        Ok(self.matches(path))
    }

    fn add_state(&mut self) -> usize {
        let id = self.states.len();
        self.states.push(NfaState::default());
        id
    }

    fn add_epsilon(&mut self, from: usize, to: usize) {
        if let Some(state) = self.states.get_mut(from) {
            state.epsilons.push(to);
        }
    }

    fn add_transition(&mut self, from: usize, class_id: usize, to: usize) {
        if let Some(state) = self.states.get_mut(from) {
            state.transitions.push((class_id, to));
        }
    }

    fn build_atom_fragment(&mut self, atom: &Atom, alphabet: &Alphabet) -> (usize, usize) {
        match atom {
            Atom::Literal(byte) => {
                let start = self.add_state();
                let end = self.add_state();
                if let Some(class_id) = alphabet.class_of(*byte) {
                    self.add_transition(start, class_id, end);
                }
                (start, end)
            }
            Atom::Slash => {
                let start = self.add_state();
                let end = self.add_state();
                self.add_transition(start, alphabet.slash_class(), end);
                (start, end)
            }
            Atom::AnyChar => {
                let start = self.add_state();
                let end = self.add_state();
                for class_id in alphabet.non_slash_classes() {
                    self.add_transition(start, class_id, end);
                }
                (start, end)
            }
            Atom::Star => {
                let loop_state = self.add_state();
                for class_id in alphabet.non_slash_classes() {
                    self.add_transition(loop_state, class_id, loop_state);
                }
                (loop_state, loop_state)
            }
            Atom::Class(char_class) => {
                let start = self.add_state();
                let end = self.add_state();
                for class_id in alphabet.classes_matching(char_class) {
                    self.add_transition(start, class_id, end);
                }
                (start, end)
            }
            Atom::GlobStarPrefix => self.build_globstar_prefix_fragment(alphabet),
            Atom::GlobStarTail => append_path_universe_fragment(&mut self.states, alphabet),
        }
    }

    /// Fragment for `(valid_seg '/')*`: zero or more normalized directory segments ending in `'/'`.
    fn build_globstar_prefix_fragment(&mut self, alphabet: &Alphabet) -> (usize, usize) {
        let (seg_start, _valid_seg) = append_path_universe_fragment(&mut self.states, alphabet);
        (seg_start, seg_start)
    }
}

#[cfg(test)]
mod tests {
    use crate::automata::alphabet::Alphabet;
    use crate::dialect::Dialect;
    use crate::error::PathProofError;
    use crate::pattern::{ParseOptions, RuleSet};
    use crate::reference::{ancestors, pattern_matches};

    use super::Nfa;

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
    fn path_universe_accepts_only_canonical_normalized_relative_paths() {
        let rules = parse(".env\n", Dialect::GitIgnore);
        let alpha = Alphabet::from_rulesets(&[&rules]);
        let universe = Nfa::path_universe(&alpha);

        for valid in [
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
        ] {
            assert!(universe.matches(valid), "should accept '{valid}'");
        }
        for invalid in [
            "",
            "/",
            "/a",
            "a/",
            "a//b",
            "a/b/",
            ".",
            "..",
            "a/.",
            "a/..",
            "./a",
            "../a",
            "a/./b",
            "a/../b",
            "a/b/../c",
            "foo bar/baz",
            "bad\0path",
            "café",
            "résumé.txt",
            "src/文件.rs",
        ] {
            assert!(!universe.matches(invalid), "should reject '{invalid}'");
        }

        // When a rule explicitly references space, space becomes valid inside path_universe.
        let space_rules = parse("foo\\ \n", Dialect::Glob);
        let space_alpha = Alphabet::from_rulesets(&[&space_rules]);
        let space_universe = Nfa::path_universe(&space_alpha);
        assert!(space_universe.matches("foo bar/baz"));
        assert!(!space_universe.matches("foo/../bar"));
    }

    #[test]
    fn nfa_matches_reference_across_pattern_constructs() {
        let cases = [
            (Dialect::GitIgnore, ".env"),
            (Dialect::DockerIgnore, ".env"),
            (Dialect::GitIgnore, "/root.txt"),
            (Dialect::GitIgnore, "dist/manifest.json"),
            (Dialect::Glob, "*.rs"),
            (Dialect::GitIgnore, "*.log"),
            (Dialect::Glob, "file?.txt"),
            (Dialect::Glob, "src/*/mod.rs"),
            (Dialect::Glob, "src/**/mod.rs"),
            (Dialect::GitIgnore, "**/foo/*.rs"),
            (Dialect::GitIgnore, "logs/**"),
            (Dialect::GitIgnore, "**"),
            (Dialect::GitIgnore, "[a-z][!0-9].txt"),
            (Dialect::DockerIgnore, "[^0-9][a-c].js"),
            (Dialect::GitIgnore, "[z-a]"),
            (Dialect::GitIgnore, "*"),
            (Dialect::Glob, "foo\\ "),
        ];

        let paths = [
            ".env",
            "a/.env",
            "a/b/.env",
            "foo ",
            "a/foo ",
            "root.txt",
            "dir/root.txt",
            "dist/manifest.json",
            "a/dist/manifest.json",
            "lib.rs",
            "src/lib.rs",
            "app.log",
            "var/app.log",
            "file1.txt",
            "file12.txt",
            "file/.txt",
            "src/mod.rs",
            "src/a/mod.rs",
            "src/a/b/mod.rs",
            "foo/a.rs",
            "x/y/foo/bar.rs",
            "logs",
            "logs/a",
            "logs/a/b.txt",
            "ab.txt",
            "a5.txt",
            "5a.txt",
            "xa.js",
            "1a.js",
            "xd.js",
        ];

        for (dialect, rule_text) in cases {
            let rs = parse(rule_text, dialect);
            let alpha = Alphabet::from_rulesets(&[&rs]);
            let pattern = &rs.rules[0].pattern;
            let nfa = must_ok(Nfa::from_pattern(pattern, &alpha));

            for path in paths {
                if path.contains(' ') && !alpha.allows_space() {
                    assert!(!nfa.matches(path));
                    continue;
                }
                let expected = pattern_matches(pattern, path, dialect);
                let actual = nfa.matches(path);
                assert_eq!(
                    actual, expected,
                    "mismatch for dialect={dialect} pattern='{rule_text}' path='{path}'"
                );
            }
        }
    }

    #[test]
    fn concat_slash_u_matches_strict_normalized_directory_subtrees() {
        let git_rules = parse("dist/\n", Dialect::GitIgnore);
        let docker_rules = parse("dist/\n", Dialect::DockerIgnore);
        let alpha = Alphabet::from_rulesets(&[&git_rules, &docker_rules]);

        let git_subtree = must_ok(
            must_ok(Nfa::from_pattern(&git_rules.rules[0].pattern, &alpha)).concat_slash_u(&alpha),
        );
        let docker_subtree = must_ok(
            must_ok(Nfa::from_pattern(&docker_rules.rules[0].pattern, &alpha))
                .concat_slash_u(&alpha),
        );

        let paths = [
            "dist",
            "dist/a",
            "dist/a/b.js",
            "dist/.env",
            "dist/.../a",
            "pkg/dist",
            "pkg/dist/bundle.js",
            "dist2/a",
            "mydist/a",
        ];

        for path in paths {
            let expected_git = ancestors(path)
                .any(|dir| pattern_matches(&git_rules.rules[0].pattern, dir, Dialect::GitIgnore));
            assert_eq!(
                git_subtree.matches(path),
                expected_git,
                "git subtree mismatch for '{path}'"
            );

            let expected_docker = ancestors(path).any(|dir| {
                pattern_matches(&docker_rules.rules[0].pattern, dir, Dialect::DockerIgnore)
            });
            assert_eq!(
                docker_subtree.matches(path),
                expected_docker,
                "docker subtree mismatch for '{path}'"
            );
        }

        // Unnormalized dot segments underneath a matched directory must be rejected.
        for bad in ["dist/.", "dist/..", "dist/a/./b", "dist/a/../b"] {
            assert!(!git_subtree.matches(bad), "should reject '{bad}'");
            assert!(!docker_subtree.matches(bad), "should reject '{bad}'");
        }
    }

    #[test]
    fn rejects_non_ascii_rule_literals_and_incompatible_alphabets() {
        let non_ascii = parse("café\n", Dialect::Glob);
        let alpha = Alphabet::from_rulesets(&[&non_ascii]);
        assert!(matches!(
            Nfa::from_pattern(&non_ascii.rules[0].pattern, &alpha),
            Err(PathProofError::InvalidInput(_))
        ));

        let a_rs = parse("a\n", Dialect::Glob);
        let b_rs = parse("b\n", Dialect::Glob);
        let alpha_a = Alphabet::from_rulesets(&[&a_rs]);
        let alpha_b = Alphabet::from_rulesets(&[&b_rs]);
        assert_eq!(alpha_a.num_classes(), alpha_b.num_classes());

        let nfa_a = must_ok(Nfa::from_pattern(&a_rs.rules[0].pattern, &alpha_a));
        assert!(matches!(
            nfa_a.matches_with_alphabet(&alpha_b, "a"),
            Err(PathProofError::InvalidInput(_))
        ));
        assert!(matches!(
            nfa_a.concat_slash_u(&alpha_b),
            Err(PathProofError::InvalidInput(_))
        ));
        assert!(!nfa_a.matches("café"));
        assert!(!nfa_a.matches("a\0"));
    }
}
