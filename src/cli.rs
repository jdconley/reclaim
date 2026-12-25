//! The command-line interface: argument parsing, orchestration of detect -> assess -> size, and
//! both human-readable and `--json` output. Argument parsing is hand-rolled rather than using a
//! crate like `clap`; the surface area (three subcommands, a handful of flags) is small enough
//! that this stays simple and keeps the zero-dependency guarantee.

use crate::activity::OpenFiles;
use crate::detectors::{self, Detection};
use crate::json::Value;
use crate::model::{Candidate, Finding, Removal, SkipReason, Verdict};
use crate::parallel::{self, default_threads};
use crate::process;
use crate::safety::{self, RepoContext};
use crate::walk;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::{Command, ExitCode};
use std::time::{Duration, Instant};

/// `println!`, except that a closed stdout (`reclaim scan | head`) is ignored, not a panic.
macro_rules! outln {
    ($($arg:tt)*) => {{
        use std::io::Write;
        let _ = writeln!(std::io::stdout(), $($arg)*);
    }};
}

const USAGE: &str = "\
reclaim: find and safely reclaim disk space from dev-tool caches and AI agent worktree bloat.

USAGE:
    reclaim <COMMAND> [OPTIONS]

COMMANDS:
    scan                 Report what reclaim would clean, without deleting anything
    clean                Same as scan, but deletes safe candidates when --yes is given
    categories           List every built-in detector and what it looks for
    help, --help         Show this message
    --version            Show the version

OPTIONS (scan, clean):
    --category <NAME>    Only run the named detector (repeatable); see `reclaim categories`
    --json                Emit machine-readable JSON instead of a table
    --yes                 (clean only) Actually delete; without this, clean is a dry run
    --threads <N>         Worker threads used to size each candidate (default: available cores)

A candidate is only shown as cleanable if no running process has it open. One found in a git
repository must also be ignored by that repository, which must have no uncommitted changes, and
must not hold files that look like secrets or databases. All of this is checked again right
before deleting. Nothing outside a candidate's own path is ever touched.
";

fn home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME").map(PathBuf::from)
}

struct Options {
    categories: Vec<String>,
    json: bool,
    yes: bool,
    threads: usize,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            categories: Vec::new(),
            json: false,
            yes: false,
            threads: default_threads(),
        }
    }
}

fn parse_options(args: &[String]) -> Result<Options, String> {
    let mut options = Options::default();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--category" => {
                i += 1;
                let value = args.get(i).ok_or("--category requires a value")?;
                options.categories.push(value.clone());
            }
            "--json" => options.json = true,
            "--yes" => options.yes = true,
            "--threads" => {
                i += 1;
                let value = args.get(i).ok_or("--threads requires a value")?;
                options.threads = value
                    .parse()
                    .map_err(|_| format!("--threads expects a number, got '{value}'"))?;
            }
            other => return Err(format!("unrecognized option '{other}'")),
        }
        i += 1;
    }
    Ok(options)
}

/// Entry point called from `main`. Takes the full `argv` (including the program name at index
/// 0) so this function is directly testable without touching real process arguments.
pub fn run(args: &[String]) -> ExitCode {
    if execute(args) {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

/// The real logic, returning a plain `bool` (`true` = success) rather than [`ExitCode`]: the
/// standard library's `ExitCode` deliberately does not implement `PartialEq`, so tests assert
/// against this instead and `run` is just a thin wrapper.
fn execute(args: &[String]) -> bool {
    let rest = &args[1.min(args.len())..];
    let Some(command) = rest.first() else {
        outln!("{}", USAGE.trim_end());
        return true;
    };
    if rest[1..].iter().any(|arg| arg == "-h" || arg == "--help") {
        outln!("{}", USAGE.trim_end());
        return true;
    }

    match command.as_str() {
        "-h" | "--help" | "help" => {
            outln!("{}", USAGE.trim_end());
            true
        }
        "-V" | "--version" | "version" => {
            outln!("reclaim {}", env!("CARGO_PKG_VERSION"));
            true
        }
        "categories" => run_categories(),
        "scan" => match parse_options(&rest[1..]) {
            Ok(options) => run_scan_or_clean(&options, false),
            Err(err) => fail(&err),
        },
        "clean" => match parse_options(&rest[1..]) {
            Ok(options) => run_scan_or_clean(&options, true),
            Err(err) => fail(&err),
        },
        other => fail(&format!("unrecognized command '{other}'\n\n{USAGE}")),
    }
}

fn fail(message: &str) -> bool {
    eprintln!("error: {message}");
    false
}

fn run_categories() -> bool {
    for detector in detectors::all() {
        outln!("{:<16} {}", detector.name(), detector.description());
    }
    true
}

fn run_scan_or_clean(options: &Options, is_clean: bool) -> bool {
    let Some(home) = home_dir() else {
        return fail("could not determine the home directory ($HOME is not set)");
    };

    let active_detectors: Vec<_> = if options.categories.is_empty() {
        detectors::all()
    } else {
        let mut selected = Vec::new();
        for name in &options.categories {
            match detectors::by_name(name) {
                Some(detector) => selected.push(detector),
                None => {
                    return fail(&format!(
                        "unknown category '{name}' (see `reclaim categories`)"
                    ))
                }
            }
        }
        selected
    };

    let mut detections: Vec<Detection> = Vec::new();
    for detector in &active_detectors {
        detections.extend(detector.detect(&home));
    }

    // Checking is one git subprocess after another per candidate, so it runs in parallel. Sizing
    // is parallel within each candidate already.
    let open_files = OpenFiles::capture();
    let verdicts = parallel::map(&detections, default_threads(), |detection| {
        safety::assess(&detection.candidate, detection.context, &open_files)
    });
    let mut findings: Vec<(Finding, RepoContext)> = detections
        .into_iter()
        .zip(verdicts)
        .map(|(detection, verdict)| {
            let bytes = match &verdict {
                Verdict::Safe => walk::size_of(&detection.candidate.path, options.threads)
                    .ok()
                    .map(|report| report.bytes),
                Verdict::Skip(_) => None,
            };
            let finding = Finding {
                candidate: detection.candidate,
                verdict,
                bytes,
            };
            (finding, detection.context)
        })
        .collect();

    // Largest-first among the safe findings; skipped findings are reported afterward.
    findings.sort_by_key(|(finding, _)| std::cmp::Reverse(finding.bytes.unwrap_or(0)));

    let deleted = if is_clean && options.yes {
        delete_safe_findings(&findings)
    } else {
        Vec::new()
    };
    let findings: Vec<Finding> = findings.into_iter().map(|(finding, _)| finding).collect();

    if options.json {
        print_json(&findings, is_clean, options.yes, &deleted);
    } else {
        print_table(&findings, is_clean, options.yes, &deleted);
    }

    deleted.iter().all(|outcome| outcome.error.is_none())
}

/// The outcome of attempting to delete one safe finding.
struct DeleteOutcome {
    path: PathBuf,
    bytes: u64,
    error: Option<String>,
}

/// How old the open-files snapshot may be when something is deleted based on it.
const MAX_SNAPSHOT_AGE: Duration = Duration::from_secs(2);

fn delete_safe_findings(findings: &[(Finding, RepoContext)]) -> Vec<DeleteOutcome> {
    let mut open_files = OpenFiles::capture();
    let mut captured = Instant::now();
    findings
        .iter()
        .filter(|(finding, _)| finding.is_safe())
        .map(|(finding, context)| {
            // Scanning, and deleting everything before this item, can take minutes. Someone may
            // have started a build here since, so nothing is deleted on the old verdict.
            if captured.elapsed() > MAX_SNAPSHOT_AGE {
                open_files = OpenFiles::capture();
                captured = Instant::now();
            }
            let result = match safety::assess(&finding.candidate, *context, &open_files) {
                Verdict::Safe => remove(&finding.candidate),
                Verdict::Skip(reason) => Err(format!("no longer safe to delete: {reason}")),
            };
            DeleteOutcome {
                path: finding.candidate.path.clone(),
                bytes: finding.bytes.unwrap_or(0),
                error: result.err(),
            }
        })
        .collect()
}

fn remove(candidate: &Candidate) -> Result<(), String> {
    match &candidate.removal {
        Removal::Directory => {
            std::fs::remove_dir_all(&candidate.path).map_err(|err| err.to_string())
        }
        Removal::Simulator(udid) => {
            let mut cmd = Command::new("xcrun");
            cmd.args(["simctl", "delete", udid]);
            let output = process::run_with_timeout(cmd, Duration::from_secs(120))
                .map_err(|err| err.to_string())?;
            if output.status.success() {
                Ok(())
            } else {
                Err(String::from_utf8_lossy(&output.stderr).trim().to_string())
            }
        }
    }
}

fn print_table(
    findings: &[Finding],
    is_clean: bool,
    actually_deleted: bool,
    deleted: &[DeleteOutcome],
) {
    let safe: Vec<&Finding> = findings.iter().filter(|f| f.is_safe()).collect();
    let skipped: Vec<&Finding> = findings.iter().filter(|f| !f.is_safe()).collect();

    if safe.is_empty() && skipped.is_empty() {
        outln!("Nothing found.");
        return;
    }

    let failed: Vec<(&DeleteOutcome, &str)> = deleted
        .iter()
        .filter_map(|outcome| Some((outcome, outcome.error.as_deref()?)))
        .collect();
    let listed: Vec<&Finding> = safe
        .iter()
        .copied()
        .filter(|f| !failed.iter().any(|(o, _)| o.path == f.candidate.path))
        .collect();

    if !listed.is_empty() {
        let verb = if is_clean && actually_deleted {
            "Deleted"
        } else {
            "Would reclaim"
        };
        outln!("{verb}:");
        for finding in &listed {
            let size = format_bytes(finding.bytes.unwrap_or(0));
            outln!(
                "  {:>10}  [{}]  {}",
                size,
                finding.candidate.category,
                finding.candidate.path.display()
            );
            outln!("              {}", finding.candidate.reason);
        }
        let total: u64 = listed.iter().filter_map(|f| f.bytes).sum();
        outln!("\nTotal: {}", format_bytes(total));
    }

    if !skipped.is_empty() {
        outln!("\nSkipped (left untouched):");
        for finding in &skipped {
            let Verdict::Skip(reason) = &finding.verdict else {
                continue;
            };
            outln!(
                "  [{}]  {}  -- {}",
                finding.candidate.category,
                finding.candidate.path.display(),
                reason
            );
        }
    }

    if is_clean && !actually_deleted && !safe.is_empty() {
        outln!("\nThis was a dry run. Re-run with --yes to actually delete the items above.");
    }

    if !failed.is_empty() {
        eprintln!("\nNot deleted, or only partly deleted:");
        for (outcome, error) in failed {
            eprintln!("  {}  -- {error}", outcome.path.display());
        }
    }
}

fn print_json(
    findings: &[Finding],
    is_clean: bool,
    actually_deleted: bool,
    deleted: &[DeleteOutcome],
) {
    let mut root = BTreeMap::new();
    root.insert(
        "mode".to_string(),
        Value::String(if is_clean { "clean" } else { "scan" }.to_string()),
    );
    root.insert(
        "deleted".to_string(),
        Value::Bool(is_clean && actually_deleted),
    );

    let items: Vec<Value> = findings
        .iter()
        .map(|finding| {
            let mut obj = BTreeMap::new();
            obj.insert(
                "path".to_string(),
                Value::String(finding.candidate.path.display().to_string()),
            );
            obj.insert(
                "category".to_string(),
                Value::String(finding.candidate.category.to_string()),
            );
            obj.insert(
                "reason".to_string(),
                Value::String(finding.candidate.reason.clone()),
            );
            match &finding.verdict {
                Verdict::Safe => {
                    obj.insert("safe".to_string(), Value::Bool(true));
                    obj.insert(
                        "bytes".to_string(),
                        Value::Number(finding.bytes.unwrap_or(0) as f64),
                    );
                }
                Verdict::Skip(reason) => {
                    obj.insert("safe".to_string(), Value::Bool(false));
                    obj.insert(
                        "skip_reason".to_string(),
                        Value::String(skip_reason_code(reason)),
                    );
                    obj.insert("skip_detail".to_string(), Value::String(reason.to_string()));
                }
            }
            Value::Object(obj)
        })
        .collect();
    root.insert("items".to_string(), Value::Array(items));

    if !deleted.is_empty() {
        let errors: Vec<Value> = deleted
            .iter()
            .filter_map(|d| {
                d.error.as_ref().map(|err| {
                    let mut obj = BTreeMap::new();
                    obj.insert(
                        "path".to_string(),
                        Value::String(d.path.display().to_string()),
                    );
                    obj.insert("error".to_string(), Value::String(err.clone()));
                    Value::Object(obj)
                })
            })
            .collect();
        root.insert("delete_errors".to_string(), Value::Array(errors));
        let freed: u64 = deleted
            .iter()
            .filter(|d| d.error.is_none())
            .map(|d| d.bytes)
            .sum();
        root.insert("bytes_freed".to_string(), Value::Number(freed as f64));
    }

    outln!("{}", Value::Object(root).to_json());
}

fn skip_reason_code(reason: &SkipReason) -> String {
    match reason {
        SkipReason::InUse(_) => "in_use",
        SkipReason::NotIgnored => "not_ignored",
        SkipReason::NotClean(_) => "not_clean",
        SkipReason::Precious(_) => "precious",
        SkipReason::Inspection(_) => "inspection_failed",
    }
    .to_string()
}

/// Render a byte count as a short human-readable string, e.g. `1.2 GB`. Uses binary (1024-based)
/// units labeled with SI names, matching what `du`/Activity Monitor show on macOS.
fn format_bytes(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} {}", UNITS[unit])
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::temp_dir;

    #[test]
    fn formats_bytes_at_each_scale() {
        assert_eq!(format_bytes(0), "0 B");
        assert_eq!(format_bytes(512), "512 B");
        assert_eq!(format_bytes(1536), "1.5 KB");
        assert_eq!(format_bytes(5 * 1024 * 1024), "5.0 MB");
        assert_eq!(format_bytes(3 * 1024 * 1024 * 1024), "3.0 GB");
    }

    #[test]
    fn parses_known_options() {
        let args = vec![
            "--category".to_string(),
            "xcode".to_string(),
            "--category".to_string(),
            "gitignored".to_string(),
            "--json".to_string(),
            "--yes".to_string(),
            "--threads".to_string(),
            "2".to_string(),
        ];
        let options = parse_options(&args).unwrap();
        assert_eq!(options.categories, vec!["xcode", "gitignored"]);
        assert!(options.json);
        assert!(options.yes);
        assert_eq!(options.threads, 2);
    }

    #[test]
    fn rejects_unknown_options() {
        let args = vec!["--not-a-real-flag".to_string()];
        assert!(parse_options(&args).is_err());
    }

    #[test]
    fn rejects_missing_option_values() {
        assert!(parse_options(&["--category".to_string()]).is_err());
        assert!(parse_options(&["--threads".to_string()]).is_err());
    }

    #[test]
    fn categories_command_runs_successfully() {
        let args = vec!["reclaim".to_string(), "categories".to_string()];
        assert!(execute(&args));
    }

    #[test]
    fn help_and_no_command_both_succeed() {
        assert!(execute(&["reclaim".to_string()]));
        assert!(execute(&["reclaim".to_string(), "--help".to_string()]));
    }

    #[test]
    fn version_and_subcommand_help_succeed() {
        assert!(execute(&["reclaim".to_string(), "--version".to_string()]));
        let args = ["reclaim", "scan", "--help"].map(String::from);
        assert!(execute(&args));
    }

    #[test]
    fn deletes_what_is_safe_and_refuses_what_became_busy_since_the_scan() {
        let dir = temp_dir("cli-delete");
        let [idle, busy] = ["idle", "busy"].map(|name| dir.path().join(name));
        for path in [&idle, &busy] {
            std::fs::create_dir_all(path.join("sub")).unwrap();
        }
        let findings = [&idle, &busy].map(|path| {
            let finding = Finding {
                candidate: Candidate::new(path.clone(), "test", "cache"),
                verdict: Verdict::Safe,
                bytes: Some(1),
            };
            (finding, RepoContext::NoRepo)
        });
        let _held = std::fs::File::create(busy.join("sub/log")).unwrap();

        let outcomes = delete_safe_findings(&findings);
        assert!(outcomes[0].error.is_none() && !idle.exists());
        let error = outcomes[1].error.as_deref().unwrap();
        assert!(error.contains("no longer safe") && busy.join("sub/log").exists());
    }

    #[test]
    fn unknown_command_fails() {
        assert!(!execute(&[
            "reclaim".to_string(),
            "not-a-command".to_string()
        ]));
    }

    #[test]
    fn unknown_category_fails_scan() {
        let args = vec![
            "reclaim".to_string(),
            "scan".to_string(),
            "--category".to_string(),
            "not-a-real-category".to_string(),
        ];
        assert!(!execute(&args));
    }
}
