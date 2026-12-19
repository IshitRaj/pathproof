use crate::automata::alphabet::Alphabet;
use crate::pattern::{Atom, Pattern};

/// Single state in a Thompson NFA over compressed [`Alphabet`] class IDs.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NfaState {
    /// Epsilon (`ε`) transitions to target state indices.
    pub epsilons: Vec<usize>,
    /// Labeled transitions `(class_id, target_state)` consuming one alphabet class.
    pub transitions: Vec<(usize, usize)>,
}

/// Thompson nondeterministic finite automaton over compressed [`Alphabet`] class IDs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Nfa {
    states: Vec<NfaState>,
    start: usize,
    accept: usize,
    num_classes: usize,
}

impl Nfa {
    /// Constructs an NFA accepting the empty language (`∅`).
    #[must_use]
    pub fn empty(num_classes: usize) -> Self {
        Self {
            states: vec![NfaState::default(), NfaState::default()],
            start: 0,
            accept: 1,
            num_classes,
        }
    }

    /// Constructs an NFA accepting the valid relative POSIX path universe `U = seg ('/' seg)*`,
    /// where each segment `seg` is one or more non-slash bytes in `alphabet`.
    #[must_use]
    pub fn path_universe(alphabet: &Alphabet) -> Self {
        let mut nfa = Self {
            states: Vec::with_capacity(2),
            start: 0,
            accept: 0,
            num_classes: alphabet.num_classes(),
        };
        let (entry, in_seg) = nfa.build_path_universe_fragment(alphabet);
        nfa.start = entry;
        nfa.accept = in_seg;
        nfa
    }

    /// Compiles a parsed [`Pattern`] (anchored or unanchored) into a Thompson NFA.
    ///
    /// On all valid normalized relative paths in `U`, the resulting language agrees exactly
    /// with [`crate::reference::pattern_matches`].
    #[must_use]
    pub fn from_pattern(pattern: &Pattern, alphabet: &Alphabet) -> Self {
        if pattern.is_empty() {
            return Self::empty(alphabet.num_classes());
        }

        let mut nfa = Self {
            states: Vec::new(),
            start: 0,
            accept: 0,
            num_classes: alphabet.num_classes(),
        };

        let start = nfa.add_state();
        let mut cur_end = start;

        // Unanchored patterns match at the root or after any `(seg '/')+` directory prefix.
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
        nfa
    }

    /// Returns a new NFA accepting `L(self) · "/" · U`, matching every path strictly
    /// underneath a directory matched by `self`.
    #[must_use]
    pub fn concat_slash_u(&self, alphabet: &Alphabet) -> Self {
        let mut combined = self.clone();
        let old_accept = combined.accept;
        let (u_start, u_accept) = combined.build_path_universe_fragment(alphabet);
        combined.add_transition(old_accept, alphabet.slash_class(), u_start);
        combined.accept = u_accept;
        combined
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
    pub const fn num_classes(&self) -> usize {
        self.num_classes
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

    /// Simulates this NFA directly over `path` using `alphabet`.
    ///
    /// Returns `false` if `path` contains any byte outside the valid ASCII path range.
    #[must_use]
    pub fn matches(&self, path: &str, alphabet: &Alphabet) -> bool {
        let mut current = self.epsilon_closure(&[self.start]);
        let mut next_seeds = Vec::new();

        for &byte in path.as_bytes() {
            let Some(class_id) = alphabet.class_of(byte) else {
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
            Atom::GlobStarTail => self.build_path_universe_fragment(alphabet),
        }
    }

    /// Fragment for `([^/]+ '/')*`: zero or more non-empty directory segments ending in `'/'`.
    fn build_globstar_prefix_fragment(&mut self, alphabet: &Alphabet) -> (usize, usize) {
        let entry = self.add_state();
        let in_seg = self.add_state();
        for class_id in alphabet.non_slash_classes() {
            self.add_transition(entry, class_id, in_seg);
            self.add_transition(in_seg, class_id, in_seg);
        }
        self.add_transition(in_seg, alphabet.slash_class(), entry);
        (entry, entry)
    }

    /// Fragment for `[^/]+ ('/' [^/]+)*`: any non-empty valid relative path suffix `U`.
    fn build_path_universe_fragment(&mut self, alphabet: &Alphabet) -> (usize, usize) {
        let entry = self.add_state();
        let in_seg = self.add_state();
        for class_id in alphabet.non_slash_classes() {
            self.add_transition(entry, class_id, in_seg);
            self.add_transition(in_seg, class_id, in_seg);
        }
        self.add_transition(in_seg, alphabet.slash_class(), entry);
        (entry, in_seg)
    }
}

#[cfg(test)]
mod tests {
    use crate::automata::alphabet::Alphabet;
    use crate::dialect::Dialect;
    use crate::pattern::{ParseOptions, RuleSet};
    use crate::reference::{ancestors, pattern_matches};

    use super::Nfa;

    fn parse(input: &str, dialect: Dialect) -> RuleSet {
        match RuleSet::parse(input, dialect, ParseOptions::default()) {
            Ok(rs) => rs,
            Err(err) => panic!("parse failed: {err}"),
        }
    }

    #[test]
    fn path_universe_accepts_only_valid_relative_posix_paths() {
        let rules = parse(".env\n", Dialect::GitIgnore);
        let alpha = Alphabet::from_rulesets(&[&rules]);
        let universe = Nfa::path_universe(&alpha);

        for valid in ["a", ".env", "a/b", "src/automata/nfa.rs", "foo bar/baz"] {
            assert!(universe.matches(valid, &alpha), "should accept '{valid}'");
        }
        for invalid in ["", "/", "/a", "a/", "a//b", "a/b/", "bad\0path", "café"] {
            assert!(
                !universe.matches(invalid, &alpha),
                "should reject '{invalid}'"
            );
        }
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
            let nfa = Nfa::from_pattern(pattern, &alpha);

            for path in paths {
                let expected = pattern_matches(pattern, path, dialect);
                let actual = nfa.matches(path, &alpha);
                assert_eq!(
                    actual, expected,
                    "mismatch for dialect={dialect} pattern='{rule_text}' path='{path}'"
                );
            }
        }
    }

    #[test]
    fn concat_slash_u_matches_strict_directory_subtrees() {
        let git_rules = parse("dist/\n", Dialect::GitIgnore);
        let docker_rules = parse("dist/\n", Dialect::DockerIgnore);
        let alpha = Alphabet::from_rulesets(&[&git_rules, &docker_rules]);

        let git_subtree =
            Nfa::from_pattern(&git_rules.rules[0].pattern, &alpha).concat_slash_u(&alpha);
        let docker_subtree =
            Nfa::from_pattern(&docker_rules.rules[0].pattern, &alpha).concat_slash_u(&alpha);

        let paths = [
            "dist",
            "dist/a",
            "dist/a/b.js",
            "pkg/dist",
            "pkg/dist/bundle.js",
            "dist2/a",
            "mydist/a",
        ];

        for path in paths {
            let expected_git = ancestors(path)
                .any(|dir| pattern_matches(&git_rules.rules[0].pattern, dir, Dialect::GitIgnore));
            assert_eq!(
                git_subtree.matches(path, &alpha),
                expected_git,
                "git subtree mismatch for '{path}'"
            );

            let expected_docker = ancestors(path).any(|dir| {
                pattern_matches(&docker_rules.rules[0].pattern, dir, Dialect::DockerIgnore)
            });
            assert_eq!(
                docker_subtree.matches(path, &alpha),
                expected_docker,
                "docker subtree mismatch for '{path}'"
            );
        }
    }

    #[test]
    fn non_ascii_literal_never_panics_or_misclassifies() {
        let rs = parse("café\n", Dialect::Glob);
        let alpha = Alphabet::from_rulesets(&[&rs]);
        let nfa = Nfa::from_pattern(&rs.rules[0].pattern, &alpha);

        assert!(!nfa.matches("cafe", &alpha));
        assert!(!nfa.matches("café", &alpha));
        assert!(!nfa.matches("caf\0", &alpha));
    }
}
