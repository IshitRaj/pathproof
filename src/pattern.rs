use std::fmt;

use crate::dialect::Dialect;
use crate::error::{PathProofError, Result};

/// Options controlling how syntax hazards are handled during rule parsing.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ParseOptions {
    /// When `true`, syntax hazards (unclosed `[`, reversed `[z-a]`, dangling `\`)
    /// return [`PathProofError::Parse`] instead of emitting a [`SyntaxWarning`].
    pub strict: bool,
}

/// Classification of non-fatal syntax hazards detected while parsing rules.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WarningKind {
    /// Unescaped trailing spaces were stripped from a rule line.
    TrailingWhitespace,
    /// Trailing `\` had no character to escape.
    DanglingEscape,
    /// `[` had no matching `]` and was treated as a literal character.
    UnclosedCharClass,
    /// Character range `[z-a]` had start > end and was treated as an empty class.
    ReversedCharRange,
    /// `[^...]` was used in a dialect where `[!...]` negates and `^` is literal.
    CaretInCharClass,
}

/// Non-fatal syntax warning tied to a 1-indexed source line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyntaxWarning {
    pub line: usize,
    pub kind: WarningKind,
    pub message: String,
}

impl fmt::Display for SyntaxWarning {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "line {}: {}", self.line, self.message)
    }
}

/// Inclusive byte range inside a `[...]` character class.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct CharRange {
    pub start: u8,
    pub end: u8,
}

impl CharRange {
    /// Creates a range matching a single byte.
    #[must_use]
    pub const fn single(byte: u8) -> Self {
        Self {
            start: byte,
            end: byte,
        }
    }

    /// Returns `true` if `byte` falls within `self.start..=self.end`.
    #[must_use]
    pub const fn contains(self, byte: u8) -> bool {
        byte >= self.start && byte <= self.end
    }
}

/// Bracket character class `[...]`; never matches `'/'`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct CharClass {
    pub negated: bool,
    pub ranges: Vec<CharRange>,
}

impl CharClass {
    /// Returns `true` if `byte` matches this character class (never matches `'/'`).
    #[must_use]
    pub fn matches_byte(&self, byte: u8) -> bool {
        if byte == b'/' {
            return false;
        }
        let in_ranges = self.ranges.iter().any(|range| range.contains(byte));
        if self.negated { !in_ranges } else { in_ranges }
    }
}

/// Compiled glob atom forming a [`Pattern`].
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Atom {
    /// Literal non-slash byte.
    Literal(u8),
    /// Path separator `'/'`.
    Slash,
    /// `?`: any single byte except `'/'`.
    AnyChar,
    /// `*`: zero or more bytes except `'/'`.
    Star,
    /// `[...]`: character class (never matches `'/'`).
    Class(CharClass),
    /// `**/` (or `/**/` after its leading slash): zero or more `seg '/'` prefixes.
    GlobStarPrefix,
    /// Standalone `**` or trailing `/**`: any non-empty valid path suffix `seg ('/' seg)*`.
    GlobStarTail,
}

/// Parsed glob pattern ready for reference matching or NFA compilation.
///
/// An empty `atoms` vector matches no valid path.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Pattern {
    pub anchored: bool,
    pub atoms: Vec<Atom>,
}

impl Pattern {
    /// Returns `true` if this pattern contains no atoms and therefore matches no valid path.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.atoms.is_empty()
    }
}

/// Single active rule parsed from a rule file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rule {
    /// 1-indexed line number in the source file.
    pub line: usize,
    /// Original line text (without trailing `\r` or `\n`).
    pub raw: String,
    /// Leading unescaped `!` re-inclusion flag.
    pub negated: bool,
    /// Trailing unescaped `/` directory-only flag.
    pub dir_only: bool,
    /// Parsed glob pattern body.
    pub pattern: Pattern,
}

/// Complete parsed rule file for a specific [`Dialect`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuleSet {
    pub dialect: Dialect,
    pub rules: Vec<Rule>,
    pub warnings: Vec<SyntaxWarning>,
}

impl RuleSet {
    /// Parses a rule file string according to `dialect` and `options`.
    pub fn parse(input: &str, dialect: Dialect, options: ParseOptions) -> Result<Self> {
        let mut rules = Vec::new();
        let mut warnings = Vec::new();

        for (idx, raw_line) in input.lines().enumerate() {
            let line_no = idx + 1;
            let raw = raw_line.strip_suffix('\r').unwrap_or(raw_line);
            if let Some(rule) = parse_line(raw, line_no, dialect, options, &mut warnings)? {
                rules.push(rule);
            }
        }

        Ok(Self {
            dialect,
            rules,
            warnings,
        })
    }
}

fn parse_line(
    raw: &str,
    line_no: usize,
    dialect: Dialect,
    options: ParseOptions,
    warnings: &mut Vec<SyntaxWarning>,
) -> Result<Option<Rule>> {
    // 1. Skip blank lines and unescaped `#` comments.
    let bytes = raw.as_bytes();
    if bytes.is_empty() || bytes.iter().all(u8::is_ascii_whitespace) || bytes.starts_with(b"#") {
        return Ok(None);
    }

    // 2. Strip unescaped trailing whitespace (preserving escaped `\ `).
    let strip_tabs = dialect != Dialect::GitIgnore;
    let (mut body, trimmed_trailing) = strip_trailing_unescaped_ws(bytes, strip_tabs);

    if body.is_empty() {
        return Ok(None);
    }

    if trimmed_trailing {
        warnings.push(SyntaxWarning {
            line: line_no,
            kind: WarningKind::TrailingWhitespace,
            message: "trailing unescaped whitespace was stripped".into(),
        });
    }

    if dialect == Dialect::DockerIgnore {
        body = trim_leading_ws(body);
    }

    // 3. Parse leading `!` negation and trailing `/` directory-only flag.
    let negated = if let Some(rest) = body.strip_prefix(b"!") {
        body = if dialect == Dialect::DockerIgnore {
            trim_leading_ws(rest)
        } else {
            rest
        };
        true
    } else {
        false
    };

    let (body, dir_only) = strip_trailing_unescaped_slashes(body);

    // 4. Apply dialect anchoring and compile the pattern body into glob atoms.
    let (body, anchored) = normalize_anchoring(body, dialect);
    let atoms = parse_atoms(body, line_no, dialect, options, warnings)?;

    Ok(Some(Rule {
        line: line_no,
        raw: raw.to_string(),
        negated,
        dir_only,
        pattern: Pattern { anchored, atoms },
    }))
}

fn trim_leading_ws(mut bytes: &[u8]) -> &[u8] {
    while let Some(&first) = bytes.first() {
        if first == b' ' || first == b'\t' {
            bytes = &bytes[1..];
        } else {
            break;
        }
    }
    bytes
}

fn preceding_backslashes(bytes: &[u8], pos: usize) -> usize {
    let mut count = 0;
    let mut idx = pos;
    while idx > 0 && bytes[idx - 1] == b'\\' {
        count += 1;
        idx -= 1;
    }
    count
}

fn strip_trailing_unescaped_ws(bytes: &[u8], strip_tabs: bool) -> (&[u8], bool) {
    let mut end = bytes.len();
    while end > 0 {
        let b = bytes[end - 1];
        let is_ws = b == b' ' || (strip_tabs && b == b'\t');
        if !is_ws || preceding_backslashes(bytes, end - 1) % 2 == 1 {
            break;
        }
        end -= 1;
    }
    (&bytes[..end], end < bytes.len())
}

fn strip_trailing_unescaped_slashes(bytes: &[u8]) -> (&[u8], bool) {
    let mut end = bytes.len();
    while end > 0 && bytes[end - 1] == b'/' && preceding_backslashes(bytes, end - 1) % 2 == 0 {
        end -= 1;
    }
    (&bytes[..end], end < bytes.len())
}

fn normalize_anchoring(mut body: &[u8], dialect: Dialect) -> (&[u8], bool) {
    match dialect {
        Dialect::GitIgnore => {
            let has_slash = body.contains(&b'/');
            while let Some(rest) = body.strip_prefix(b"/") {
                body = rest;
            }
            (body, has_slash)
        }
        Dialect::DockerIgnore => {
            loop {
                if let Some(rest) = body.strip_prefix(b"/") {
                    body = rest;
                } else if let Some(rest) = body.strip_prefix(b"./") {
                    body = rest;
                } else {
                    break;
                }
            }
            (body, true)
        }
        Dialect::Glob => {
            while let Some(rest) = body.strip_prefix(b"/") {
                body = rest;
            }
            (body, true)
        }
    }
}

fn parse_atoms(
    body: &[u8],
    line_no: usize,
    dialect: Dialect,
    options: ParseOptions,
    warnings: &mut Vec<SyntaxWarning>,
) -> Result<Vec<Atom>> {
    let mut atoms = Vec::new();
    let mut i = 0;
    let mut at_seg_start = true;

    while i < body.len() {
        if at_seg_start && body[i..].starts_with(b"**") {
            if i + 2 == body.len() {
                push_globstar_tail(&mut atoms);
                i += 2;
                at_seg_start = false;
                continue;
            }
            if body.get(i + 2) == Some(&b'/') {
                if atoms.last() != Some(&Atom::GlobStarPrefix) {
                    atoms.push(Atom::GlobStarPrefix);
                }
                i += 3;
                at_seg_start = true;
                continue;
            }
        }

        match body[i] {
            b'/' => {
                atoms.push(Atom::Slash);
                i += 1;
                at_seg_start = true;
            }
            b'*' => {
                if atoms.last() != Some(&Atom::Star) {
                    atoms.push(Atom::Star);
                }
                i += 1;
                at_seg_start = false;
            }
            b'?' => {
                atoms.push(Atom::AnyChar);
                i += 1;
                at_seg_start = false;
            }
            b'\\' => {
                if let Some(&escaped) = body.get(i + 1) {
                    atoms.push(if escaped == b'/' {
                        Atom::Slash
                    } else {
                        Atom::Literal(escaped)
                    });
                    i += 2;
                } else {
                    if options.strict {
                        return Err(PathProofError::parse(
                            line_no,
                            "dangling trailing escape '\\'",
                        ));
                    }
                    warnings.push(SyntaxWarning {
                        line: line_no,
                        kind: WarningKind::DanglingEscape,
                        message: "dangling trailing '\\' treated as literal".into(),
                    });
                    atoms.push(Atom::Literal(b'\\'));
                    i += 1;
                }
                at_seg_start = false;
            }
            b'[' => {
                let (atom, next_i) =
                    parse_char_class(body, i, line_no, dialect, options, warnings)?;
                atoms.push(atom);
                i = next_i;
                at_seg_start = false;
            }
            byte => {
                atoms.push(Atom::Literal(byte));
                i += 1;
                at_seg_start = false;
            }
        }
    }

    Ok(atoms)
}

fn push_globstar_tail(atoms: &mut Vec<Atom>) {
    if atoms.last() == Some(&Atom::GlobStarPrefix) {
        let _ = atoms.pop();
    }
    if atoms.last() != Some(&Atom::GlobStarTail) {
        atoms.push(Atom::GlobStarTail);
    }
}

fn parse_char_class(
    body: &[u8],
    open_idx: usize,
    line_no: usize,
    dialect: Dialect,
    options: ParseOptions,
    warnings: &mut Vec<SyntaxWarning>,
) -> Result<(Atom, usize)> {
    let mut j = open_idx + 1;
    let mut negated = false;
    let mut local_warnings = Vec::new();

    // Dialect-specific negation prefix (`[^...]` in Docker, `[!...]` in Git/Glob).
    if dialect.caret_negates_char_class() {
        if body.get(j) == Some(&b'^') {
            negated = true;
            j += 1;
        }
    } else if body.get(j) == Some(&b'!') {
        negated = true;
        j += 1;
    } else if body.get(j) == Some(&b'^') {
        local_warnings.push(SyntaxWarning {
            line: line_no,
            kind: WarningKind::CaretInCharClass,
            message: "'[^...]' treats '^' literally in this dialect; use '[!...]' to negate".into(),
        });
    }

    let mut ranges = Vec::new();
    let mut first = true;
    let mut has_reversed = false;

    while j < body.len() {
        if body[j] == b']' && !first {
            warnings.extend(local_warnings);
            let class = if has_reversed {
                CharClass {
                    negated: false,
                    ranges: Vec::new(),
                }
            } else {
                CharClass { negated, ranges }
            };
            return Ok((Atom::Class(class), j + 1));
        }

        let Some((start, after_start)) = read_class_byte(body, j) else {
            break;
        };
        j = after_start;
        first = false;

        let is_range = body.get(j) == Some(&b'-') && body.get(j + 1).is_some_and(|&b| b != b']');
        if !is_range {
            ranges.push(CharRange::single(start));
            continue;
        }

        let Some((end, after_end)) = read_class_byte(body, j + 1) else {
            break;
        };
        j = after_end;

        if start <= end {
            ranges.push(CharRange { start, end });
            continue;
        }

        if options.strict {
            return Err(PathProofError::parse(
                line_no,
                format!(
                    "reversed character range '{}-{}'",
                    char::from(start),
                    char::from(end)
                ),
            ));
        }

        has_reversed = true;
        local_warnings.push(SyntaxWarning {
            line: line_no,
            kind: WarningKind::ReversedCharRange,
            message: format!(
                "reversed character range '{}-{}' treated as empty class",
                char::from(start),
                char::from(end)
            ),
        });
    }

    if options.strict {
        return Err(PathProofError::parse(
            line_no,
            "unclosed character class '['",
        ));
    }

    warnings.push(SyntaxWarning {
        line: line_no,
        kind: WarningKind::UnclosedCharClass,
        message: "unclosed '[' treated as literal character".into(),
    });
    Ok((Atom::Literal(b'['), open_idx + 1))
}

fn read_class_byte(body: &[u8], idx: usize) -> Option<(u8, usize)> {
    let &byte = body.get(idx)?;
    if byte == b'\\' {
        let &escaped = body.get(idx + 1)?;
        Some((escaped, idx + 2))
    } else {
        Some((byte, idx + 1))
    }
}

#[cfg(test)]
mod tests {
    use crate::dialect::Dialect;
    use crate::error::PathProofError;

    use super::{Atom, CharClass, CharRange, ParseOptions, RuleSet, WarningKind};

    fn parse_default(input: &str, dialect: Dialect) -> RuleSet {
        match RuleSet::parse(input, dialect, ParseOptions::default()) {
            Ok(rs) => rs,
            Err(err) => panic!("unexpected parse error: {err}"),
        }
    }

    #[test]
    fn parses_crlf_comments_blank_lines_and_escapes() {
        let input = "\r\n# comment\r\n   \r\n\\#hash\r\n\\!bang\r\nfoo\\ \r\nbar  \r\n";
        let rs = parse_default(input, Dialect::GitIgnore);

        assert_eq!(rs.rules.len(), 4);
        assert_eq!(rs.rules[0].line, 4);
        assert!(!rs.rules[0].negated);
        assert_eq!(
            rs.rules[0].pattern.atoms,
            vec![
                Atom::Literal(b'#'),
                Atom::Literal(b'h'),
                Atom::Literal(b'a'),
                Atom::Literal(b's'),
                Atom::Literal(b'h'),
            ]
        );
        assert!(!rs.rules[1].negated);
        assert_eq!(rs.rules[1].pattern.atoms[0], Atom::Literal(b'!'));
        assert_eq!(rs.rules[2].pattern.atoms.last(), Some(&Atom::Literal(b' ')));
        assert_eq!(rs.rules[3].pattern.atoms.len(), 3);
        assert_eq!(rs.warnings.len(), 1);
        assert_eq!(rs.warnings[0].line, 7);
        assert_eq!(rs.warnings[0].kind, WarningKind::TrailingWhitespace);
    }

    #[test]
    fn parses_anchoring_negation_and_dir_only_across_dialects() {
        let git = parse_default(
            ".env\ndist/\n/root.txt\n!dist/manifest.json\n",
            Dialect::GitIgnore,
        );
        assert!(!git.rules[0].pattern.anchored);
        assert!(!git.rules[1].pattern.anchored);
        assert!(git.rules[1].dir_only);
        assert!(git.rules[2].pattern.anchored);
        assert!(git.rules[3].negated);
        assert!(git.rules[3].pattern.anchored);

        let docker = parse_default(
            "  ./dist/\n  ! ./dist/app.js\n.env\n",
            Dialect::DockerIgnore,
        );
        assert!(docker.rules[0].pattern.anchored);
        assert!(docker.rules[0].dir_only);
        assert_eq!(docker.rules[0].pattern.atoms.len(), 4);
        assert!(docker.rules[1].negated);
        assert_eq!(docker.rules[1].pattern.atoms[4], Atom::Slash);
        assert!(docker.rules[2].pattern.anchored);

        let glob = parse_default("/src/*.rs\nfoo.txt\n", Dialect::Glob);
        assert!(glob.rules[0].pattern.anchored);
        assert!(glob.rules[1].pattern.anchored);
    }

    #[test]
    fn normalizes_globstars_and_wildcards() {
        let rs = parse_default(
            "**/**\n**/**/foo\nsrc/**/**/mod.rs\nlogs/**/**\na**b?c\n",
            Dialect::Glob,
        );

        assert_eq!(rs.rules[0].pattern.atoms, vec![Atom::GlobStarTail]);
        assert_eq!(
            rs.rules[1].pattern.atoms,
            vec![
                Atom::GlobStarPrefix,
                Atom::Literal(b'f'),
                Atom::Literal(b'o'),
                Atom::Literal(b'o'),
            ]
        );
        assert_eq!(
            rs.rules[2].pattern.atoms[3..5],
            [Atom::Slash, Atom::GlobStarPrefix]
        );
        assert_eq!(
            rs.rules[3].pattern.atoms[4..],
            [Atom::Slash, Atom::GlobStarTail]
        );
        assert_eq!(
            rs.rules[4].pattern.atoms,
            vec![
                Atom::Literal(b'a'),
                Atom::Star,
                Atom::Literal(b'b'),
                Atom::AnyChar,
                Atom::Literal(b'c'),
            ]
        );
    }

    #[test]
    fn parses_character_classes_per_dialect() {
        let git = parse_default("[!a-z]\n[^a-z]\n[]a-]\n", Dialect::GitIgnore);
        assert_eq!(
            git.rules[0].pattern.atoms,
            vec![Atom::Class(CharClass {
                negated: true,
                ranges: vec![CharRange {
                    start: b'a',
                    end: b'z'
                }],
            })]
        );
        let Atom::Class(ref git_neg) = git.rules[0].pattern.atoms[0] else {
            panic!("expected char class");
        };
        assert!(!git_neg.matches_byte(b'm'));
        assert!(git_neg.matches_byte(b'5'));
        assert!(!git_neg.matches_byte(b'/'));

        assert_eq!(git.warnings.len(), 1);
        assert_eq!(git.warnings[0].kind, WarningKind::CaretInCharClass);

        let Atom::Class(ref special) = git.rules[2].pattern.atoms[0] else {
            panic!("expected char class");
        };
        assert!(special.matches_byte(b']'));
        assert!(special.matches_byte(b'a'));
        assert!(special.matches_byte(b'-'));

        let docker = parse_default("[^0-9]\n[!0-9]\n", Dialect::DockerIgnore);
        assert!(docker.warnings.is_empty());
        let Atom::Class(ref docker_neg) = docker.rules[0].pattern.atoms[0] else {
            panic!("expected char class");
        };
        assert!(docker_neg.negated);
        assert!(!docker_neg.matches_byte(b'3'));
        assert!(docker_neg.matches_byte(b'a'));

        let Atom::Class(ref docker_bang) = docker.rules[1].pattern.atoms[0] else {
            panic!("expected char class");
        };
        assert!(!docker_bang.negated);
        assert!(docker_bang.matches_byte(b'!'));
    }

    #[test]
    fn malformed_inputs_warn_by_default_and_error_in_strict_mode() {
        let malformed = "[unclosed\n[z-a]\ndangling\\\n";
        let relaxed = parse_default(malformed, Dialect::GitIgnore);
        assert_eq!(relaxed.rules.len(), 3);
        assert_eq!(relaxed.warnings.len(), 3);
        assert_eq!(relaxed.warnings[0].kind, WarningKind::UnclosedCharClass);
        assert_eq!(relaxed.warnings[1].kind, WarningKind::ReversedCharRange);
        assert_eq!(relaxed.warnings[2].kind, WarningKind::DanglingEscape);

        assert_eq!(relaxed.rules[0].pattern.atoms[0], Atom::Literal(b'['));
        assert_eq!(
            relaxed.rules[1].pattern.atoms,
            vec![Atom::Class(CharClass {
                negated: false,
                ranges: Vec::new(),
            })]
        );
        assert_eq!(
            relaxed.rules[2].pattern.atoms.last(),
            Some(&Atom::Literal(b'\\'))
        );

        let strict = ParseOptions { strict: true };
        for (line_input, expected_line) in
            [("[unclosed", 1), ("ok\n[z-a]", 2), ("ok\nok\nfoo\\", 3)]
        {
            let res = RuleSet::parse(line_input, Dialect::GitIgnore, strict);
            assert!(matches!(
                res,
                Err(PathProofError::Parse { line, .. }) if line == expected_line
            ));
        }
    }
}
