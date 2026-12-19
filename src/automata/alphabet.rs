use crate::pattern::{Atom, CharClass, Pattern, RuleSet};

/// Lowest byte in the valid printable ASCII path byte set (`' '`).
pub const MIN_PATH_BYTE: u8 = 0x20;

/// Highest byte in the valid printable ASCII path byte set (`'~'`).
pub const MAX_PATH_BYTE: u8 = 0x7E;

const VALID_BYTE_COUNT: usize = (MAX_PATH_BYTE - MIN_PATH_BYTE) as usize + 1;
const ALL_VALID_MASK: u128 = (1u128 << VALID_BYTE_COUNT) - 1;
const SLASH_MASK: u128 = 1u128 << (b'/' - MIN_PATH_BYTE);

/// Compressed byte alphabet partitioning valid printable ASCII path bytes (`0x20..=0x7E`)
/// into minimal equivalence classes with human-readable canonical representatives.
///
/// Bytes outside `0x20..=0x7E` (control characters and non-ASCII bytes `>= 0x80`) map to
/// `None` so lookups never panic or misclassify invalid path bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Alphabet {
    byte_to_class: [Option<usize>; 256],
    representatives: Vec<u8>,
    slash_class: usize,
}

impl Alphabet {
    /// Builds the minimal equivalence-class alphabet for one or more [`RuleSet`]s plus `'/'`.
    #[must_use]
    pub fn from_rulesets(rulesets: &[&RuleSet]) -> Self {
        let patterns = rulesets
            .iter()
            .flat_map(|rs| rs.rules.iter().map(|rule| &rule.pattern));
        Self::from_patterns(patterns)
    }

    /// Builds the minimal equivalence-class alphabet for an iterator of [`Pattern`]s plus `'/'`.
    #[must_use]
    pub fn from_patterns<'a>(patterns: impl IntoIterator<Item = &'a Pattern>) -> Self {
        // Start with `'/'` isolated in its own class and all other valid path bytes grouped.
        let mut partitions = vec![SLASH_MASK, ALL_VALID_MASK & !SLASH_MASK];

        for pattern in patterns {
            for atom in &pattern.atoms {
                match atom {
                    Atom::Literal(byte) => {
                        if let Some(mask) = byte_bit(*byte) {
                            refine_partitions(&mut partitions, mask);
                        }
                    }
                    Atom::Class(char_class) => {
                        let mask = char_class_mask(char_class);
                        refine_partitions(&mut partitions, mask);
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
        let mut representatives = Vec::with_capacity(classes.len());
        let mut slash_class = 0;

        for (class_id, &(mask, rep)) in classes.iter().enumerate() {
            representatives.push(rep);
            if rep == b'/' {
                slash_class = class_id;
            }
            for byte in MIN_PATH_BYTE..=MAX_PATH_BYTE {
                if (mask & (1u128 << (byte - MIN_PATH_BYTE))) != 0 {
                    byte_to_class[usize::from(byte)] = Some(class_id);
                }
            }
        }

        Self {
            byte_to_class,
            representatives,
            slash_class,
        }
    }

    /// Total number of compressed equivalence classes.
    #[must_use]
    pub fn num_classes(&self) -> usize {
        self.representatives.len()
    }

    /// Equivalence class ID reserved exclusively for `'/'`.
    #[must_use]
    pub const fn slash_class(&self) -> usize {
        self.slash_class
    }

    /// Returns the equivalence class ID for `byte`, or `None` if outside `0x20..=0x7E`.
    #[must_use]
    pub const fn class_of(&self, byte: u8) -> Option<usize> {
        self.byte_to_class[byte as usize]
    }

    /// Returns the canonical representative byte for `class_id`, if valid.
    #[must_use]
    pub fn representative(&self, class_id: usize) -> Option<u8> {
        self.representatives.get(class_id).copied()
    }

    /// Slice of canonical representative bytes indexed by class ID.
    #[must_use]
    pub fn representatives(&self) -> &[u8] {
        &self.representatives
    }

    /// Iterates over every equivalence class ID other than `'/'`.
    pub fn non_slash_classes(&self) -> impl Iterator<Item = usize> + '_ {
        (0..self.num_classes()).filter(|&cid| cid != self.slash_class)
    }

    /// Iterates over every equivalence class ID whose bytes match `char_class`.
    pub fn classes_matching<'a>(
        &'a self,
        char_class: &'a CharClass,
    ) -> impl Iterator<Item = usize> + 'a {
        self.representatives
            .iter()
            .enumerate()
            .filter_map(|(cid, &rep)| char_class.matches_byte(rep).then_some(cid))
    }
}

const fn byte_bit(byte: u8) -> Option<u128> {
    if byte >= MIN_PATH_BYTE && byte <= MAX_PATH_BYTE {
        Some(1u128 << (byte - MIN_PATH_BYTE))
    } else {
        None
    }
}

fn char_class_mask(char_class: &CharClass) -> u128 {
    let mut mask = 0u128;
    for byte in MIN_PATH_BYTE..=MAX_PATH_BYTE {
        if char_class.matches_byte(byte) {
            mask |= 1u128 << (byte - MIN_PATH_BYTE);
        }
    }
    mask
}

/// Splits any existing equivalence class that partially overlaps `predicate_mask`.
fn refine_partitions(partitions: &mut Vec<u128>, predicate_mask: u128) {
    if predicate_mask == 0 || predicate_mask == ALL_VALID_MASK {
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
    use crate::pattern::{ParseOptions, RuleSet};

    use super::{Alphabet, MAX_PATH_BYTE, MIN_PATH_BYTE};

    fn parse(input: &str, dialect: Dialect) -> RuleSet {
        match RuleSet::parse(input, dialect, ParseOptions::default()) {
            Ok(rs) => rs,
            Err(err) => panic!("parse failed: {err}"),
        }
    }

    #[test]
    fn empty_ruleset_produces_two_compact_classes() {
        let empty = parse("", Dialect::GitIgnore);
        let alpha = Alphabet::from_rulesets(&[&empty]);

        assert_eq!(alpha.num_classes(), 2);
        assert_eq!(alpha.class_of(b'/'), Some(alpha.slash_class()));
        assert_eq!(alpha.representative(alpha.slash_class()), Some(b'/'));

        // All non-slash valid path bytes collapse into one class represented by `'a'`.
        let other = alpha.class_of(b'x');
        assert!(other.is_some());
        assert_ne!(other, Some(alpha.slash_class()));
        assert_eq!(other.and_then(|c| alpha.representative(c)), Some(b'a'));
        assert_eq!(alpha.class_of(b' '), other);
    }

    #[test]
    fn compresses_rulesets_and_picks_readable_representatives() {
        let left = parse(".env\n*.log\n", Dialect::GitIgnore);
        let right = parse(".env\n[a-z][0-9]\n", Dialect::DockerIgnore);
        let alpha = Alphabet::from_rulesets(&[&left, &right]);

        // Isolated literals: '/', '.', 'e', 'n', 'v', 'l', 'o', 'g' (8 classes),
        // remaining lowercase a..z (1 class -> 'a'), digits 0..9 (1 class -> '0'),
        // and all other valid path bytes (1 class -> '_').
        assert_eq!(alpha.num_classes(), 11);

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
        // Every literal character sits in its own class distinct from wildcard siblings.
        assert_ne!(alpha.class_of(b'e'), alpha.class_of(b'a'));
        assert_ne!(alpha.class_of(b'.'), alpha.class_of(b'_'));
        // Class 0 is the highest-priority readable byte `'a'`, before `'.'` and `'/'`.
        assert_eq!(alpha.representative(0), Some(b'a'));
    }

    #[test]
    fn safely_rejects_bytes_outside_valid_path_range() {
        let rules = parse("café\nfoo\\ \n[a-z]\n", Dialect::GitIgnore);
        let alpha = Alphabet::from_rulesets(&[&rules]);

        for b in 0u8..MIN_PATH_BYTE {
            assert_eq!(alpha.class_of(b), None, "control byte {b:#04x}");
        }
        for b in (MAX_PATH_BYTE + 1)..=u8::MAX {
            assert_eq!(alpha.class_of(b), None, "non-path byte {b:#04x}");
        }
        for b in MIN_PATH_BYTE..=MAX_PATH_BYTE {
            assert!(alpha.class_of(b).is_some(), "valid byte {b:#04x}");
        }
        // Explicit escaped space isolates `' '` into its own class.
        assert_eq!(
            alpha.class_of(b' ').and_then(|c| alpha.representative(c)),
            Some(b' ')
        );
        assert_ne!(alpha.class_of(b' '), alpha.class_of(b'!'));
    }

    #[test]
    fn handles_overlapping_and_negated_char_classes_minimally() {
        let rules = parse("[a-z]\n[m-z]\n[!0-9]\n", Dialect::GitIgnore);
        let alpha = Alphabet::from_rulesets(&[&rules]);

        // Classes: '/', a..=l ('a'), m..=z ('m'), 0..=9 ('0'), rest ('_') -> 5 total.
        assert_eq!(alpha.num_classes(), 5);
        assert_eq!(alpha.class_of(b'a'), alpha.class_of(b'l'));
        assert_eq!(alpha.class_of(b'm'), alpha.class_of(b'z'));
        assert_ne!(alpha.class_of(b'l'), alpha.class_of(b'm'));
        assert_eq!(
            alpha.class_of(b'm').and_then(|c| alpha.representative(c)),
            Some(b'm')
        );
    }
}
