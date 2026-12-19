use std::error::Error;
use std::fmt;
use std::io;
use std::path::PathBuf;
use std::str::Utf8Error;

/// Convenience result alias for `pathproof` operations.
pub type Result<T> = std::result::Result<T, PathProofError>;

/// Typed error model for all `pathproof` parsing, automata, I/O, and verification failures.
#[derive(Debug)]
pub enum PathProofError {
    /// Filesystem or stream I/O failure.
    Io {
        path: Option<PathBuf>,
        source: io::Error,
    },
    /// Input bytes could not be decoded as UTF-8.
    InvalidUtf8 {
        path: Option<PathBuf>,
        source: Utf8Error,
    },
    /// Syntax error in a rule file (returned in `--strict` mode).
    Parse { line: usize, message: String },
    /// DFA compilation or product operation exceeded the configured state cap.
    StateBudgetExceeded { limit: usize },
    /// Invalid user argument, dialect name, path, or CLI combination.
    InvalidInput(String),
    /// Self-verification check detected a discrepancy between engines.
    InternalInvariant(String),
}

impl PathProofError {
    /// Constructs a path-attributed I/O error.
    #[must_use]
    pub fn io(path: impl Into<PathBuf>, source: io::Error) -> Self {
        Self::Io {
            path: Some(path.into()),
            source,
        }
    }

    /// Constructs a UTF-8 decoding error with an optional path context.
    #[must_use]
    pub fn invalid_utf8(path: Option<PathBuf>, source: Utf8Error) -> Self {
        Self::InvalidUtf8 { path, source }
    }

    /// Constructs a 1-indexed line parse error.
    #[must_use]
    pub fn parse(line: usize, message: impl Into<String>) -> Self {
        Self::Parse {
            line,
            message: message.into(),
        }
    }

    /// Maps the error to the documented CLI exit code (`3` for state budget exceeded, `2` otherwise).
    #[must_use]
    pub const fn exit_code(&self) -> u8 {
        match self {
            Self::StateBudgetExceeded { .. } => 3,
            Self::Io { .. }
            | Self::InvalidUtf8 { .. }
            | Self::Parse { .. }
            | Self::InvalidInput(_)
            | Self::InternalInvariant(_) => 2,
        }
    }
}

impl fmt::Display for PathProofError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io { path, source } => match path {
                Some(p) => write!(f, "I/O error for '{}': {source}", p.display()),
                None => write!(f, "I/O error: {source}"),
            },
            Self::InvalidUtf8 { path, source } => match path {
                Some(p) => write!(f, "invalid UTF-8 in '{}': {source}", p.display()),
                None => write!(f, "invalid UTF-8 input: {source}"),
            },
            Self::Parse { line, message } => write!(f, "parse error at line {line}: {message}"),
            Self::StateBudgetExceeded { limit } => {
                write!(f, "automaton state budget exceeded (limit: {limit} states)")
            }
            Self::InvalidInput(msg) => write!(f, "invalid input: {msg}"),
            Self::InternalInvariant(msg) => write!(f, "internal invariant violation: {msg}"),
        }
    }
}

impl Error for PathProofError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Io { source, .. } => Some(source),
            Self::InvalidUtf8 { source, .. } => Some(source),
            Self::Parse { .. }
            | Self::StateBudgetExceeded { .. }
            | Self::InvalidInput(_)
            | Self::InternalInvariant(_) => None,
        }
    }
}

impl From<io::Error> for PathProofError {
    fn from(source: io::Error) -> Self {
        Self::Io { path: None, source }
    }
}

#[cfg(test)]
mod tests {
    use std::error::Error;
    use std::io;
    use std::path::PathBuf;

    use super::PathProofError;

    #[test]
    fn exit_codes_match_cli_contract() {
        let budget = PathProofError::StateBudgetExceeded { limit: 100_000 };
        assert_eq!(budget.exit_code(), 3);

        let io_err = PathProofError::io(".gitignore", io::Error::from(io::ErrorKind::NotFound));
        assert_eq!(io_err.exit_code(), 2);
        assert!(io_err.source().is_some());

        let Err(from_utf8_err) = String::from_utf8(vec![0xFF, 0xFE]) else {
            panic!("expected invalid UTF-8 bytes to fail decoding");
        };
        let utf8_err = PathProofError::invalid_utf8(
            Some(PathBuf::from("bad.rules")),
            from_utf8_err.utf8_error(),
        );
        assert_eq!(utf8_err.exit_code(), 2);
        assert!(utf8_err.source().is_some());

        let parse_err = PathProofError::parse(7, "unclosed character class '['");
        assert_eq!(parse_err.exit_code(), 2);
        assert!(parse_err.to_string().contains("line 7"));

        let input_err = PathProofError::InvalidInput("cannot read both inputs from stdin".into());
        assert_eq!(input_err.exit_code(), 2);

        let inv_err = PathProofError::InternalInvariant("witness mismatch".into());
        assert_eq!(inv_err.exit_code(), 2);
        assert!(inv_err.source().is_none());
    }
}
