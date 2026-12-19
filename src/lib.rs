#![forbid(unsafe_code)]
#![deny(clippy::unwrap_used, clippy::expect_used)]

//! `pathproof`: formal equivalence prover, dead-rule linter, and path tracer
//! for `.gitignore`, `.dockerignore`, and CI glob rule files.

/// Crate version reported by CLI and web workbench diagnostics.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

#[cfg(test)]
mod tests {
    use super::VERSION;

    #[test]
    fn version_is_non_empty() {
        assert!(!VERSION.is_empty());
    }
}
