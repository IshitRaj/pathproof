use std::sync::Arc;

use crate::error::{PathProofError, Result};
use crate::pattern::{Atom, CharClass, Pattern, RuleSet};

/// Lowest printable ASCII byte including space (`' '`, `0x20`).
pub const MIN_PATH_BYTE: u8 = 0x20;

/// Lowest non-space printable ASCII byte (`'!'`, `0x21`), the default lower bound per SPEC §3.2.
pub const MIN_NON_SPACE_PATH_BYTE: u8 = 0x21;

/// Highest printable ASCII byte (`'~'`, `0x7E`).
pub const MAX_PATH_BYTE: u8 = 0x7E;

const VALID_BYTE_COUNT: usize = (MAX_PATH_BYTE - MIN_PATH_BYTE) as usize + 1;
const ALL_PRINTABLE_MASK: u128 = (1u128 << VALID_BYTE_COUNT) - 1;
const SPACE_MASK: u128 = 1u128 << (b' ' - MIN_PATH_BYTE);
const NON_SPACE_PRINTABLE_MASK: u128 = ALL_PRINTABLE_MASK & !SPACE_MASK;
const SLASH_MASK: u128 = 1u128 << (b'/' - MIN_PATH_BYTE);
const DOT_MASK: u128 = 1u128 << (b'.' - MIN_PATH_BYTE);

#[derive(Debug, PartialEq, Eq)]
struct AlphabetData {
    byte_to_class: [Option<usize>; 256],
    class_masks: Vec<u128>,
    representatives: Vec<u8>,
    slash_class: usize,
    dot_class: usize,
    allows_space: bool,
}

/// Immutable, cheaply cloneable compressed byte alphabet over the supported ASCII path domain.
///
/// Per SPEC §3.2, the supported proof domain consists of printable ASCII bytes `0x21..=0x7E`,
/// plus space `' '` (`0x20`) whenever any pattern in the shared comparison context explicitly
/// references space (via a literal space, an escaped space such as `\ `, or a character-class
/// range containing `' '`). Wildcards (`*`, `?`, `**`) alone do not enable space.
///
/// Both `'/'` and `'.'` are always isolated into their own dedicated equivalence classes so
/// the normalized path-universe automaton `U` can distinguish path separators and special
/// `.` / `..` segments from ordinary characters even when the input rules contain no `.`.
///
/// Equality compares exact byte-to-class mappings (with an `Arc::ptr_eq` fast path), so
/// independently constructed but structurally identical alphabets are compatible while two
/// alphabets with the same class count but different byte meanings are never treated as equal.
#[derive(Debug, Clone)]
pub struct Alphabet {
    inner: Arc<AlphabetData>,
}

impl PartialEq for Alphabet {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.inner, &other.inner) || self.inner == other.inner
    }
}

impl Eq for Alphabet {}

impl Alphabet {
    /// Builds a shared minimal equivalence-class alphabet for one or more [`RuleSet`]s.
    ///
    /// When comparing two rule sets (e.g. `left` vs. `right`), pass **both** rule sets
    /// together (`Alphabet::from_rulesets(&[&left, &right])`) so both compiled automata
    /// share the exact same byte-to-class mapping and conditional space domain.
    #[must_use]
    pub fn from_rulesets(rulesets: &[&RuleSet]) -> Self {
        let patterns = rulesets
            .iter()
            .flat_map(|rs| rs.rules.iter().map(|rule| &rule.pattern));
        Self::from_patterns(patterns)
    }

    /// Builds a minimal equivalence-class alphabet for an iterator of [`Pattern`]s.
    #[must_use]
    pub fn from_patterns<'a>(patterns: impl IntoIterator<Item = &'a Pattern>) -> Self {
        let patterns: Vec<&Pattern> = patterns.into_iter().collect();
        let allows_space = patterns
            .iter()
            .any(|pattern| pattern_explicitly_references_space(pattern));
        let valid_mask = if allows_space {
            ALL_PRINTABLE_MASK
        } else {
            NON_SPACE_PRINTABLE_MASK
        };

        // Always isolate `'/'` and `'.'` so path-universe normalization can reject `.` and `..`
        // segments even when input patterns contain no literal dot.
        let mut partitions = vec![SLASH_MASK, DOT_MASK, valid_mask & !SLASH_MASK & !DOT_MASK];

        for pattern in patterns {
            for atom in &pattern.atoms {
                match atom {
                    Atom::Literal(byte) => {
                        if let Some(mask) = byte_bit_in(*byte, valid_mask) {
                            refine_partitions(&mut partitions, mask, valid_mask);
                        }
                    }
                    Atom::Class(char_class) => {
                        let mask = char_class_mask(char_class, valid_mask);
                        refine_partitions(&mut partitions, mask, valid_mask);
                    }
                    Atom::Slash
                    | Atom::AnyChar
                    | Atom::Star
                    | Atom::GlobStarPrefix
                    | Atom::GlobStarTail => {}
                }
            }
        }

        // Pair each equivalence class with its readable canonical byte and sort deterministically.
        let mut classes: Vec<(u128, u8)> = partitions
            .into_iter()
            .map(|mask| (mask, canonical_rep(mask)))
            .collect();
        classes.sort_by_key(|&(_, rep)| rep_rank(rep));

        let mut byte_to_class = [None; 256];
        let mut class_masks = Vec::with_capacity(classes.len());
        let mut representatives = Vec::with_capacity(classes.len());
        let mut slash_class = 0;
        let mut dot_class = 0;

        for (class_id, &(mask, rep)) in classes.iter().enumerate() {
            class_masks.push(mask);
            representatives.push(rep);
            if rep == b'/' {
                slash_class = class_id;
            } else if rep == b'.' {
                dot_class = class_id;
            }
            for byte in MIN_PATH_BYTE..=MAX_PATH_BYTE {
                if (mask & (1u128 << (byte - MIN_PATH_BYTE))) != 0 {
                    byte_to_class[usize::from(byte)] = Some(class_id);
                }
            }
        }

        Self {
            inner: Arc::new(AlphabetData {
                byte_to_class,
                class_masks,
                representatives,
                slash_class,
                dot_class,
                allows_space,
            }),
        }
    }

    /// Total number of compressed equivalence classes.
    #[must_use]
    pub fn num_classes(&self) -> usize {
        self.inner.representatives.len()
    }

    /// Equivalence class ID reserved exclusively for `'/'`.
    #[must_use]
    pub fn slash_class(&self) -> usize {
        self.inner.slash_class
    }

    /// Equivalence class ID reserved exclusively for `'.'`.
    #[must_use]
    pub fn dot_class(&self) -> usize {
        self.inner.dot_class
    }

    /// Returns `true` if ASCII space (`' '`, `0x20`) is part of this alphabet's path domain.
    #[must_use]
    pub fn allows_space(&self) -> bool {
        self.inner.allows_space
    }

    /// Returns `true` if `other` has the exact same byte-to-class mapping and path domain.
    #[must_use]
    pub fn is_compatible_with(&self, other: &Self) -> bool {
        self == other
    }

    /// Returns the equivalence class ID for `byte`, or `None` if `byte` is outside this
    /// alphabet's supported printable ASCII domain.
    #[must_use]
    pub fn class_of(&self, byte: u8) -> Option<usize> {
        self.inner.byte_to_class[usize::from(byte)]
    }

    /// Returns the canonical representative byte for `class_id`, if valid.
    #[must_use]
    pub fn representative(&self, class_id: usize) -> Option<u8> {
        self.inner.representatives.get(class_id).copied()
    }

    /// Slice of canonical representative bytes indexed by class ID.
    #[must_use]
    pub fn representatives(&self) -> &[u8] {
        &self.inner.representatives
    }

    /// Iterates over every equivalence class ID other than `'/'`.
    pub fn non_slash_classes(&self) -> impl Iterator<Item = usize> + '_ {
        let slash = self.inner.slash_class;
        (0..self.num_classes()).filter(move |&cid| cid != slash)
    }

    /// Iterates over every equivalence class ID other than `'/'` and `'.'`.
    pub fn other_segment_classes(&self) -> impl Iterator<Item = usize> + '_ {
        let slash = self.inner.slash_class;
        let dot = self.inner.dot_class;
        (0..self.num_classes()).filter(move |&cid| cid != slash && cid != dot)
    }

    /// Iterates over every equivalence class ID whose bytes match `char_class`.
    pub fn classes_matching<'a>(
        &'a self,
        char_class: &'a CharClass,
    ) -> impl Iterator<Item = usize> + 'a {
        self.inner
            .representatives
            .iter()
            .enumerate()
            .filter_map(|(cid, &rep)| char_class.matches_byte(rep).then_some(cid))
    }

    /// Verifies that every byte predicate in `pattern` lies within the supported printable
    /// ASCII proof domain and is represented **exactly** (without byte aliasing) by `self`.
    ///
    /// Returns [`PathProofError::InvalidInput`] if `pattern` references control or non-ASCII
    /// bytes, references space when `!self.allows_space()`, or distinguishes bytes that `self`
    /// groups into the same equivalence class.
    pub fn validate_pattern(&self, pattern: &Pattern) -> Result<()> {
        let valid_mask = self.valid_mask();

        for atom in &pattern.atoms {
            match atom {
                Atom::Literal(byte) => self.validate_literal(*byte, valid_mask)?,
                Atom::Class(char_class) => self.validate_char_class(char_class, valid_mask)?,
                Atom::Slash
                | Atom::AnyChar
                | Atom::Star
                | Atom::GlobStarPrefix
                | Atom::GlobStarTail => {}
            }
        }

        Ok(())
    }

    /// Verifies that every rule in `rules` is representable exactly over `self`.
    pub fn validate_ruleset(&self, rules: &RuleSet) -> Result<()> {
        for rule in &rules.rules {
            self.validate_pattern(&rule.pattern)
                .map_err(|err| match err {
                    PathProofError::InvalidInput(msg) => {
                        PathProofError::InvalidInput(format!("line {}: {msg}", rule.line))
                    }
                    other => other,
                })?;
        }
        Ok(())
    }

    fn valid_mask(&self) -> u128 {
        if self.inner.allows_space {
            ALL_PRINTABLE_MASK
        } else {
            NON_SPACE_PRINTABLE_MASK
        }
    }

    fn validate_literal(&self, byte: u8, valid_mask: u128) -> Result<()> {
        if !(MIN_PATH_BYTE..=MAX_PATH_BYTE).contains(&byte) {
            return Err(PathProofError::InvalidInput(format!(
                "pattern contains unsupported non-ASCII or control byte 0x{byte:02X}; only printable ASCII rules are supported"
            )));
        }
        if byte == b' ' && !self.inner.allows_space {
            return Err(PathProofError::InvalidInput(
                "pattern references space ' ', which is not enabled in the target alphabet".into(),
            ));
        }

        let Some(class_id) = self.class_of(byte) else {
            return Err(PathProofError::InvalidInput(format!(
                "alphabet cannot represent byte 0x{byte:02X}"
            )));
        };
        let Some(bit) = byte_bit_in(byte, valid_mask) else {
            return Err(PathProofError::InvalidInput(format!(
                "alphabet cannot represent byte 0x{byte:02X}"
            )));
        };
        if self.inner.class_masks.get(class_id).copied() != Some(bit) {
            return Err(PathProofError::InvalidInput(format!(
                "alphabet is too coarse to isolate literal '{}'; build a shared alphabet with Alphabet::from_rulesets",
                char::from(byte)
            )));
        }

        Ok(())
    }

    fn validate_char_class(&self, char_class: &CharClass, valid_mask: u128) -> Result<()> {
        for range in &char_class.ranges {
            if range.start < MIN_PATH_BYTE || range.end > MAX_PATH_BYTE {
                return Err(PathProofError::InvalidInput(format!(
                    "character class contains unsupported non-ASCII or control byte range 0x{:02X}..=0x{:02X}; only printable ASCII is supported",
                    range.start, range.end
                )));
            }
            if range.contains(b' ') && !self.inner.allows_space {
                return Err(PathProofError::InvalidInput(
                    "character class references space ' ', which is not enabled in the target alphabet"
                        .into(),
                ));
            }
        }

        let cc_mask = char_class_mask(char_class, valid_mask);
        for &class_mask in &self.inner.class_masks {
            let inside = class_mask & cc_mask;
            if inside != 0 && inside != class_mask {
                return Err(PathProofError::InvalidInput(
                    "alphabet is too coarse to represent character class without byte aliasing; build a shared alphabet with Alphabet::from_rulesets"
                        .into(),
                ));
            }
        }

        Ok(())
    }
}

fn pattern_explicitly_references_space(pattern: &Pattern) -> bool {
    pattern.atoms.iter().any(|atom| match atom {
        Atom::Literal(b' ') => true,
        Atom::Class(char_class) => char_class.ranges.iter().any(|r| r.contains(b' ')),
        Atom::Literal(_)
        | Atom::Slash
        | Atom::AnyChar
        | Atom::Star
        | Atom::GlobStarPrefix
        | Atom::GlobStarTail => false,
    })
}

const fn byte_bit_in(byte: u8, valid_mask: u128) -> Option<u128> {
    if byte >= MIN_PATH_BYTE && byte <= MAX_PATH_BYTE {
        let bit = 1u128 << (byte - MIN_PATH_BYTE);
        if (valid_mask & bit) != 0 {
            Some(bit)
        } else {
            None
        }
    } else {
        None
    }
}

fn char_class_mask(char_class: &CharClass, valid_mask: u128) -> u128 {
    let mut mask = 0u128;
    for byte in MIN_PATH_BYTE..=MAX_PATH_BYTE {
        let bit = 1u128 << (byte - MIN_PATH_BYTE);
        if (valid_mask & bit) != 0 && char_class.matches_byte(byte) {
            mask |= bit;
        }
    }
    mask
}

/// Splits any existing equivalence class that partially overlaps `predicate_mask`.
fn refine_partitions(partitions: &mut Vec<u128>, predicate_mask: u128, valid_mask: u128) {
    if predicate_mask == 0 || predicate_mask == valid_mask {
        return;
    }

    let mut next = Vec::with_capacity(partitions.len() + 1);
    for &part in partitions.iter() {
        let inside = part & predicate_mask;
        let outside = part & !predicate_mask;
        if inside != 0 && outside != 0 {
            next.push(inside);
            next.push(outside);
        } else {
            next.push(part);
        }
    }
    *partitions = next;
}

/// Priority key favoring human-readable path bytes: `a-z`, `0-9`, `_`, `-`, `.`, `A-Z`,
/// then lowest visible printable ASCII, with `' '` last.
const fn rep_rank(byte: u8) -> (u8, u8) {
    match byte {
        b'a'..=b'z' => (0, byte),
        b'0'..=b'9' => (1, byte),
        b'_' => (2, byte),
        b'-' => (3, byte),
        b'.' => (4, byte),
        b'A'..=b'Z' => (5, byte),
        b' ' => (7, byte),
        _ => (6, byte),
    }
}

fn canonical_rep(mask: u128) -> u8 {
    let mut best_byte = b' ';
    let mut best_rank = (u8::MAX, u8::MAX);

    for byte in MIN_PATH_BYTE..=MAX_PATH_BYTE {
        if (mask & (1u128 << (byte - MIN_PATH_BYTE))) == 0 {
            continue;
        }
        let rank = rep_rank(byte);
        if rank < best_rank {
            best_rank = rank;
            best_byte = byte;
        }
    }

    best_byte
}

#[cfg(test)]
mod tests {
    use crate::dialect::Dialect;
    use crate::error::PathProofError;
    use crate::pattern::{ParseOptions, RuleSet};

    use super::{Alphabet, MAX_PATH_BYTE, MIN_NON_SPACE_PATH_BYTE, MIN_PATH_BYTE};

    fn parse(input: &str, dialect: Dialect) -> RuleSet {
        match RuleSet::parse(input, dialect, ParseOptions::default()) {
            Ok(rs) => rs,
            Err(err) => panic!("parse failed: {err}"),
        }
    }

    #[test]
    fn empty_ruleset_isolates_slash_dot_and_other_non_space_ascii() {
        let empty = parse("", Dialect::GitIgnore);
        let alpha = Alphabet::from_rulesets(&[&empty]);

        // 3 compact classes: all other non-space bytes ('a'), '.', and '/'.
        assert_eq!(alpha.num_classes(), 3);
        assert!(!alpha.allows_space());
        assert_eq!(alpha.class_of(b'/'), Some(alpha.slash_class()));
        assert_eq!(alpha.class_of(b'.'), Some(alpha.dot_class()));
        assert_eq!(alpha.representative(alpha.slash_class()), Some(b'/'));
        assert_eq!(alpha.representative(alpha.dot_class()), Some(b'.'));
        assert_ne!(alpha.slash_class(), alpha.dot_class());

        // Space is excluded unless explicitly referenced by a rule.
        assert_eq!(alpha.class_of(b' '), None);

        // All non-slash, non-dot valid path bytes collapse into one class represented by `'a'`.
        let other = alpha.class_of(b'x');
        assert!(other.is_some());
        assert_ne!(other, Some(alpha.slash_class()));
        assert_ne!(other, Some(alpha.dot_class()));
        assert_eq!(other.and_then(|c| alpha.representative(c)), Some(b'a'));
        assert_eq!(alpha.representative(0), Some(b'a'));
    }

    #[test]
    fn compresses_rulesets_and_picks_readable_representatives() {
        let left = parse(".env\n*.log\n", Dialect::GitIgnore);
        let right = parse(".env\n[a-z][0-9]\n", Dialect::DockerIgnore);
        let alpha = Alphabet::from_rulesets(&[&left, &right]);

        // Isolated literals: '/', '.', 'e', 'n', 'v', 'l', 'o', 'g' (8 classes),
        // remaining lowercase a..z (1 class -> 'a'), digits 0..9 (1 class -> '0'),
        // and all other non-space printable ASCII bytes (1 class -> '_').
        assert_eq!(alpha.num_classes(), 11);
        assert!(!alpha.allows_space());

        assert_eq!(
            alpha.class_of(b'z').and_then(|c| alpha.representative(c)),
            Some(b'a')
        );
        assert_eq!(
            alpha.class_of(b'7').and_then(|c| alpha.representative(c)),
            Some(b'0')
        );
        assert_eq!(
            alpha.class_of(b'!').and_then(|c| alpha.representative(c)),
            Some(b'_')
        );
        assert_ne!(alpha.class_of(b'e'), alpha.class_of(b'a'));
        assert_ne!(alpha.class_of(b'.'), alpha.class_of(b'_'));
        assert_eq!(alpha.representative(0), Some(b'a'));
    }

    #[test]
    fn conditional_space_policy_follows_explicit_rule_references() {
        // Wildcards alone must not enable space.
        let wildcards = parse("*\n**\n?\n[!a-z]\n", Dialect::Glob);
        let wild_alpha = Alphabet::from_rulesets(&[&wildcards]);
        assert!(!wild_alpha.allows_space());
        assert_eq!(wild_alpha.class_of(b' '), None);
        for b in MIN_NON_SPACE_PATH_BYTE..=MAX_PATH_BYTE {
            assert!(wild_alpha.class_of(b).is_some(), "valid byte {b:#04x}");
        }

        // Literal internal space, escaped trailing space, and char-class space each enable space.
        for rule_src in ["my file.txt\n", "foo\\ \n", "[ ]a\n"] {
            let rs = parse(rule_src, Dialect::Glob);
            let alpha = Alphabet::from_rulesets(&[&rs]);
            assert!(
                alpha.allows_space(),
                "expected space enabled for {rule_src:?}"
            );
            assert_eq!(
                alpha.class_of(b' ').and_then(|c| alpha.representative(c)),
                Some(b' ')
            );
            assert_ne!(alpha.class_of(b' '), alpha.class_of(b'!'));
        }

        // Shared alphabet enables space if EITHER rule set references space.
        let left = parse("foo\\ \n", Dialect::GitIgnore);
        let right = parse("foo*\n", Dialect::GitIgnore);
        let shared = Alphabet::from_rulesets(&[&left, &right]);
        assert!(shared.allows_space());
        assert!(shared.validate_ruleset(&left).is_ok());
        assert!(shared.validate_ruleset(&right).is_ok());
    }

    #[test]
    fn safely_rejects_bytes_outside_valid_path_range() {
        let rules = parse("café\nfoo\\ \n[a-z]\n", Dialect::GitIgnore);
        let alpha = Alphabet::from_rulesets(&[&rules]);
        assert!(alpha.allows_space());

        for b in 0u8..MIN_PATH_BYTE {
            assert_eq!(alpha.class_of(b), None, "control byte {b:#04x}");
        }
        for b in (MAX_PATH_BYTE + 1)..=u8::MAX {
            assert_eq!(alpha.class_of(b), None, "non-path byte {b:#04x}");
        }
        for b in MIN_PATH_BYTE..=MAX_PATH_BYTE {
            assert!(alpha.class_of(b).is_some(), "valid byte {b:#04x}");
        }
        // Non-ASCII literal rule fails explicit proof-domain validation.
        assert!(matches!(
            alpha.validate_ruleset(&rules),
            Err(PathProofError::InvalidInput(_))
        ));
    }

    #[test]
    fn handles_overlapping_and_negated_char_classes_minimally() {
        let rules = parse("[a-z]\n[m-z]\n[!0-9]\n", Dialect::GitIgnore);
        let alpha = Alphabet::from_rulesets(&[&rules]);

        // Classes: '/', '.', a..=l ('a'), m..=z ('m'), 0..=9 ('0'), rest ('_') -> 6 total.
        assert_eq!(alpha.num_classes(), 6);
        assert_eq!(alpha.class_of(b'a'), alpha.class_of(b'l'));
        assert_eq!(alpha.class_of(b'm'), alpha.class_of(b'z'));
        assert_ne!(alpha.class_of(b'l'), alpha.class_of(b'm'));
        assert_eq!(
            alpha.class_of(b'm').and_then(|c| alpha.representative(c)),
            Some(b'm')
        );
    }

    #[test]
    fn distinguishes_structural_compatibility_and_alphabet_sufficiency() {
        let a_rules = parse("a\n", Dialect::Glob);
        let b_rules = parse("b\n", Dialect::Glob);
        let a_dup = parse("a\n", Dialect::Glob);

        let alpha_a1 = Alphabet::from_rulesets(&[&a_rules]);
        let alpha_a2 = Alphabet::from_rulesets(&[&a_dup]);
        let alpha_b = Alphabet::from_rulesets(&[&b_rules]);

        // Same class count, different byte mappings -> NOT compatible.
        assert_eq!(alpha_a1.num_classes(), alpha_b.num_classes());
        assert!(!alpha_a1.is_compatible_with(&alpha_b));
        assert_ne!(alpha_a1, alpha_b);

        // Independently constructed structurally identical alphabets -> compatible.
        assert!(alpha_a1.is_compatible_with(&alpha_a2));
        assert_eq!(alpha_a1, alpha_a2);

        // Insufficient alphabet rejected when validating unisolated literal or char class.
        assert!(matches!(
            alpha_a1.validate_ruleset(&b_rules),
            Err(PathProofError::InvalidInput(_))
        ));
        let cc_a = parse("[a-f]\n", Dialect::Glob);
        let cc_b = parse("[d-z]\n", Dialect::Glob);
        let alpha_cc_a = Alphabet::from_rulesets(&[&cc_a]);
        assert!(matches!(
            alpha_cc_a.validate_ruleset(&cc_b),
            Err(PathProofError::InvalidInput(_))
        ));

        // Shared alphabet with extra distinctions remains valid for subsets.
        let extra = parse("extra.txt\n", Dialect::Glob);
        let shared = Alphabet::from_rulesets(&[&a_rules, &b_rules, &extra]);
        assert!(shared.validate_ruleset(&a_rules).is_ok());
        assert!(shared.validate_ruleset(&b_rules).is_ok());
    }
}
