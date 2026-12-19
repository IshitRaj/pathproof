//! Automata engine: alphabet compression, Thompson NFA compilation, bounded DFAs,
//! and shortest-witness BFS synthesis.

pub mod alphabet;
pub mod bfs;
pub mod dfa;
pub mod nfa;

pub use alphabet::Alphabet;
pub use bfs::{find_witnesses, shortest_witness};
pub use dfa::{CompiledRuleSet, Dfa, compile_ruleset};
pub use nfa::{Nfa, NfaState};
