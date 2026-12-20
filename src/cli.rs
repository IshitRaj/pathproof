use std::fmt::Write as _;
use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command as ProcessCommand, ExitCode, Stdio};

use clap::{Args, Parser, Subcommand, ValueEnum};
use serde::Serialize;

use crate::analysis::{
    DEFAULT_WITNESS_LIMIT, DiffOptions, DiffReport, ExplainReport, IssueKind, LintOptions,
    LintReport, SetRelation, Severity, StepEffect, WitnessDetail, compare_rules, explain_path,
    lint_rules,
};
use crate::dialect::Dialect;
use crate::error::{PathProofError, Result};
use crate::pattern::{ParseOptions, RuleSet};
use crate::ui::{DEFAULT_PORT, InitialWorkspace, ServerConfig, WorkbenchServer};
use crate::{DEFAULT_MAX_STATES, VERSION};

/// Top-level command-line interface for `pathproof`.
#[derive(Debug, Parser)]
#[command(
    name = "pathproof",
    version = VERSION,
    about = "Formal equivalence prover, dead-rule linter, and path tracer for ignore & glob rules"
)]
pub struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Prove whether two rule files are equivalent across all valid relative paths.
    Diff(DiffArgs),
    /// Detect dead negations, redundant rules, overridden rules, and syntax hazards.
    Lint(LintArgs),
    /// Explain step-by-step why a specific relative path is included or excluded.
    Explain(ExplainArgs),
    /// Launch the local loopback HTTP workbench API server.
    #[command(visible_alias = "serve")]
    Ui(UiArgs),
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum CliDialect {
    #[value(name = "gitignore")]
    GitIgnore,
    #[value(name = "dockerignore")]
    DockerIgnore,
    #[value(name = "glob")]
    Glob,
}

impl From<CliDialect> for Dialect {
    fn from(value: CliDialect) -> Self {
        match value {
            CliDialect::GitIgnore => Self::GitIgnore,
            CliDialect::DockerIgnore => Self::DockerIgnore,
            CliDialect::Glob => Self::Glob,
        }
    }
}

#[derive(Debug, Args)]
struct DiffArgs {
    /// Left rule file path, or '-' to read from stdin.
    left: PathBuf,
    /// Right rule file path, or '-' to read from stdin.
    right: PathBuf,
    /// Dialect override for the left rule file.
    #[arg(long, value_enum, ignore_case = true)]
    left_dialect: Option<CliDialect>,
    /// Dialect override for the right rule file.
    #[arg(long, value_enum, ignore_case = true)]
    right_dialect: Option<CliDialect>,
    /// Dialect override for both rule files unless overridden individually.
    #[arg(long, value_enum, ignore_case = true)]
    dialect: Option<CliDialect>,
    /// Maximum number of shortest distinguishing witnesses to show per direction.
    #[arg(long, default_value_t = DEFAULT_WITNESS_LIMIT)]
    limit: usize,
    /// Maximum DFA state budget before aborting as inconclusive (exit code 3).
    #[arg(long, default_value_t = DEFAULT_MAX_STATES)]
    max_states: usize,
    /// Fail with a parse error (exit code 2) on syntax hazards instead of warning.
    #[arg(long)]
    strict: bool,
    /// Emit structured JSON output on stdout.
    #[arg(long)]
    json: bool,
}

#[derive(Debug, Args)]
struct LintArgs {
    /// Rule file path, or '-' to read from stdin.
    file: PathBuf,
    /// Dialect override instead of filename auto-detection.
    #[arg(long, value_enum, ignore_case = true)]
    dialect: Option<CliDialect>,
    /// Maximum DFA state budget before aborting as inconclusive (exit code 3).
    #[arg(long, default_value_t = DEFAULT_MAX_STATES)]
    max_states: usize,
    /// Fail with a parse error (exit code 2) on syntax hazards instead of warning.
    #[arg(long)]
    strict: bool,
    /// Emit structured JSON output on stdout.
    #[arg(long)]
    json: bool,
}

#[derive(Debug, Args)]
struct ExplainArgs {
    /// Rule file path, or '-' to read from stdin.
    file: PathBuf,
    /// Normalized relative POSIX file path to evaluate.
    path: String,
    /// Dialect override instead of filename auto-detection.
    #[arg(long, value_enum, ignore_case = true)]
    dialect: Option<CliDialect>,
    /// Fail with a parse error (exit code 2) on syntax hazards instead of warning.
    #[arg(long)]
    strict: bool,
    /// Emit structured JSON output on stdout.
    #[arg(long)]
    json: bool,
}

#[derive(Debug, Args)]
struct UiArgs {
    /// Optional initial left rule file.
    left: Option<PathBuf>,
    /// Optional initial right rule file.
    right: Option<PathBuf>,
    /// Dialect override for the initial left rule file.
    #[arg(long, value_enum, ignore_case = true)]
    left_dialect: Option<CliDialect>,
    /// Dialect override for the initial right rule file.
    #[arg(long, value_enum, ignore_case = true)]
    right_dialect: Option<CliDialect>,
    /// Local loopback port to bind on 127.0.0.1 (0 picks an ephemeral port).
    #[arg(long, default_value_t = DEFAULT_PORT)]
    port: u16,
    /// Do not automatically open a browser window.
    #[arg(long)]
    no_open: bool,
}

/// Entry point invoked by `src/main.rs`.
#[must_use]
pub fn run() -> ExitCode {
    let cli = match Cli::try_parse() {
        Ok(cli) => cli,
        Err(err) => {
            let _ = err.print();
            let code = u8::try_from(err.exit_code()).unwrap_or(2);
            return ExitCode::from(code);
        }
    };

    match execute(cli.command) {
        Ok(code) => ExitCode::from(code),
        Err(err) => {
            let _ = writeln!(io::stderr().lock(), "error: {err}");
            ExitCode::from(err.exit_code())
        }
    }
}

fn execute(command: Command) -> Result<u8> {
    match command {
        Command::Diff(args) => run_diff(args),
        Command::Lint(args) => run_lint(args),
        Command::Explain(args) => run_explain(args),
        Command::Ui(args) => run_ui(args),
    }
}

fn run_diff(args: DiffArgs) -> Result<u8> {
    if is_stdin(&args.left) && is_stdin(&args.right) {
        return Err(PathProofError::InvalidInput(
            "cannot read both LEFT and RIGHT from stdin ('-')".into(),
        ));
    }

    let left_dialect = resolve_dialect(&args.left, args.left_dialect.or(args.dialect));
    let right_dialect = resolve_dialect(&args.right, args.right_dialect.or(args.dialect));

    let parse_opts = ParseOptions {
        strict: args.strict,
    };
    let left_text = read_input(&args.left)?;
    let right_text = read_input(&args.right)?;

    let left_rules = RuleSet::parse(&left_text, left_dialect, parse_opts)?;
    let right_rules = RuleSet::parse(&right_text, right_dialect, parse_opts)?;

    let left_label = display_source(&args.left);
    let right_label = display_source(&args.right);

    if !args.json {
        emit_warnings(&left_label, &left_rules);
        emit_warnings(&right_label, &right_rules);
    }

    let diff_opts = DiffOptions {
        witness_limit: args.limit,
        max_states: args.max_states,
    };
    let report = compare_rules(&left_rules, &right_rules, diff_opts)?;

    let output = if args.json {
        to_pretty_json(&report)?
    } else {
        format_diff_human(&report, &left_label, &right_label, args.limit)
    };
    write_stdout(&output)?;

    Ok(if report.is_equivalent() { 0 } else { 1 })
}

fn run_lint(args: LintArgs) -> Result<u8> {
    let dialect = resolve_dialect(&args.file, args.dialect);
    let parse_opts = ParseOptions {
        strict: args.strict,
    };
    let text = read_input(&args.file)?;
    let rules = RuleSet::parse(&text, dialect, parse_opts)?;

    let lint_opts = LintOptions {
        max_states: args.max_states,
    };
    let report = lint_rules(&rules, lint_opts)?;
    let source_label = display_source(&args.file);

    let output = if args.json {
        to_pretty_json(&report)?
    } else {
        format_lint_human(&report, &source_label)
    };
    write_stdout(&output)?;

    Ok(if report.is_clean() { 0 } else { 1 })
}

fn run_explain(args: ExplainArgs) -> Result<u8> {
    let dialect = resolve_dialect(&args.file, args.dialect);
    let parse_opts = ParseOptions {
        strict: args.strict,
    };
    let text = read_input(&args.file)?;
    let rules = RuleSet::parse(&text, dialect, parse_opts)?;
    let source_label = display_source(&args.file);

    if !args.json {
        emit_warnings(&source_label, &rules);
    }

    let report = explain_path(&rules, &args.path)?;

    let output = if args.json {
        to_pretty_json(&report)?
    } else {
        format_explain_human(&report, &source_label)
    };
    write_stdout(&output)?;

    Ok(0)
}

fn run_ui(args: UiArgs) -> Result<u8> {
    let initial = load_initial_workspace(&args)?;
    let server = WorkbenchServer::bind(ServerConfig {
        port: args.port,
        allow_ephemeral_fallback: true,
        initial,
    })?;

    let url = server.url();
    {
        let mut stdout = io::stdout().lock();
        writeln!(stdout, "pathproof local workbench listening on {url}")?;
        stdout.flush()?;
    }

    if !args.no_open {
        open_in_browser(&url);
    }

    server.serve();
    Ok(0)
}

fn load_initial_workspace(args: &UiArgs) -> Result<Option<InitialWorkspace>> {
    if args.left.is_none() && args.right.is_none() {
        return Ok(None);
    }

    if let (Some(left), Some(right)) = (&args.left, &args.right) {
        if is_stdin(left) && is_stdin(right) {
            return Err(PathProofError::InvalidInput(
                "cannot read both LEFT and RIGHT from stdin ('-')".into(),
            ));
        }
    }

    let (left, left_dialect, left_label) = match &args.left {
        Some(path) => (
            read_input(path)?,
            resolve_dialect(path, args.left_dialect),
            Some(display_source(path)),
        ),
        None => (
            String::new(),
            args.left_dialect
                .map(Dialect::from)
                .unwrap_or(Dialect::GitIgnore),
            None,
        ),
    };

    let (right, right_dialect, right_label) = match &args.right {
        Some(path) => (
            read_input(path)?,
            resolve_dialect(path, args.right_dialect),
            Some(display_source(path)),
        ),
        None => (
            String::new(),
            args.right_dialect
                .map(Dialect::from)
                .unwrap_or(Dialect::DockerIgnore),
            None,
        ),
    };

    Ok(Some(InitialWorkspace {
        left,
        right,
        left_dialect,
        right_dialect,
        left_label,
        right_label,
    }))
}

fn open_in_browser(url: &str) {
    let mut cmd = if cfg!(target_os = "macos") {
        let mut c = ProcessCommand::new("open");
        c.arg(url);
        c
    } else if cfg!(target_os = "windows") {
        let mut c = ProcessCommand::new("cmd");
        c.args(["/C", "start", "", url]);
        c
    } else {
        let mut c = ProcessCommand::new("xdg-open");
        c.arg(url);
        c
    };

    let _ = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
}

fn resolve_dialect(path: &Path, explicit: Option<CliDialect>) -> Dialect {
    explicit
        .map(Dialect::from)
        .unwrap_or_else(|| Dialect::detect_from_path(path))
}

fn is_stdin(path: &Path) -> bool {
    path == Path::new("-")
}

fn display_source(path: &Path) -> String {
    if is_stdin(path) {
        "<stdin>".to_owned()
    } else {
        path.display().to_string()
    }
}

fn read_input(path: &Path) -> Result<String> {
    if is_stdin(path) {
        let mut bytes = Vec::new();
        io::stdin().read_to_end(&mut bytes)?;
        let text =
            std::str::from_utf8(&bytes).map_err(|err| PathProofError::invalid_utf8(None, err))?;
        return Ok(text.to_owned());
    }

    let bytes = fs::read(path).map_err(|err| PathProofError::io(path, err))?;
    let text = std::str::from_utf8(&bytes)
        .map_err(|err| PathProofError::invalid_utf8(Some(path.to_path_buf()), err))?;
    Ok(text.to_owned())
}

fn emit_warnings(label: &str, rules: &RuleSet) {
    if rules.warnings.is_empty() {
        return;
    }
    let mut stderr = io::stderr().lock();
    for warning in &rules.warnings {
        let _ = writeln!(stderr, "warning ({label}): {warning}");
    }
}

fn to_pretty_json<T: Serialize>(value: &T) -> Result<String> {
    serde_json::to_string_pretty(value).map_err(|err| {
        PathProofError::InternalInvariant(format!("JSON serialization failed: {err}"))
    })
}

fn write_stdout(content: &str) -> Result<()> {
    let mut stdout = io::stdout().lock();
    writeln!(stdout, "{content}")?;
    Ok(())
}

fn format_diff_human(
    report: &DiffReport,
    left_label: &str,
    right_label: &str,
    limit: usize,
) -> String {
    let mut out = String::new();

    if report.is_equivalent() {
        let _ = writeln!(out, "PROVEN EQUIVALENT (E_left == E_right)");
    } else {
        let _ = writeln!(out, "NOT EQUIVALENT ({})", relation_label(report.relation));
    }

    let _ = writeln!(out, "Left:  {left_label} ({})", report.left_dialect);
    let _ = writeln!(out, "Right: {right_label} ({})", report.right_dialect);

    let has_only_left = matches!(
        report.relation,
        SetRelation::RightSubsetOfLeft | SetRelation::Incomparable
    );
    if has_only_left {
        let _ = writeln!(out);
        let _ = writeln!(
            out,
            "Excluded by left, INCLUDED by right (E_left \\ E_right):"
        );
        write_witness_section(&mut out, &report.only_left_witnesses, limit);
    }

    let has_only_right = matches!(
        report.relation,
        SetRelation::LeftSubsetOfRight | SetRelation::Incomparable
    );
    if has_only_right {
        let _ = writeln!(out);
        let _ = writeln!(
            out,
            "Excluded by right, INCLUDED by left (E_right \\ E_left):"
        );
        write_witness_section(&mut out, &report.only_right_witnesses, limit);
    }

    let _ = writeln!(out);
    let _ = write!(
        out,
        "Stats: alphabet={} classes, left={} states, right={} states, diff=({}, {}) states, {}ms",
        report.stats.alphabet_classes,
        report.stats.left_states,
        report.stats.right_states,
        report.stats.only_left_states,
        report.stats.only_right_states,
        report.stats.elapsed_ms,
    );

    out
}

fn write_witness_section(out: &mut String, witnesses: &[WitnessDetail], limit: usize) {
    if witnesses.is_empty() {
        if limit == 0 {
            let _ = writeln!(
                out,
                "  (non-empty; witness enumeration disabled by --limit 0)"
            );
        }
        return;
    }

    for witness in witnesses {
        let _ = writeln!(out, "  - {}", witness.path);
        let _ = writeln!(out, "      left:  {}", summarize_trace(&witness.left_trace));
        let _ = writeln!(
            out,
            "      right: {}",
            summarize_trace(&witness.right_trace)
        );
    }
}

fn summarize_trace(trace: &ExplainReport) -> String {
    let verdict = if trace.excluded {
        "excluded"
    } else {
        "included"
    };

    if let Some(pruned) = &trace.pruned_ancestor {
        return format!(
            "{verdict} (pruned ancestor '{}' via line {}: {})",
            pruned.dir, pruned.rule.line, pruned.rule.raw
        );
    }

    if let Some(rule) = &trace.decisive_rule {
        format!("{verdict} (line {}: {})", rule.line, rule.raw)
    } else {
        format!("{verdict} (no matching rule)")
    }
}

fn format_lint_human(report: &LintReport, source_label: &str) -> String {
    let mut out = String::new();

    if report.is_clean() {
        let _ = writeln!(out, "CLEAN: {source_label} ({}) — 0 issues", report.dialect);
    } else {
        let count = report.issues.len();
        let noun = if count == 1 { "issue" } else { "issues" };
        let _ = writeln!(
            out,
            "ISSUES FOUND: {source_label} ({}) — {count} {noun}",
            report.dialect
        );

        for issue in &report.issues {
            let _ = writeln!(
                out,
                "  line {} [{}][{}]: {}",
                issue.line,
                severity_label(issue.severity),
                issue_kind_label(issue.kind),
                issue.message
            );
            if !issue.raw.is_empty() {
                let _ = writeln!(out, "    rule:    {}", issue.raw);
            }
            if let Some(witness) = &issue.witness {
                let _ = writeln!(out, "    witness: {witness}");
            }
        }
    }

    let _ = write!(
        out,
        "Stats: {} rules, alphabet={} classes, final={} states, {}ms",
        report.stats.rule_count,
        report.stats.alphabet_classes,
        report.stats.final_states,
        report.stats.elapsed_ms,
    );

    out
}

fn format_explain_human(report: &ExplainReport, source_label: &str) -> String {
    let mut out = String::new();
    let verdict = if report.excluded {
        "EXCLUDED"
    } else {
        "INCLUDED"
    };

    let _ = writeln!(out, "Path:    {}", report.path);
    let _ = writeln!(out, "Source:  {source_label} ({})", report.dialect);
    let _ = writeln!(out, "Verdict: {verdict}");

    if let Some(rule) = &report.decisive_rule {
        let _ = writeln!(out, "Decisive rule: line {}: {}", rule.line, rule.raw);
    } else {
        let _ = writeln!(out, "Decisive rule: none (no matching rule)");
    }

    if let Some(pruned) = &report.pruned_ancestor {
        let _ = writeln!(
            out,
            "Pruned ancestor: '{}' (line {}: {})",
            pruned.dir, pruned.rule.line, pruned.rule.raw
        );
    }

    if report.steps.is_empty() {
        let _ = write!(out, "Trace: (no matching rules)");
    } else {
        let _ = writeln!(out, "Trace:");
        for (idx, step) in report.steps.iter().enumerate() {
            let line = format!(
                "  line {} [{}] '{}' -> {}",
                step.line,
                step_effect_label(step.effect),
                step.raw,
                step.note
            );
            if idx + 1 == report.steps.len() {
                let _ = write!(out, "{line}");
            } else {
                let _ = writeln!(out, "{line}");
            }
        }
    }

    out
}

const fn relation_label(relation: SetRelation) -> &'static str {
    match relation {
        SetRelation::Equivalent => "E_left == E_right",
        SetRelation::LeftSubsetOfRight => "E_left ⊂ E_right (right excludes strictly more)",
        SetRelation::RightSubsetOfLeft => "E_right ⊂ E_left (left excludes strictly more)",
        SetRelation::Incomparable => "incomparable (both sides exclude unique paths)",
    }
}

const fn severity_label(severity: Severity) -> &'static str {
    match severity {
        Severity::Error => "error",
        Severity::Warning => "warning",
    }
}

const fn issue_kind_label(kind: IssueKind) -> &'static str {
    match kind {
        IssueKind::DeadNegationPruned => "dead_negation_pruned",
        IssueKind::DeadNegationNoEffect => "dead_negation_no_effect",
        IssueKind::RedundantRule => "redundant_rule",
        IssueKind::OverriddenRule => "overridden_rule",
        IssueKind::SyntaxWarning => "syntax_warning",
    }
}

const fn step_effect_label(effect: StepEffect) -> &'static str {
    match effect {
        StepEffect::Exclude => "exclude",
        StepEffect::Include => "include",
        StepEffect::PruneAncestor => "prune_ancestor",
        StepEffect::SkippedPrunedAncestor => "skipped_pruned",
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use clap::Parser;

    use super::{Cli, CliDialect, Command, resolve_dialect};
    use crate::dialect::Dialect;

    #[test]
    fn resolves_explicit_dialect_override_over_auto_detection() {
        assert_eq!(
            resolve_dialect(Path::new(".gitignore"), None),
            Dialect::GitIgnore
        );
        assert_eq!(
            resolve_dialect(Path::new(".gitignore"), Some(CliDialect::DockerIgnore)),
            Dialect::DockerIgnore
        );
        assert_eq!(resolve_dialect(Path::new("-"), None), Dialect::Glob);
        assert_eq!(
            resolve_dialect(Path::new("-"), Some(CliDialect::GitIgnore)),
            Dialect::GitIgnore
        );
    }

    #[test]
    fn parses_all_subcommands_and_documented_flags() {
        let diff = Cli::try_parse_from([
            "pathproof",
            "diff",
            "a.gitignore",
            "b.dockerignore",
            "--left-dialect",
            "gitignore",
            "--right-dialect",
            "dockerignore",
            "--limit",
            "3",
            "--max-states",
            "5000",
            "--strict",
            "--json",
        ]);
        assert!(matches!(
            diff,
            Ok(Cli {
                command: Command::Diff(_)
            })
        ));

        let lint = Cli::try_parse_from([
            "pathproof",
            "lint",
            ".gitignore",
            "--dialect",
            "gitignore",
            "--max-states",
            "500",
            "--strict",
            "--json",
        ]);
        assert!(matches!(
            lint,
            Ok(Cli {
                command: Command::Lint(_)
            })
        ));

        let explain = Cli::try_parse_from([
            "pathproof",
            "explain",
            ".gitignore",
            "dist/manifest.json",
            "--dialect",
            "dockerignore",
            "--strict",
            "--json",
        ]);
        assert!(matches!(
            explain,
            Ok(Cli {
                command: Command::Explain(_)
            })
        ));

        let ui = Cli::try_parse_from([
            "pathproof",
            "ui",
            ".gitignore",
            ".dockerignore",
            "--left-dialect",
            "gitignore",
            "--right-dialect",
            "dockerignore",
            "--port",
            "8080",
            "--no-open",
        ]);
        assert!(matches!(
            ui,
            Ok(Cli {
                command: Command::Ui(_)
            })
        ));

        let serve_alias = Cli::try_parse_from(["pathproof", "serve", "--port", "0", "--no-open"]);
        assert!(matches!(
            serve_alias,
            Ok(Cli {
                command: Command::Ui(_)
            })
        ));
    }
}
