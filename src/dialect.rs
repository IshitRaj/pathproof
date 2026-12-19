use std::fmt;
use std::path::Path;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::error::PathProofError;

/// Rule-file dialect governing anchoring, negation, and directory pruning semantics.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Dialect {
    /// Git-style ignore semantics (`.gitignore`, `.npmignore`, `.eslintignore`, `.prettierignore`).
    GitIgnore,
    /// Docker build-context ignore semantics (`.dockerignore`).
    DockerIgnore,
    /// Root-anchored sequential glob rules (e.g. CI path filters).
    Glob,
}

impl Dialect {
    /// Canonical lowercase CLI/display name for this dialect.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::GitIgnore => "gitignore",
            Self::DockerIgnore => "dockerignore",
            Self::Glob => "glob",
        }
    }

    /// Infers the dialect from a rule file's basename.
    ///
    /// - `.dockerignore` (or `*.dockerignore`) -> [`Dialect::DockerIgnore`]
    /// - `.gitignore` (or `*.gitignore`), `.npmignore`, `.eslintignore`, `.prettierignore` -> [`Dialect::GitIgnore`]
    /// - Any other path, including `-` (stdin) -> [`Dialect::Glob`]
    #[must_use]
    pub fn detect_from_path(path: &Path) -> Self {
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            return Self::Glob;
        };
        let lower = name.to_ascii_lowercase();

        if lower == ".dockerignore" || lower.ends_with(".dockerignore") {
            Self::DockerIgnore
        } else if matches!(
            lower.as_str(),
            ".gitignore" | ".npmignore" | ".eslintignore" | ".prettierignore"
        ) || lower.ends_with(".gitignore")
        {
            Self::GitIgnore
        } else {
            Self::Glob
        }
    }

    /// Returns `true` when patterns without `/` are anchored to the root by default.
    #[must_use]
    pub const fn is_root_anchored_by_default(self) -> bool {
        match self {
            Self::GitIgnore => false,
            Self::DockerIgnore | Self::Glob => true,
        }
    }

    /// Returns `true` when excluding a parent directory prunes all descendants unconditionally.
    #[must_use]
    pub const fn uses_dir_pruning(self) -> bool {
        matches!(self, Self::GitIgnore)
    }

    /// Returns `true` when `[^...]` negates a character class (Go `filepath.Match` style).
    ///
    /// Otherwise `[!...]` is the negation syntax and `^` is matched literally.
    #[must_use]
    pub const fn caret_negates_char_class(self) -> bool {
        matches!(self, Self::DockerIgnore)
    }
}

impl fmt::Display for Dialect {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for Dialect {
    type Err = PathProofError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "gitignore" => Ok(Self::GitIgnore),
            "dockerignore" => Ok(Self::DockerIgnore),
            "glob" => Ok(Self::Glob),
            _ => Err(PathProofError::InvalidInput(format!(
                "unknown dialect '{s}'; expected one of: gitignore, dockerignore, glob"
            ))),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::Dialect;
    use crate::error::PathProofError;

    #[test]
    fn detects_known_filenames_and_nested_paths() {
        assert_eq!(
            Dialect::detect_from_path(Path::new(".gitignore")),
            Dialect::GitIgnore
        );
        assert_eq!(
            Dialect::detect_from_path(Path::new(".npmignore")),
            Dialect::GitIgnore
        );
        assert_eq!(
            Dialect::detect_from_path(Path::new(".eslintignore")),
            Dialect::GitIgnore
        );
        assert_eq!(
            Dialect::detect_from_path(Path::new(".prettierignore")),
            Dialect::GitIgnore
        );
        assert_eq!(
            Dialect::detect_from_path(Path::new("examples/docker-leak/.gitignore")),
            Dialect::GitIgnore
        );
        assert_eq!(
            Dialect::detect_from_path(Path::new(".dockerignore")),
            Dialect::DockerIgnore
        );
        assert_eq!(
            Dialect::detect_from_path(Path::new("deploy/Dockerfile.prod.dockerignore")),
            Dialect::DockerIgnore
        );
        assert_eq!(
            Dialect::detect_from_path(Path::new("ci.rules")),
            Dialect::Glob
        );
        assert_eq!(Dialect::detect_from_path(Path::new("-")), Dialect::Glob);
        assert_eq!(Dialect::detect_from_path(Path::new("")), Dialect::Glob);
    }

    #[test]
    fn parses_and_displays_dialects() {
        for dialect in [Dialect::GitIgnore, Dialect::DockerIgnore, Dialect::Glob] {
            let parsed = dialect.to_string().parse::<Dialect>();
            assert!(matches!(parsed, Ok(d) if d == dialect));
        }
        assert!(matches!(
            " GitIgnore ".parse::<Dialect>(),
            Ok(Dialect::GitIgnore)
        ));
        assert!(matches!(
            "unknown".parse::<Dialect>(),
            Err(PathProofError::InvalidInput(_))
        ));
    }

    #[test]
    fn semantic_feature_flags_match_spec() {
        assert!(!Dialect::GitIgnore.is_root_anchored_by_default());
        assert!(Dialect::GitIgnore.uses_dir_pruning());
        assert!(!Dialect::GitIgnore.caret_negates_char_class());

        assert!(Dialect::DockerIgnore.is_root_anchored_by_default());
        assert!(!Dialect::DockerIgnore.uses_dir_pruning());
        assert!(Dialect::DockerIgnore.caret_negates_char_class());

        assert!(Dialect::Glob.is_root_anchored_by_default());
        assert!(!Dialect::Glob.uses_dir_pruning());
        assert!(!Dialect::Glob.caret_negates_char_class());
    }
}
