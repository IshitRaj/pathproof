use crate::dialect::Dialect;
use crate::error::{PathProofError, Result};
use crate::pattern::{Atom, Pattern, Rule, RuleSet};

/// Validates and normalizes a user-supplied relative POSIX file path into the printable
/// ASCII path domain (`0x20..=0x7E`).
///
/// **User-input normalization vs. canonical automata paths:**
/// This boundary convenience function strips leading `./` prefixes (e.g. `./src/mod.rs`
/// becomes `src/mod.rs`). The compiled automata path universe `U` operates strictly on
/// canonical normalized paths and therefore rejects `./` directly.
///
/// Rejects empty paths, leading/trailing `/`, empty segments (`//`), `.` / `..` segments,
/// ASCII control characters (`< 0x20` and `0x7F`), and non-ASCII UTF-8 bytes (`>= 0x80`).
pub fn validate_relative_path(raw: &str) -> Result<String> {
    validate_relative_path_with_space(raw, true)
}

/// Validates and normalizes a relative POSIX file path with explicit control over whether
/// ASCII space (`0x20`) is permitted in the path domain.
///
/// Pass `allow_space = alphabet.allows_space()` when validating paths against a specific
/// shared comparison alphabet per SPEC §3.2 (`0x21..=0x7E`, plus `' '` when referenced).
pub fn validate_relative_path_with_space(raw: &str, allow_space: bool) -> Result<String> {
    for byte in raw.bytes() {
        if byte < 0x20 || byte == 0x7F {
            return Err(PathProofError::InvalidInput(
                "path contains control characters (NUL, CR, LF, DEL, etc.)".into(),
            ));
        }
        if byte >= 0x80 {
            return Err(PathProofError::InvalidInput(format!(
                "path '{raw}' contains unsupported non-ASCII characters; only printable ASCII paths are supported"
            )));
        }
        if !allow_space && byte == b' ' {
            return Err(PathProofError::InvalidInput(format!(
                "path '{raw}' contains space ' ', which is outside the active non-space ASCII domain"
            )));
        }
    }

    let mut normalized = raw;
    while let Some(rest) = normalized.strip_prefix("./") {
        normalized = rest;
    }

    if normalized.is_empty() {
        return Err(PathProofError::InvalidInput(
            "path must not be empty".into(),
        ));
    }
    if normalized.starts_with('/') || normalized.ends_with('/') {
        return Err(PathProofError::InvalidInput(format!(
            "path '{raw}' must be relative without leading or trailing '/'"
        )));
    }

    for segment in normalized.split('/') {
        if segment.is_empty() {
            return Err(PathProofError::InvalidInput(format!(
                "path '{raw}' contains an empty segment '//'"
            )));
        }
        if segment == "." || segment == ".." {
            return Err(PathProofError::InvalidInput(format!(
                "path '{raw}' contains unnormalized segment '{segment}'"
            )));
        }
    }

    Ok(normalized.to_string())
}

/// Yields every strict ancestor directory prefix of a normalized relative path.
///
/// For example, `"a/b/c.txt"` yields `"a"` then `"a/b"`.
pub fn ancestors(path: &str) -> impl Iterator<Item = &str> {
    path.match_indices('/').map(|(idx, _)| &path[..idx])
}

/// Returns `true` if `pattern` matches the normalized relative printable-ASCII `path`.
///
/// Uses memoized dynamic programming over `(atom_idx, byte_idx)` so matching runs
/// in bounded `O(pattern_len * path_len)` time even on adversarial wildcard patterns.
/// Returns `false` if `path` contains control or non-ASCII bytes.
#[must_use]
pub fn pattern_matches(pattern: &Pattern, path: &str, _dialect: Dialect) -> bool {
    if pattern.is_empty() || path.is_empty() || !is_printable_ascii(path.as_bytes()) {
        return false;
    }

    let bytes = path.as_bytes();
    if pattern.anchored {
        return match_atoms(&pattern.atoms, bytes);
    }

    if match_atoms(&pattern.atoms, bytes) {
        return true;
    }
    for (idx, &b) in bytes.iter().enumerate() {
        if b == b'/' && match_atoms(&pattern.atoms, &bytes[idx + 1..]) {
            return true;
        }
    }
    false
}

/// Evaluates whether a single `rule` matches the regular file `path` directly
/// (or via an ancestor directory for `DockerIgnore` and `dir_only` `Glob` rules).
#[must_use]
pub fn rule_matches_file(rule: &Rule, path: &str, dialect: Dialect) -> bool {
    match dialect {
        Dialect::GitIgnore => {
            !rule.dir_only && pattern_matches(&rule.pattern, path, Dialect::GitIgnore)
        }
        Dialect::DockerIgnore => {
            let subtree_match = ancestors(path)
                .any(|dir| pattern_matches(&rule.pattern, dir, Dialect::DockerIgnore));
            if rule.dir_only {
                subtree_match
            } else {
                pattern_matches(&rule.pattern, path, Dialect::DockerIgnore) || subtree_match
            }
        }
        Dialect::Glob => {
            if rule.dir_only {
                ancestors(path).any(|dir| pattern_matches(&rule.pattern, dir, Dialect::Glob))
            } else {
                pattern_matches(&rule.pattern, path, Dialect::Glob)
            }
        }
    }
}

/// Evaluates whether a directory path is excluded in `GitIgnore` semantics (`D` state).
#[must_use]
pub fn is_dir_excluded_git(rules: &RuleSet, dir: &str) -> bool {
    let mut excluded = false;
    for rule in &rules.rules {
        if pattern_matches(&rule.pattern, dir, Dialect::GitIgnore) {
            excluded = !rule.negated;
        }
    }
    excluded
}

/// Evaluates whether a normalized relative printable-ASCII regular file `path` is excluded
/// by `rules`.
///
/// Returns `false` if `path` contains control or non-ASCII bytes.
#[must_use]
pub fn is_excluded(rules: &RuleSet, path: &str) -> bool {
    if !is_printable_ascii(path.as_bytes()) {
        return false;
    }
    match rules.dialect {
        Dialect::GitIgnore => {
            if ancestors(path).any(|dir| is_dir_excluded_git(rules, dir)) {
                return true;
            }
            let mut excluded = false;
            for rule in &rules.rules {
                if rule_matches_file(rule, path, Dialect::GitIgnore) {
                    excluded = !rule.negated;
                }
            }
            excluded
        }
        Dialect::DockerIgnore | Dialect::Glob => {
            let mut excluded = false;
            for rule in &rules.rules {
                if rule_matches_file(rule, path, rules.dialect) {
                    excluded = !rule.negated;
                }
            }
            excluded
        }
    }
}

/// Validates and normalizes `raw_path`, then evaluates whether `rules` excludes it.
pub fn eval_path(rules: &RuleSet, raw_path: &str) -> Result<bool> {
    let normalized = validate_relative_path(raw_path)?;
    Ok(is_excluded(rules, &normalized))
}

fn match_atoms(atoms: &[Atom], path: &[u8]) -> bool {
    let cols = path.len() + 1;
    let mut memo = vec![0u8; (atoms.len() + 1) * cols];
    match_rec(atoms, path, 0, 0, cols, &mut memo)
}

fn match_rec(
    atoms: &[Atom],
    path: &[u8],
    ai: usize,
    pi: usize,
    cols: usize,
    memo: &mut [u8],
) -> bool {
    let key = ai * cols + pi;
    if memo[key] != 0 {
        return memo[key] == 2;
    }

    let matched = if ai == atoms.len() {
        pi == path.len()
    } else {
        match &atoms[ai] {
            Atom::Literal(b) => {
                pi < path.len()
                    && path[pi] == *b
                    && match_rec(atoms, path, ai + 1, pi + 1, cols, memo)
            }
            Atom::Slash => {
                pi < path.len()
                    && path[pi] == b'/'
                    && match_rec(atoms, path, ai + 1, pi + 1, cols, memo)
            }
            Atom::AnyChar => {
                pi < path.len()
                    && path[pi] != b'/'
                    && match_rec(atoms, path, ai + 1, pi + 1, cols, memo)
            }
            Atom::Class(class) => {
                pi < path.len()
                    && class.matches_byte(path[pi])
                    && match_rec(atoms, path, ai + 1, pi + 1, cols, memo)
            }
            Atom::Star => {
                match_rec(atoms, path, ai + 1, pi, cols, memo)
                    || (pi < path.len()
                        && path[pi] != b'/'
                        && match_rec(atoms, path, ai, pi + 1, cols, memo))
            }
            Atom::GlobStarPrefix => {
                if match_rec(atoms, path, ai + 1, pi, cols, memo) {
                    true
                } else if pi < path.len() && path[pi] != b'/' {
                    match path[pi..].iter().position(|&b| b == b'/') {
                        Some(rel) => match_rec(atoms, path, ai, pi + rel + 1, cols, memo),
                        None => false,
                    }
                } else {
                    false
                }
            }
            Atom::GlobStarTail => {
                is_valid_non_empty_suffix(&path[pi..])
                    && match_rec(atoms, path, ai + 1, path.len(), cols, memo)
            }
        }
    };

    memo[key] = if matched { 2 } else { 1 };
    matched
}

fn is_printable_ascii(bytes: &[u8]) -> bool {
    bytes.iter().all(|&b| (0x20..=0x7E).contains(&b))
}

fn is_valid_non_empty_suffix(slice: &[u8]) -> bool {
    !slice.is_empty()
        && slice
            .split(|&b| b == b'/')
            .all(|seg| !seg.is_empty() && seg != b"." && seg != b"..")
}

#[cfg(test)]
mod tests {
    use crate::dialect::Dialect;
    use crate::pattern::{ParseOptions, RuleSet};

    use super::{
        eval_path, is_excluded, validate_relative_path, validate_relative_path_with_space,
    };

    fn parse(input: &str, dialect: Dialect) -> RuleSet {
        match RuleSet::parse(input, dialect, ParseOptions::default()) {
            Ok(rs) => rs,
            Err(err) => panic!("parse failed: {err}"),
        }
    }

    #[test]
    fn validates_and_normalizes_paths() {
        assert_eq!(
            validate_relative_path("a/b.txt").ok().as_deref(),
            Some("a/b.txt")
        );
        assert_eq!(
            validate_relative_path("././a/.env").ok().as_deref(),
            Some("a/.env")
        );
        for valid in [
            "a",
            ".env",
            ".gitignore",
            "...",
            "..config",
            "a.b",
            "a..b",
            "src/.../mod.rs",
            "src/.hidden/file.txt",
            "foo bar/baz.txt",
        ] {
            assert_eq!(
                validate_relative_path(valid).ok().as_deref(),
                Some(valid),
                "should accept valid path '{valid}'"
            );
        }

        for invalid in [
            "",
            "/",
            "/abs/path",
            "dir/",
            "a//b",
            ".",
            "..",
            "a/.",
            "a/..",
            "../a",
            "a/./b",
            "a/../b",
            "a/b/../c",
            "bad\npath",
            "bad\0path",
            "bad\x7fpath",
            "café",
            "résumé.txt",
            "src/文件.rs",
        ] {
            assert!(
                validate_relative_path(invalid).is_err(),
                "should reject invalid path '{invalid}'"
            );
        }

        // Space policy check for non-space vs space-enabled comparison alphabets.
        assert!(validate_relative_path_with_space("foo bar", true).is_ok());
        assert!(validate_relative_path_with_space("foo bar", false).is_err());

        // Public eval_path rejects non-ASCII and control paths with typed errors.
        let wildcard = parse("**\n", Dialect::Glob);
        for unsupported in [
            "café",
            "résumé.txt",
            "src/文件.rs",
            "a\0b",
            "a\x01b",
            "a\x7fb",
        ] {
            assert!(eval_path(&wildcard, unsupported).is_err());
            assert!(!is_excluded(&wildcard, unsupported));
        }
    }

    #[test]
    fn evaluates_git_docker_and_glob_semantics() {
        // Preset 1: Docker secret leak (.env unanchored in gitignore vs anchored in dockerignore)
        let git_env = parse(".env\n", Dialect::GitIgnore);
        let docker_env = parse(".env\n", Dialect::DockerIgnore);
        assert!(is_excluded(&git_env, ".env"));
        assert!(is_excluded(&git_env, "a/.env"));
        assert!(is_excluded(&docker_env, ".env"));
        assert!(!is_excluded(&docker_env, "a/.env"));

        // Preset 2: Dead negation inside pruned directory (gitignore vs dockerignore)
        let rules = "dist/\n!dist/manifest.json\n";
        let git_pruned = parse(rules, Dialect::GitIgnore);
        let docker_reincluded = parse(rules, Dialect::DockerIgnore);
        assert!(is_excluded(&git_pruned, "dist/manifest.json"));
        assert!(!is_excluded(&docker_reincluded, "dist/manifest.json"));
        assert!(is_excluded(&docker_reincluded, "dist/bundle.js"));
        assert!(!is_excluded(&docker_reincluded, "dist"));

        // Preset 3: Glob refactor src/*/mod.rs vs src/**/mod.rs
        let old_glob = parse("src/*/mod.rs\n", Dialect::Glob);
        let new_glob = parse("src/**/mod.rs\n", Dialect::Glob);
        assert!(!is_excluded(&old_glob, "src/mod.rs"));
        assert!(is_excluded(&new_glob, "src/mod.rs"));
        assert!(is_excluded(&old_glob, "src/a/mod.rs"));
        assert!(is_excluded(&new_glob, "src/a/b/mod.rs"));

        // eval_path normalizes leading ./
        assert_eq!(eval_path(&new_glob, "./src/mod.rs").ok(), Some(true));
    }

    #[test]
    fn handles_adversarial_wildcard_backtracking_fast() {
        let rules = parse("a*a*a*a*a*a*a*a*a*a*b\n", Dialect::Glob);
        assert!(!is_excluded(&rules, "aaaaaaaaaaaaaaaaaaaaaaaaaaaaac"));
        assert!(is_excluded(&rules, "aaaaaaaaaaaaaaaaaaaaaaaaaaaaab"));
    }
}
