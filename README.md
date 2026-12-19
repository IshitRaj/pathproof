# pathproof

Formal equivalence prover, cross-dialect auditor, dead-rule linter, and path tracer for `.gitignore`, `.dockerignore`, and CI glob rule files.

Instead of checking only paths you remember to test, `pathproof` compiles rule files into finite automata, mathematically proves whether two rule sets behave identically across **every possible path**, and synthesizes the **shortest distinguishing counterexample path** when they differ.

## Quick Start

```bash
cargo test
cargo run -- --help
```

*(Full usage, examples, edge-case matrix, and Code Olympics documentation will be completed as modules land.)*

## License

MIT
