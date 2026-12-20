use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};

use pathproof::{
    DEFAULT_MAX_STATES, Dialect, DiffOptions, IssueKind, LintOptions, ParseOptions, PathProofError,
    RuleSet, SetRelation, StepEffect, Verdict, compare_rules, eval_path, explain_path, lint_rules,
};
use serde_json::Value;

static TEMP_COUNTER: AtomicUsize = AtomicUsize::new(0);

/// RAII temp directory under `std::env::temp_dir()`, cleaned up automatically on drop.
struct TempDir(PathBuf);

impl TempDir {
    fn new(label: &str) -> Self {
        let id = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "pathproof_adv_{label}_{}_{}",
            std::process::id(),
            id
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("failed to create temp dir");
        Self(dir)
    }

    fn write_bytes(&self, name: &str, bytes: &[u8]) -> PathBuf {
        let path = self.0.join(name);
        fs::write(&path, bytes).expect("failed to write temp fixture");
        path
    }

    fn write_text(&self, name: &str, text: &str) -> PathBuf {
        self.write_bytes(name, text.as_bytes())
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn bin_path() -> &'static str {
    env!("CARGO_BIN_EXE_pathproof")
}

fn run_cli(args: &[&str]) -> Output {
    Command::new(bin_path())
        .args(args)
        .output()
        .expect("failed to execute pathproof binary")
}

fn run_cli_stdin(args: &[&str], stdin_bytes: &[u8]) -> Output {
    let mut child = Command::new(bin_path())
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("failed to spawn pathproof binary");

    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(stdin_bytes).expect("failed to write stdin");
    }

    child
        .wait_with_output()
        .expect("failed to wait for pathproof binary")
}

fn parse_json(output: &Output) -> Value {
    let stdout = String::from_utf8_lossy(&output.stdout);
    serde_json::from_str(&stdout).unwrap_or_else(|err| {
        panic!(
            "invalid JSON stdout: {err}\nstdout:\n{stdout}\nstderr:\n{}",
            String::from_utf8_lossy(&output.stderr)
        )
    })
}

fn p(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

#[test]
fn empty_and_comment_only_files_are_equivalent_and_clean_across_all_dialects() {
    let tmp = TempDir::new("empty_comments");
    let empty_file = tmp.write_text("empty.rules", "");
    let comment_file = tmp.write_text(
        "comments.rules",
        "# header comment\r\n   \r\n\t\t\r\n# trailing comment\n",
    );

    for dialect in ["gitignore", "dockerignore", "glob"] {
        let diff = run_cli(&[
            "diff",
            &p(&empty_file),
            &p(&comment_file),
            "--dialect",
            dialect,
            "--json",
        ]);
        assert_eq!(diff.status.code(), Some(0), "dialect={dialect}");
        let doc = parse_json(&diff);
        assert_eq!(doc["verdict"], "equivalent");
        assert_eq!(doc["relation"], "equivalent");

        let lint = run_cli(&["lint", &p(&comment_file), "--dialect", dialect, "--json"]);
        assert_eq!(lint.status.code(), Some(0), "dialect={dialect}");
        let lint_doc = parse_json(&lint);
        assert_eq!(lint_doc["issues"].as_array().map(Vec::len), Some(0));
    }
}

#[test]
fn handles_malformed_syntax_trailing_spaces_crlf_and_nested_globstars_without_panicking() {
    // Non-strict mode warns cleanly and never panics on adversarial syntax.
    let hostile = concat!(
        "# CRLF + syntax hazards\r\n",
        "[unclosed\r\n",
        "[]\r\n",
        "[z-a]\r\n",
        "dangling\\\r\n",
        "trailing_spaces   \r\n",
        "escaped_space\\ \r\n",
        "!**/**/**/**/deep/**/**/**\r\n",
        "!\r\n",
        "/\r\n",
    );

    for dialect in [Dialect::GitIgnore, Dialect::DockerIgnore, Dialect::Glob] {
        let rules = RuleSet::parse(hostile, dialect, ParseOptions { strict: false })
            .expect("non-strict parse must never fail");
        assert!(
            rules.warnings.len() >= 4,
            "expected warnings for {dialect}, got {:?}",
            rules.warnings
        );

        let lint = lint_rules(&rules, LintOptions::default())
            .expect("linting hostile rules should stay well within default budget");
        assert!(!lint.is_clean());

        let diff = compare_rules(&rules, &rules, DiffOptions::default())
            .expect("self-diff of hostile rules should succeed");
        assert_eq!(diff.verdict, Verdict::Equivalent);
    }

    // Strict mode rejects unclosed `[`, reversed `[z-a]`, and dangling `\` with exit code 2.
    let tmp = TempDir::new("strict_hazards");
    for (name, body) in [
        ("unclosed.rules", "[unclosed\n"),
        ("empty_bracket.rules", "[]\n"),
        ("reversed.rules", "[z-a]\n"),
        ("dangling.rules", "foo\\\n"),
    ] {
        let file = tmp.write_text(name, body);
        let out = run_cli(&["lint", &p(&file), "--dialect", "gitignore", "--strict"]);
        assert_eq!(out.status.code(), Some(2), "case={name}");
        assert!(out.stdout.is_empty(), "case={name}");
        assert!(
            String::from_utf8_lossy(&out.stderr).contains("parse error"),
            "case={name} stderr={}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    // Deeply nested redundant globstars normalize compactly and match reference semantics.
    let nested = RuleSet::parse(
        "**/**/**/**/**/foo/**/**/**\n",
        Dialect::Glob,
        ParseOptions::default(),
    )
    .expect("parse nested globstars");
    let canonical =
        RuleSet::parse("**/foo/**\n", Dialect::Glob, ParseOptions::default()).expect("parse canon");
    let diff = compare_rules(&nested, &canonical, DiffOptions::default()).expect("compare");
    assert_eq!(diff.verdict, Verdict::Equivalent);
    assert!(
        diff.stats.left_states <= 64,
        "redundant globstars should normalize without state blowup (got {} states)",
        diff.stats.left_states
    );
}

#[test]
fn non_utf8_and_non_ascii_files_fail_cleanly_with_exit_code_2() {
    let tmp = TempDir::new("bad_bytes");
    let binary = tmp.write_bytes("binary.gitignore", &[0x80, 0xFF, 0xFE, 0x00, 0xC3, 0x28]);
    let non_ascii = tmp.write_text("unicode.gitignore", "café.txt\n");

    let bin_lint = run_cli(&["lint", &p(&binary)]);
    assert_eq!(bin_lint.status.code(), Some(2));
    assert!(bin_lint.stdout.is_empty());
    assert!(String::from_utf8_lossy(&bin_lint.stderr).contains("UTF-8"));

    let bin_diff = run_cli(&["diff", &p(&binary), &p(&non_ascii)]);
    assert_eq!(bin_diff.status.code(), Some(2));
    assert!(bin_diff.stdout.is_empty());

    // Non-ASCII UTF-8 rules are rejected with InvalidInput (exit code 2), never panicking.
    let uni_lint = run_cli(&["lint", &p(&non_ascii)]);
    assert_eq!(uni_lint.status.code(), Some(2));
    assert!(uni_lint.stdout.is_empty());
    assert!(String::from_utf8_lossy(&uni_lint.stderr).contains("ASCII"));

    // Invalid UTF-8 via stdin also returns exit code 2.
    let stdin_bad = run_cli_stdin(
        &["explain", "-", "a.txt", "--dialect", "glob"],
        &[0xFF, 0xFE],
    );
    assert_eq!(stdin_bad.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&stdin_bad.stderr).contains("UTF-8"));
}

#[test]
fn budget_exhaustion_is_enforced_across_gitignore_dockerignore_and_500_rule_cli_stress() {
    // 1. GitIgnore budget exhaustion in both compare_rules and lint_rules.
    let git_left = RuleSet::parse(
        "dist/\n!dist/manifest.json\nalpha/one.log\nbeta/two.log\n",
        Dialect::GitIgnore,
        ParseOptions::default(),
    )
    .expect("parse git left");
    let git_right = RuleSet::parse(
        "build/\n!build/keep.json\ngamma/three.log\n",
        Dialect::GitIgnore,
        ParseOptions::default(),
    )
    .expect("parse git right");

    assert!(matches!(
        compare_rules(
            &git_left,
            &git_right,
            DiffOptions {
                witness_limit: 5,
                max_states: 2,
            }
        ),
        Err(PathProofError::StateBudgetExceeded { limit: 2 })
    ));
    assert!(matches!(
        lint_rules(&git_left, LintOptions { max_states: 2 }),
        Err(PathProofError::StateBudgetExceeded { limit: 2 })
    ));

    // 2. DockerIgnore budget exhaustion in both compare_rules and lint_rules.
    let docker_left = RuleSet::parse(
        "dist/\n!dist/manifest.json\n**/secret/*.key\n",
        Dialect::DockerIgnore,
        ParseOptions::default(),
    )
    .expect("parse docker left");
    let docker_right = RuleSet::parse(
        "dist/\n!dist/other.json\n**/secret/*.pem\n",
        Dialect::DockerIgnore,
        ParseOptions::default(),
    )
    .expect("parse docker right");

    assert!(matches!(
        compare_rules(
            &docker_left,
            &docker_right,
            DiffOptions {
                witness_limit: 5,
                max_states: 2,
            }
        ),
        Err(PathProofError::StateBudgetExceeded { limit: 2 })
    ));
    assert!(matches!(
        lint_rules(&docker_left, LintOptions { max_states: 2 }),
        Err(PathProofError::StateBudgetExceeded { limit: 2 })
    ));

    // 3. 500-rule stress file via real CLI binary hitting `--max-states` -> exit code 3.
    let tmp = TempDir::new("stress_500");
    let mut stress_rules = String::new();
    for i in 0..500 {
        stress_rules.push_str(&format!("svc_{i:03}/generated/**/artifact_{i:03}.bin\n"));
    }
    let stress_file = tmp.write_text("stress.gitignore", &stress_rules);
    let empty_file = tmp.write_text("empty.gitignore", "");

    let diff_out = run_cli(&[
        "diff",
        &p(&stress_file),
        &p(&empty_file),
        "--max-states",
        "25",
    ]);
    assert_eq!(diff_out.status.code(), Some(3));
    assert!(diff_out.stdout.is_empty());
    assert!(String::from_utf8_lossy(&diff_out.stderr).contains("state budget"));

    let lint_out = run_cli(&["lint", &p(&stress_file), "--max-states", "25"]);
    assert_eq!(lint_out.status.code(), Some(3));
    assert!(lint_out.stdout.is_empty());
    assert!(String::from_utf8_lossy(&lint_out.stderr).contains("state budget"));
}

#[test]
fn interleaved_multi_level_ancestor_and_file_explain_traces_match_reference() {
    let rules_src = concat!(
        "!a/b/c/d.txt\n", // line 1: file negation (unreachable once `a` is pruned)
        "a/\n",           // line 2: excludes ancestor `a`
        "!a/b/\n",        // line 3: descendant dir negation (unreachable)
        "*.txt\n",        // line 4: matches `a`? no; matches `a/b/c/d.txt` (unreachable)
        "!a/\n",          // line 5: temporarily re-includes `a`
        "a/b/c/\n",       // line 6: matches deeper descendant dir `a/b/c` (unreachable)
        "a/\n",           // line 7: decisively prunes shallowest ancestor `a`
        "!a/b/c/d.txt\n", // line 8: file negation (unreachable)
    );

    let git_rules = RuleSet::parse(rules_src, Dialect::GitIgnore, ParseOptions::default())
        .expect("parse git rules");
    let git_trace = explain_path(&git_rules, "a/b/c/d.txt").expect("explain git");
    assert!(git_trace.excluded);
    assert_eq!(
        git_trace.excluded,
        eval_path(&git_rules, "a/b/c/d.txt").expect("eval git")
    );
    assert_eq!(
        git_trace.pruned_ancestor.as_ref().map(|p| p.dir.as_str()),
        Some("a")
    );
    assert_eq!(git_trace.decisive_rule.as_ref().map(|r| r.line), Some(7));

    let summary: Vec<(usize, StepEffect, &str)> = git_trace
        .steps
        .iter()
        .map(|s| (s.line, s.effect, s.matched_path.as_str()))
        .collect();
    assert_eq!(
        summary,
        vec![
            (1, StepEffect::SkippedPrunedAncestor, "a/b/c/d.txt"),
            (2, StepEffect::Exclude, "a"),
            (3, StepEffect::SkippedPrunedAncestor, "a/b"),
            (4, StepEffect::SkippedPrunedAncestor, "a/b/c/d.txt"),
            (5, StepEffect::Include, "a"),
            (6, StepEffect::SkippedPrunedAncestor, "a/b/c"),
            (7, StepEffect::PruneAncestor, "a"),
            (8, StepEffect::SkippedPrunedAncestor, "a/b/c/d.txt"),
        ]
    );
    assert_eq!(git_trace.ineffective_negations().count(), 3);

    // Under DockerIgnore, no ancestor pruning occurs and the final `!a/b/c/d.txt` re-includes it.
    let docker_rules = RuleSet::parse(rules_src, Dialect::DockerIgnore, ParseOptions::default())
        .expect("parse docker rules");
    let docker_trace = explain_path(&docker_rules, "a/b/c/d.txt").expect("explain docker");
    assert!(!docker_trace.excluded);
    assert_eq!(
        docker_trace.excluded,
        eval_path(&docker_rules, "a/b/c/d.txt").expect("eval docker")
    );
    assert!(docker_trace.pruned_ancestor.is_none());
    assert_eq!(docker_trace.decisive_rule.as_ref().map(|r| r.line), Some(8));
}

#[test]
fn whitespace_sensitive_posix_paths_are_preserved_across_diff_explain_lint_and_cli() {
    // Leading space in GitIgnore/Glob is significant, whereas DockerIgnore trims leading spaces.
    let git_rules = RuleSet::parse(" a\nfoo\\ \n", Dialect::GitIgnore, ParseOptions::default())
        .expect("parse git whitespace");
    let docker_rules = RuleSet::parse(
        " a\nfoo\\ \n",
        Dialect::DockerIgnore,
        ParseOptions::default(),
    )
    .expect("parse docker whitespace");

    // 1. Direct explain preserves leading and trailing spaces verbatim.
    let git_leading = explain_path(&git_rules, " a").expect("explain leading space");
    assert_eq!(git_leading.path, " a");
    assert!(git_leading.excluded);
    assert!(
        !explain_path(&git_rules, "a")
            .expect("explain bare a")
            .excluded
    );

    let git_trailing = explain_path(&git_rules, "foo ").expect("explain trailing space");
    assert_eq!(git_trailing.path, "foo ");
    assert!(git_trailing.excluded);
    assert!(
        !explain_path(&git_rules, "foo")
            .expect("explain bare foo")
            .excluded
    );

    let docker_leading = explain_path(&docker_rules, " a").expect("explain docker leading");
    assert_eq!(docker_leading.path, " a");
    assert!(!docker_leading.excluded);
    assert!(
        explain_path(&docker_rules, "a")
            .expect("explain docker a")
            .excluded
    );

    // 2. Cross-dialect diff synthesizes space-containing witness `" a"` cleanly.
    let diff = compare_rules(&git_rules, &docker_rules, DiffOptions::default())
        .expect("diff whitespace rules");
    assert_eq!(diff.verdict, Verdict::NotEquivalent);
    assert_eq!(diff.relation, SetRelation::Incomparable);
    assert_eq!(
        diff.only_left_witnesses.first().map(|w| w.path.as_str()),
        Some(" a")
    );
    assert_eq!(
        diff.only_right_witnesses.first().map(|w| w.path.as_str()),
        Some("a")
    );

    // 3. CLI explain preserves `" a"` without trimming.
    let tmp = TempDir::new("ws_cli");
    let rule_file = tmp.write_text(".gitignore", " a\nfoo\\ \n");
    let cli_out = run_cli(&["explain", &p(&rule_file), " a", "--json"]);
    assert_eq!(cli_out.status.code(), Some(0));
    let doc = parse_json(&cli_out);
    assert_eq!(doc["path"], " a");
    assert_eq!(doc["excluded"], true);

    // 4. Lint on whitespace-sensitive rules stays clean and does not misfire.
    let lint = lint_rules(
        &git_rules,
        LintOptions {
            max_states: DEFAULT_MAX_STATES,
        },
    )
    .expect("lint whitespace rules");
    assert!(
        lint.is_clean(),
        "expected clean lint, got {:?}",
        lint.issues
    );
}

#[test]
fn linter_combines_all_five_issue_kinds_in_deterministic_source_order() {
    let input = concat!(
        "dist/\n",               // line 1: live dir exclusion
        "!dist/manifest.json\n", // line 2: DeadNegationPruned
        "!never.tmp\n",          // line 3: DeadNegationNoEffect
        "*.log\n",               // line 4: live exclusion
        "app.log\n",             // line 5: RedundantRule
        "temp.bak\n",            // line 6: OverriddenRule
        "!temp.bak\n",           // line 7: live negation overriding line 6
        "bad_space   \n",        // line 8: SyntaxWarning
    );
    let rules = RuleSet::parse(input, Dialect::GitIgnore, ParseOptions::default())
        .expect("parse multi-issue");
    let report = lint_rules(&rules, LintOptions::default()).expect("lint multi-issue");

    let actual: Vec<(usize, IssueKind)> = report
        .issues
        .iter()
        .map(|issue| (issue.line, issue.kind))
        .collect();
    assert_eq!(
        actual,
        vec![
            (2, IssueKind::DeadNegationPruned),
            (3, IssueKind::DeadNegationNoEffect),
            (5, IssueKind::RedundantRule),
            (6, IssueKind::OverriddenRule),
            (8, IssueKind::SyntaxWarning),
        ]
    );
}
