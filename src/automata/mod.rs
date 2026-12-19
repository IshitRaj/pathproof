//! Automata engine: alphabet compression, Thompson NFA compilation, and bounded DFAs.

pub mod alphabet;
pub mod dfa;
pub mod nfa;

pub use alphabet::Alphabet;
pub use dfa::{CompiledRuleSet, Dfa, compile_ruleset};
pub use nfa::{Nfa, NfaState};
