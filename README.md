# pathproof

**Formal equivalence prover, dead-rule linter, and path tracer for `.gitignore`, `.dockerignore`, and CI glob rules.**

![Rust](https://img.shields.io/badge/Rust-stable-18181b?style=flat-square)
![Unsafe](https://img.shields.io/badge/unsafe-forbid-18181b?style=flat-square)
![License](https://img.shields.io/badge/license-MIT-18181b?style=flat-square)

Ad-hoc glob testing only checks the few paths you remember to try. `pathproof` compiles rule files into deterministic finite automata (DFAs) over the entire space of valid relative POSIX paths, mathematically proves whether two rule sets behave identically across **every possible path** (even across dialects like `.gitignore` vs. `.dockerignore`), and synthesizes the **shortest distinguishing counterexample** when they differ.

Single Rust binary · 100% offline · zero `unsafe` · zero `.unwrap()` / `.expect()` in production code.

<br>

> **Code Olympics Winter Championship 2026 · Discipline: Precision** (formal verification & hostile-input resilience)

---

## Quick Start

```bash
# Install directly from Git
cargo install --git https://github.com/IshitRaj/pathproof

# Or run from a local clone against the bundled examples
cargo run -- diff examples/docker-leak/.gitignore examples/docker-leak/.dockerignore
cargo run -- lint examples/dead-negation/.gitignore
cargo run -- ui
```

Requires Rust 1.85+ (Edition 2024).

## Running the Test Suite

From a clean checkout, run the entire test suite (unit tests, `proptest` differential fuzzing, `git check-ignore` oracle tests, adversarial hostile-input tests, CLI integration tests, and local HTTP workbench tests) with a single command:

```bash
cargo test
```

---

## Three Real-World Walkthroughs

All outputs below were captured verbatim from `./target/release/pathproof` against the bundled `examples/` fixtures.

### 1. Docker `.env` Secret Leak (`.gitignore` vs. `.dockerignore`)

Copying `.env` from `.gitignore` into `.dockerignore` looks identical—but `.gitignore` leaves patterns without `/` **unanchored** (matching at any depth), whereas `.dockerignore` is **root-anchored** by default. Nested secrets like `a/.env` silently leak into Docker build contexts.

```console
$ pathproof diff examples/docker-leak/.gitignore examples/docker-leak/.dockerignore --limit 2
NOT EQUIVALENT (E_right ⊂ E_left (left excludes strictly more))
Left:  examples/docker-leak/.gitignore (gitignore)
Right: examples/docker-leak/.dockerignore (dockerignore)

Excluded by left, INCLUDED by right (E_left \ E_right):
  - a/.env
      left:  excluded (line 2: .env)
      right: included (no matching rule)
  - d/.env
      left:  excluded (line 2: .env)
      right: included (no matching rule)

Stats: alphabet=13 classes, left=40 states, right=30 states, diff=(94, 94) states, 1ms
```

### 2. Git `dist/` Directory Pruning vs. Docker Re-Inclusion

Writing `dist/` followed by `!dist/manifest.json` works in Docker, where subtrees can be re-included, but **silently fails in Git**: once Git excludes directory `dist/`, it never descends into it, making `!dist/manifest.json` dead.

```console
$ pathproof lint examples/dead-negation/.gitignore
ISSUES FOUND: examples/dead-negation/.gitignore (gitignore) — 1 issue
  line 3 [error][dead_negation_pruned]: negation '!dist/manifest.json' is unreachable because a parent directory remains pruned (e.g. 'dist/manifest.json')
    rule:    !dist/manifest.json
    witness: dist/manifest.json
Stats: 2 rules, alphabet=14 classes, final=36 states, 0ms
```

Tracing `dist/manifest.json` side-by-side confirms the exact divergence:

```console
$ pathproof explain examples/dead-negation/.gitignore dist/manifest.json
Path:    dist/manifest.json
Source:  examples/dead-negation/.gitignore (gitignore)
Verdict: EXCLUDED
Decisive rule: line 2: dist/
Pruned ancestor: 'dist' (line 2: dist/)
Trace:
  line 2 [prune_ancestor] 'dist/' -> excludes ancestor directory 'dist' (pruning all descendants)
  line 3 [skipped_pruned] '!dist/manifest.json' -> negation matches 'dist/manifest.json', but is ineffective because ancestor directory 'dist' is pruned
```

```console
$ pathproof explain examples/dead-negation/.dockerignore dist/manifest.json
Path:    dist/manifest.json
Source:  examples/dead-negation/.dockerignore (dockerignore)
Verdict: INCLUDED
Decisive rule: line 3: !dist/manifest.json
Trace:
  line 2 [exclude] 'dist/' -> excludes subtree under ancestor directory 'dist'
  line 3 [include] '!dist/manifest.json' -> re-includes file 'dist/manifest.json'
```

### 3. Sneaky CI Glob Refactor (`*` vs. `**`)

Refactoring `src/*/mod.rs` to `src/**/mod.rs` is not a pure generalization to deeper directories: `/**/` also matches **zero** intermediate segments, newly matching `src/mod.rs`.

```console
$ pathproof diff examples/glob-refactor/old.rules examples/glob-refactor/new.rules --limit 2
NOT EQUIVALENT (E_left ⊂ E_right (right excludes strictly more))
Left:  examples/glob-refactor/old.rules (glob)
Right: examples/glob-refactor/new.rules (glob)

Excluded by right, INCLUDED by left (E_right \ E_left):
  - src/mod.rs
      left:  included (no matching rule)
      right: excluded (line 2: src/**/mod.rs)
  - src/a/a/mod.rs
      left:  included (no matching rule)
      right: excluded (line 2: src/**/mod.rs)

Stats: alphabet=9 classes, left=27 states, right=20 states, diff=(43, 43) states, 0ms
```

---

## CLI Reference

```text
pathproof diff    <LEFT> <RIGHT> [--left-dialect D] [--right-dialect D] [--dialect D]
                                 [--limit N] [--max-states N] [--strict] [--json]
pathproof lint    <FILE>         [--dialect D] [--max-states N] [--strict] [--json]
pathproof explain <FILE> <PATH>  [--dialect D] [--strict] [--json]
pathproof ui      [LEFT] [RIGHT] [--left-dialect D] [--right-dialect D] [--port P] [--no-open]
                                 (alias: `pathproof serve`)
```

### Key Options

- **Dialects (`gitignore`, `dockerignore`, `glob`)**: Auto-detected from filename when omitted (`.gitignore`, `*.gitignore`, `.npmignore`, `.eslintignore`, `.prettierignore` → `gitignore`; `.dockerignore` / `*.dockerignore` → `dockerignore`; anything else or `-` → `glob`). Explicit `--dialect`, `--left-dialect`, and `--right-dialect` always override auto-detection.
- **`-` (stdin)**: Any single input file may be `-` (reading both `LEFT` and `RIGHT` from stdin is rejected with exit code `2`).
- **`--limit N`**: Maximum shortest distinguishing witnesses returned per direction in `diff` (default `5`; `0` disables enumeration while keeping the exact equivalence verdict).
- **`--max-states N`**: Hard cap on DFA states per compilation or product pass (default `100000`). Exceeding the cap returns cleanly with exit code `3`.
- **`--strict`**: Fail with a parse error (exit code `2`) on syntax hazards (unclosed `[`, reversed range `[z-a]`, dangling trailing `\`) instead of emitting non-fatal warnings.
- **`--json`**: Emit structured, machine-readable JSON on `stdout`.

### Exit Codes

| Code | Meaning |
|---|---|
| `0` | Equivalent (`diff`), zero issues (`lint`), or success (`explain` / `ui`) |
| `1` | Not equivalent (`diff`) or one or more lint issues found (`lint`) |
| `2` | Invalid CLI usage, unreadable file, invalid UTF-8 / non-ASCII input, or `--strict` parse error |
| `3` | Resource budget exceeded (`INCONCLUSIVE` — `--max-states` cap reached) |

---

## Embedded Offline Web Workbench (`pathproof ui`)

`pathproof ui` (or `pathproof serve`) starts a synchronous loopback HTTP server bound strictly to `127.0.0.1` (default port `4173`, falling back to an OS-assigned ephemeral port if busy). All HTML, CSS, and vanilla JavaScript are embedded into the binary via `include_str!`—zero npm builds, zero external CDN requests, and zero `innerHTML` sinks.

```bash
# Launch with built-in trap presets
pathproof ui

# Or preload two local rule files directly
pathproof ui examples/docker-leak/.gitignore examples/docker-leak/.dockerignore --no-open
```

The workbench includes:
- **Side-by-side editors** with dialect auto-detection, file drag-and-drop, line-number gutters with live error/warning highlights, and one-click trap presets.
- **Instant Equivalence Verdict & Witness Pills**: clicking any counterexample populates the **Explain path** tab and highlights its transitions in the automaton viewer.
- **Explain path**: side-by-side rule trace comparing Left and Right on any relative POSIX path (preserving leading/trailing spaces verbatim).
- **Linter**: exact DFA-backed diagnostics (`dead_negation_pruned`, `dead_negation_no_effect`, `redundant_rule`, `overridden_rule`, `syntax_warning`) with clickable witness paths.
- **Interactive SVG Automaton Viewer**: renders trimmed difference DFAs (`Only Left`, `Only Right`) and individual rule-set DFAs (`Left DFA`, `Right DFA`) capped at `<= 35` live states for readability, with pan/zoom and shortest-witness path highlighting.

JSON API endpoints exposed on `127.0.0.1`: `GET /api/health`, `GET /api/presets`, `POST /api/diff`, `POST /api/lint`, `POST /api/explain`, and `POST /api/graph`.

---

## Architecture & Dialect Semantics

### Compilation & Proof Pipeline

1. **Alphabet Compression (`src/automata/alphabet.rs`)**: Inspects literals and character-class predicates across the rule set(s) (always isolating `'/'` and `'.'`) and partitions printable ASCII path bytes into minimal equivalence classes (typically 4–25 classes). Each class receives a readable canonical representative byte (`a-z`, `0-9`, `_`, `-`, `.`, `A-Z`, ...) so synthesized counterexamples look like `a/.env` instead of `!/.env`.
2. **Thompson NFA → Bounded DFA (`src/automata/nfa.rs`, `src/automata/dfa.rs`)**: Compiles each rule pattern to a Thompson NFA and determinizes it via deterministic subset construction under `max_states`. All effective languages are intersected with the normalized relative POSIX path universe $U$ (non-empty segments separated by single `'/'`, rejecting leading/trailing `'/'`, `'//'`, `.`, and `..`).
3. **Product Difference & BFS Shortest Witness (`src/automata/bfs.rs`, `src/analysis/diff.rs`)**: Computes `only_left = E_left \ E_right` and `only_right = E_right \ E_left` via total-DFA product construction, then runs lexicographically canonical BFS to find minimal-length distinguishing paths.
4. **Independent Self-Verification (`src/reference.rs`)**: Every witness produced by `diff` is independently checked against a separate memoized DP reference evaluator (cross-validated against real `git check-ignore` in `tests/git_oracle.rs` and randomized `proptest` fuzzing in `tests/differential.rs`). Any disagreement aborts with an explicit internal invariant error rather than emitting a false witness.

### Exact Dialect Equations

Let $U$ be the valid normalized relative POSIX path universe and $M_i \subseteq U$ be the pattern language of rule $i$:

- **`gitignore`** (unanchored unless raw pattern before trailing `/` contains `/`; `[!...]` negates char classes):
  - Tracks file exclusions $F$ and directory exclusions $D$ sequentially (positive rules add to $F, D$, or only $D$ if `dir_only`; negated rules subtract).
  - Effective excluded file language: $E_{\text{gitignore}} = F \cup \bigl((D \cdot \text{"/"} \cdot U) \cap U\bigr)$. Any file under a directory remaining in $D$ is pruned unconditionally.
- **`dockerignore`** (root-anchored by default; leading `./` or `/` stripped; `[^...]` negates char classes):
  - Subtree expansion per rule: $S_i = (M_i \cdot \text{"/"} \cdot U) \cap U$; `dir_only` rules act on $S_i$, non-`dir_only` rules act on $M_i \cup S_i$.
  - Sequential union/difference on $F$ without directory pruning, so `!dist/manifest.json` after `dist/` re-includes the file.
- **`glob`** (root-anchored; leading `/` stripped; `[!...]` negates char classes):
  - Sequential union/difference on $F$: `dir_only` rules act on $(M_i \cdot \text{"/"} \cdot U) \cap U$, non-`dir_only` rules act directly on $M_i$.

### Precision Scope & Assumptions

- **Path domain**: Canonical normalized relative printable-ASCII POSIX paths (`0x21..=0x7E`, plus `' '` whenever any rule in the comparison explicitly references space). Non-ASCII UTF-8 rules or paths return a typed `InvalidInput` error (exit code `2`) instead of silently approximating bytes.
- **Single-file scope**: Rules are evaluated as a standalone root ignore file (nested per-directory `.gitignore` hierarchies and symlink dereferencing are out of scope).
- **Bounded work**: `max_states` caps states created in any single determinization or product pass; HTTP request bodies are capped at 512 KiB; exported SVG graphs are capped at 35 live states with `truncated: true` when larger.
- **Safety & zero external runtime dependencies**: Crate-level `#![forbid(unsafe_code)]` and `#![deny(clippy::unwrap_used, clippy::expect_used)]` eliminate panic/UB surfaces in production code; the local `pathproof ui` workbench embeds all HTML, CSS, and vanilla JS via `include_str!` for 100% offline execution.

---

## AI Tool Usage

`pathproof` was built using a human-directed, multi-agent workflow rather than hand-writing the engine from scratch:

* **Architecture & Specification:** AI models helped research and design the formal verification approach (alphabet equivalence classes, NFA→DFA compilation, Git vs. Docker semantics, and bounded state budgets) and turn it into a 12-batch specification.
* **Implementation & Review:** Coding agents implemented the Rust engine, CLI, embedded offline Web UI, and test suite incrementally batch by batch. A separate read-only reviewer agent audited each batch for panics, spec drift, XSS, and edge-case bugs before commits.
* **Human Role:** I coordinated the workflow, set the constraints (zero `unsafe`/`unwrap`/`expect`, offline-only UI, strict `fmt`/`clippy`/test gates), ran manual CLI and browser testing, and directed the UI/UX redesign to replace the initial generated layout with a cleaner workbench (progressive disclosure, file loading, and witness-focused graph rendering).

---

## License

[MIT](LICENSE)
