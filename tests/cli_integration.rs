use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};

use serde_json::Value;

fn bin_path() -> &'static str {
    env!("CARGO_BIN_EXE_pathproof")
}

fn example(rel: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("examples")
        .join(rel)
}

fn run_cli(args: &[&str]) -> Output {
    Command::new(bin_path())
        .args(args)
        .output()
        .expect("failed to spawn pathproof binary")
}

fn run_cli_with_stdin(args: &[&str], stdin_bytes: &[u8]) -> Output {
    let mut child = Command::new(bin_path())
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("failed to spawn pathproof binary");

    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(stdin_bytes)
            .expect("failed to write stdin to child");
    }

    child
        .wait_with_output()
        .expect("failed to wait on pathproof binary")
}

fn parse_json(output: &Output) -> Value {
    let stdout = String::from_utf8_lossy(&output.stdout);
    serde_json::from_str(&stdout).unwrap_or_else(|err| {
        panic!(
            "stdout was not valid JSON: {err}\nstdout:\n{stdout}\nstderr:\n{}",
            String::from_utf8_lossy(&output.stderr)
        )
    })
}

#[test]
fn docker_leak_example_detects_nested_env_secret_leak() {
    let left = example("docker-leak/.gitignore");
    let right = example("docker-leak/.dockerignore");
    let left_s = left.to_string_lossy();
    let right_s = right.to_string_lossy();

    // JSON diff output
    let json_out = run_cli(&["diff", &left_s, &right_s, "--json"]);
    assert_eq!(json_out.status.code(), Some(1));
    assert!(json_out.stderr.is_empty());

    let doc = parse_json(&json_out);
    assert_eq!(doc["left_dialect"], "gitignore");
    assert_eq!(doc["right_dialect"], "dockerignore");
    assert_eq!(doc["verdict"], "not_equivalent");
    assert_eq!(doc["relation"], "right_subset_of_left");
    assert_eq!(doc["only_left_witnesses"][0]["path"], "a/.env");
    assert_eq!(
        doc["only_left_witnesses"][0]["left_trace"]["excluded"],
        true
    );
    assert_eq!(
        doc["only_left_witnesses"][0]["right_trace"]["excluded"],
        false
    );
    assert_eq!(
        doc["only_right_witnesses"].as_array().map(Vec::len),
        Some(0)
    );

    // Human-readable diff output
    let human_out = run_cli(&["diff", &left_s, &right_s, "--limit", "1"]);
    assert_eq!(human_out.status.code(), Some(1));
    let stdout = String::from_utf8_lossy(&human_out.stdout);
    assert!(stdout.contains("NOT EQUIVALENT"));
    assert!(stdout.contains("a/.env"));

    // Witness limit 0 still reports non-equivalence with exit code 1.
    let zero_limit = run_cli(&["diff", &left_s, &right_s, "--limit", "0", "--json"]);
    assert_eq!(zero_limit.status.code(), Some(1));
    let zero_doc = parse_json(&zero_limit);
    assert_eq!(zero_doc["verdict"], "not_equivalent");
    assert_eq!(
        zero_doc["only_left_witnesses"].as_array().map(Vec::len),
        Some(0)
    );
}

#[test]
fn dead_negation_example_lint_diff_and_explain_match_git_vs_docker_semantics() {
    let git = example("dead-negation/.gitignore");
    let docker = example("dead-negation/.dockerignore");
    let git_s = git.to_string_lossy();
    let docker_s = docker.to_string_lossy();

    // Lint .gitignore catches DeadNegationPruned at line 3 with witness dist/manifest.json.
    let git_lint = run_cli(&["lint", &git_s, "--json"]);
    assert_eq!(git_lint.status.code(), Some(1));
    let git_lint_doc = parse_json(&git_lint);
    assert_eq!(git_lint_doc["dialect"], "gitignore");
    assert_eq!(git_lint_doc["issues"].as_array().map(Vec::len), Some(1));
    assert_eq!(git_lint_doc["issues"][0]["line"], 3);
    assert_eq!(git_lint_doc["issues"][0]["kind"], "dead_negation_pruned");
    assert_eq!(git_lint_doc["issues"][0]["severity"], "error");
    assert_eq!(git_lint_doc["issues"][0]["witness"], "dist/manifest.json");

    // Human-readable lint output includes the issue kind and witness.
    let git_lint_human = run_cli(&["lint", &git_s]);
    assert_eq!(git_lint_human.status.code(), Some(1));
    let lint_stdout = String::from_utf8_lossy(&git_lint_human.stdout);
    assert!(lint_stdout.contains("dead_negation_pruned"));
    assert!(lint_stdout.contains("dist/manifest.json"));

    // Lint .dockerignore is clean (exit code 0).
    let docker_lint = run_cli(&["lint", &docker_s, "--json"]);
    assert_eq!(docker_lint.status.code(), Some(0));
    let docker_lint_doc = parse_json(&docker_lint);
    assert_eq!(docker_lint_doc["dialect"], "dockerignore");
    assert_eq!(docker_lint_doc["issues"].as_array().map(Vec::len), Some(0));

    // Explicit --dialect overrides filename auto-detection.
    let override_lint = run_cli(&["lint", &git_s, "--dialect", "dockerignore", "--json"]);
    assert_eq!(override_lint.status.code(), Some(0));
    let override_doc = parse_json(&override_lint);
    assert_eq!(override_doc["dialect"], "dockerignore");
    assert_eq!(override_doc["issues"].as_array().map(Vec::len), Some(0));

    // Cross-dialect diff proves Git and Docker disagree.
    let diff_out = run_cli(&["diff", &git_s, &docker_s, "--json"]);
    assert_eq!(diff_out.status.code(), Some(1));
    let diff_doc = parse_json(&diff_out);
    assert_eq!(diff_doc["verdict"], "not_equivalent");
    assert_eq!(diff_doc["relation"], "right_subset_of_left");

    // Explain dist/manifest.json under both dialects.
    let git_explain = run_cli(&["explain", &git_s, "dist/manifest.json", "--json"]);
    assert_eq!(git_explain.status.code(), Some(0));
    let git_explain_doc = parse_json(&git_explain);
    assert_eq!(git_explain_doc["excluded"], true);
    assert_eq!(git_explain_doc["pruned_ancestor"]["dir"], "dist");

    let docker_explain = run_cli(&["explain", &docker_s, "dist/manifest.json", "--json"]);
    assert_eq!(docker_explain.status.code(), Some(0));
    let docker_explain_doc = parse_json(&docker_explain);
    assert_eq!(docker_explain_doc["excluded"], false);
    assert!(docker_explain_doc["pruned_ancestor"].is_null());
}

#[test]
fn glob_refactor_example_catches_src_mod_rs_and_explains_both_sides() {
    let old_rules = example("glob-refactor/old.rules");
    let new_rules = example("glob-refactor/new.rules");
    let old_s = old_rules.to_string_lossy();
    let new_s = new_rules.to_string_lossy();

    let diff_out = run_cli(&["diff", &old_s, &new_s, "--json"]);
    assert_eq!(diff_out.status.code(), Some(1));
    let doc = parse_json(&diff_out);
    assert_eq!(doc["left_dialect"], "glob");
    assert_eq!(doc["right_dialect"], "glob");
    assert_eq!(doc["verdict"], "not_equivalent");
    assert_eq!(doc["relation"], "left_subset_of_right");
    assert_eq!(doc["only_left_witnesses"].as_array().map(Vec::len), Some(0));
    assert_eq!(doc["only_right_witnesses"][0]["path"], "src/mod.rs");

    let old_explain = run_cli(&["explain", &old_s, "src/mod.rs"]);
    assert_eq!(old_explain.status.code(), Some(0));
    assert!(String::from_utf8_lossy(&old_explain.stdout).contains("Verdict: INCLUDED"));

    let new_explain = run_cli(&["explain", &new_s, "src/mod.rs"]);
    assert_eq!(new_explain.status.code(), Some(0));
    assert!(String::from_utf8_lossy(&new_explain.stdout).contains("Verdict: EXCLUDED"));
}

#[test]
fn diff_proven_equivalent_exits_zero_and_supports_stdin() {
    let git = example("docker-leak/.gitignore");
    let git_s = git.to_string_lossy();

    // Equivalent gitignore written with explicit `**/` prefixes via stdin.
    let equivalent_stdin = b"**/.env\n**/node_modules/\n";
    let out = run_cli_with_stdin(
        &[
            "diff",
            &git_s,
            "-",
            "--right-dialect",
            "gitignore",
            "--json",
        ],
        equivalent_stdin,
    );
    assert_eq!(out.status.code(), Some(0));
    let doc = parse_json(&out);
    assert_eq!(doc["verdict"], "equivalent");
    assert_eq!(doc["relation"], "equivalent");

    // Human output confirms equivalence.
    let human = run_cli_with_stdin(
        &["diff", &git_s, "-", "--right-dialect", "gitignore"],
        equivalent_stdin,
    );
    assert_eq!(human.status.code(), Some(0));
    assert!(String::from_utf8_lossy(&human.stdout).contains("PROVEN EQUIVALENT"));

    // Reading both inputs from stdin is rejected with exit code 2.
    let both_stdin = run_cli_with_stdin(&["diff", "-", "-"], b".env\n");
    assert_eq!(both_stdin.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&both_stdin.stderr).contains("stdin"));
}

#[test]
fn strict_mode_fails_parse_with_exit_code_2_while_default_warns() {
    let bad_pattern = b"[unclosed\n";

    // Non-strict lint reports a syntax warning (exit code 1).
    let non_strict = run_cli_with_stdin(
        &["lint", "-", "--dialect", "gitignore", "--json"],
        bad_pattern,
    );
    assert_eq!(non_strict.status.code(), Some(1));
    let doc = parse_json(&non_strict);
    assert_eq!(doc["issues"][0]["kind"], "syntax_warning");

    // Strict lint fails with parse error (exit code 2).
    let strict_lint = run_cli_with_stdin(
        &["lint", "-", "--dialect", "gitignore", "--strict"],
        bad_pattern,
    );
    assert_eq!(strict_lint.status.code(), Some(2));
    assert!(strict_lint.stdout.is_empty());
    assert!(String::from_utf8_lossy(&strict_lint.stderr).contains("parse error"));

    // Strict explain fails with exit code 2.
    let strict_explain = run_cli_with_stdin(
        &["explain", "-", "a.txt", "--dialect", "glob", "--strict"],
        bad_pattern,
    );
    assert_eq!(strict_explain.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&strict_explain.stderr).contains("parse error"));
}

#[test]
fn missing_file_invalid_utf8_and_invalid_cli_usage_exit_code_2() {
    let missing = run_cli(&["lint", "/nonexistent/pathproof/missing.gitignore"]);
    assert_eq!(missing.status.code(), Some(2));
    assert!(missing.stdout.is_empty());
    assert!(!missing.stderr.is_empty());

    let bad_utf8 = run_cli_with_stdin(&["lint", "-", "--dialect", "gitignore"], &[0xFF, 0xFE]);
    assert_eq!(bad_utf8.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&bad_utf8.stderr).contains("UTF-8"));

    let bad_dialect = run_cli(&[
        "lint",
        &example("dead-negation/.gitignore").to_string_lossy(),
        "--dialect",
        "yaml",
    ]);
    assert_eq!(bad_dialect.status.code(), Some(2));

    let bad_flag = run_cli(&["diff", "--unknown-flag"]);
    assert_eq!(bad_flag.status.code(), Some(2));

    let ui_missing = run_cli(&[
        "ui",
        "/nonexistent/pathproof/missing.gitignore",
        "--no-open",
    ]);
    assert_eq!(ui_missing.status.code(), Some(2));
    assert!(!ui_missing.stderr.is_empty());

    let ui_both_stdin = run_cli_with_stdin(&["serve", "-", "-", "--no-open"], b".env\n");
    assert_eq!(ui_both_stdin.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&ui_both_stdin.stderr).contains("stdin"));

    let version = run_cli(&["--version"]);
    assert_eq!(version.status.code(), Some(0));
    assert!(String::from_utf8_lossy(&version.stdout).contains("pathproof"));
}

#[test]
fn tiny_max_states_budget_returns_inconclusive_exit_code_3() {
    let old_rules = example("glob-refactor/old.rules");
    let new_rules = example("glob-refactor/new.rules");
    let old_s = old_rules.to_string_lossy();
    let new_s = new_rules.to_string_lossy();

    let diff_out = run_cli(&["diff", &old_s, &new_s, "--max-states", "2"]);
    assert_eq!(diff_out.status.code(), Some(3));
    assert!(diff_out.stdout.is_empty());
    assert!(String::from_utf8_lossy(&diff_out.stderr).contains("state budget"));

    let lint_out = run_cli(&[
        "lint",
        &example("dead-negation/.gitignore").to_string_lossy(),
        "--max-states",
        "2",
    ]);
    assert_eq!(lint_out.status.code(), Some(3));
    assert!(lint_out.stdout.is_empty());
    assert!(String::from_utf8_lossy(&lint_out.stderr).contains("state budget"));
}
