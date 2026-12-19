//! Automata engine: alphabet compression and Thompson NFA compilation.

pub mod alphabet;
pub mod nfa;

pub use alphabet::Alphabet;
pub use nfa::{Nfa, NfaState};
