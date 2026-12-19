use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

use pathproof::{Dialect, ParseOptions, RuleSet, is_excluded};

static COUNTER: AtomicUsize = AtomicUsize::new(0);

/// RAII temporary directory inside `std::env::temp_dir()` cleaned up on drop.
struct TempDir(PathBuf);

impl TempDir {
    fn new(prefix: &str) -> Self {
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("pathproof_{prefix}_{}_{}", std::process::id(), id));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("failed to create temp test dir");
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn git_available() -> bool {
    Command::new("git")
        .arg("--version")
        .output()
        .is_ok_and(|out| out.status.success())
}

/// Runs real `git check-ignore` on a single regular file `rel_path` in an isolated temp repo.
fn git_check_ignore(gitignore_content: &str, rel_path: &str) -> bool {
    let temp = TempDir::new("git_oracle");
    let root = temp.path();

    let init = Command::new("git")
        .args(["init", "-q"])
        .current_dir(root)
        .output()
        .expect("git init failed to execute");
    assert!(init.status.success(), "git init failed");

    let empty_global = root.join(".empty_global_ignore");
    fs::write(&empty_global, "").expect("failed to write empty global ignore");
    fs::write(root.join(".gitignore"), gitignore_content).expect("failed to write .gitignore");

    // Materialize the regular file on disk so Git knows exact file vs directory types.
    let target = root.join(rel_path);
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent).expect("failed to create parent dirs");
    }
    fs::write(&target, b"").expect("failed to create test file");

    let output = Command::new("git")
        .arg("-c")
        .arg(format!("core.excludesfile={}", empty_global.display()))
        .args(["check-ignore", "-q", "--", rel_path])
        .current_dir(root)
        .output()
        .expect("git check-ignore failed to execute");

    match output.status.code() {
        Some(0) => true,
        Some(1) => false,
        other => panic!(
            "unexpected git check-ignore exit code {other:?} for path '{rel_path}': {}",
            String::from_utf8_lossy(&output.stderr)
        ),
    }
}

#[test]
fn reference_matches_real_git_check_ignore_across_tricky_cases() {
    if !git_available() {
        return;
    }

    let cases: &[(&str, &str, &str)] = &[
        // 1-2: Dead negation inside pruned directory
        ("pruned_dir_dead_negation", "dist/\n!dist/a\n", "dist/a"),
        ("pruned_dir_file_same_name", "dist/\n!dist/a\n", "dist"),
        // 3-4: Un-ignoring directory then re-including file
        ("unignore_dir_then_file_ok", "*\n!dir/\n!dir/a\n", "dir/a"),
        (
            "unignore_dir_other_still_ignored",
            "*\n!dir/\n!dir/a\n",
            "dir/b",
        ),
        // 5-6: Re-including directory directly
        ("dir_then_negated_dir", "dir/\n!dir/\n", "dir/a"),
        ("grandparent_still_pruned", "a/\n!a/b/\n!a/b/c\n", "a/b/c"),
        // 7-8: dir/** prunes dir/a but NOT dir itself
        (
            "globstar_tail_prunes_subdir",
            "dir/**\n!dir/a/b\n",
            "dir/a/b",
        ),
        (
            "globstar_tail_allows_direct_neg",
            "dir/**\n!dir/x\n",
            "dir/x",
        ),
        // 9-12: Anchored vs unanchored
        ("unanchored_dot_env_nested", ".env\n", "a/b/.env"),
        ("anchored_dot_env_root", "/.env\n", ".env"),
        ("anchored_dot_env_nested", "/.env\n", "a/.env"),
        (
            "internal_slash_anchors",
            "src/foo.rs\n",
            "nested/src/foo.rs",
        ),
        // 13-14: Unanchored vs anchored dir_only
        ("unanchored_dir_nested", "build/\n", "sub/build/out.o"),
        ("anchored_dir_nested", "/build/\n", "sub/build/out.o"),
        // 15-18: Globstar variants
        ("leading_globstar_root", "**/foo.txt\n", "foo.txt"),
        ("leading_globstar_deep", "**/foo.txt\n", "a/b/foo.txt"),
        ("middle_globstar_zero_dirs", "src/**/mod.rs\n", "src/mod.rs"),
        (
            "middle_globstar_two_dirs",
            "src/**/mod.rs\n",
            "src/x/y/mod.rs",
        ),
        // 19-20: Wildcards and character classes
        ("negated_char_class_match", "[!a-z].log\n", "5.log"),
        ("negated_char_class_no_match", "[!a-z].log\n", "m.log"),
        // 21-22: Escapes and trailing spaces
        ("escaped_hash_and_bang", "\\#note\n\\!keep\n", "#note"),
        ("escaped_bang_literal", "\\#note\n\\!keep\n", "!keep"),
        ("escaped_trailing_space", "foo\\ \n", "foo "),
        ("stripped_trailing_space", "bar  \n", "bar"),
        // 23-24: Non-dir_only matches both file and subtree; CRLF + comments
        (
            "non_dir_only_prunes_subtree",
            "cache\n!cache/item\n",
            "cache/item",
        ),
        (
            "crlf_and_comments",
            "# ignore logs\r\n*.log\r\n!keep.log\r\n",
            "keep.log",
        ),
    ];

    for &(name, rules_src, path) in cases {
        let rules = RuleSet::parse(rules_src, Dialect::GitIgnore, ParseOptions::default())
            .expect("rule parse failed");
        let ours = is_excluded(&rules, path);
        let git = git_check_ignore(rules_src, path);
        assert_eq!(
            ours, git,
            "mismatch on case '{name}' for path '{path}' with rules:\n{rules_src}"
        );
    }
}
