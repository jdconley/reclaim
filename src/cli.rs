//! The command-line interface: argument parsing, orchestration of detect -> assess -> size, and
//! both human-readable and `--json` output. Argument parsing is hand-rolled rather than using a
//! crate like `clap`; the surface area (three subcommands, a handful of flags) is small enough
//! that this stays simple and keeps the zero-dependency guarantee.

use crate::activity::OpenFiles;
use crate::detectors::gitignored::GitignoredDetector;
use crate::detectors::{self, Detection, Detector, Scan};
use crate::format;
use crate::json::Value;
use crate::model::{Candidate, Finding, Removal, SkipReason, Verdict};
use crate::parallel::{self, default_threads};
use crate::process;
use crate::progress::{Progress, Stage};
use crate::safety::{self, RepoContext};
use crate::scope::Scope;
use crate::walk;
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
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
    --only <DIR>          Touch nothing outside this folder (repeatable)
    --exclude <DIR>       Leave this folder and everything in it alone (repeatable)
    --category <NAME>    Only run the named detector (repeatable); see `reclaim categories`
    --json                Emit machine-readable JSON instead of a table
    --yes                 (clean only) Actually delete; without this, clean is a dry run
    --threads <N>         Worker threads used to size each candidate (default: available cores)
    --no-progress         Do not show the live display (it only ever appears in a terminal)

A candidate is only shown as cleanable if no running process has it open. One found in a git
repository must also be ignored by that repository, which must have no uncommitted changes, and
must not hold files that look like secrets or databases. All of this is checked again right
before deleting. Nothing outside a candidate's own path is ever touched.

SCRIPTS AND AI AGENTS:
    1. reclaim scan --json > scan.json     Deletes nothing. Can take minutes and print a lot.
    2. Show the user the biggest items, and let them choose.
    3. reclaim clean --yes --json --only <PATH> --only <PATH>
                                           Deletes what they chose and nothing else.
    `summary` in the JSON has the totals. The exit code is 0 only if everything worked.
";

fn home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME").map(PathBuf::from)
}

struct Options {
    categories: Vec<String>,
    exclude: Vec<PathBuf>,
    only: Vec<PathBuf>,
    progress: bool,
    json: bool,
    yes: bool,
    threads: usize,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            categories: Vec::new(),
            exclude: Vec::new(),
            only: Vec::new(),
            progress: true,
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
            "--exclude" => {
                i += 1;
                let value = args.get(i).ok_or("--exclude requires a folder")?;
                options.exclude.push(PathBuf::from(value));
            }
            "--only" => {
                i += 1;
                let value = args.get(i).ok_or("--only requires a folder")?;
                options.only.push(PathBuf::from(value));
            }
            "--no-progress" => options.progress = false,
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

    let scope = match Scope::new(&options.exclude, &options.only) {
        Ok(scope) => scope,
        Err(err) => return fail(&err),
    };
    let deleting = is_clean && options.yes;
    let progress = if options.progress {
        Progress::start(&home, plan(&active_detectors, deleting))
    } else {
        Progress::hidden()
    };

    let mut detections: Vec<Detection> = Vec::new();
    for detector in &active_detectors {
        if detector.name() != GitignoredDetector.name() {
            progress.stage(Stage::Caches, None);
        }
        detections.extend(detector.detect(&Scan {
            home: &home,
            scope: &scope,
            progress: &progress,
        }));
    }
    detections.retain(|detection| scope.covers(&detection.candidate.path));
    let found = detections.iter().map(|d| d.candidate.path.as_path());
    for folder in scope.only.without(found) {
        progress.warn(format!(
            "warning: found nothing to reclaim in {}",
            folder.display()
        ));
    }

    // Checking is one git subprocess after another per candidate, so it runs in parallel. Sizing
    // is parallel within each candidate already.
    progress.stage(Stage::Safety, Some(detections.len()));
    let open_files = OpenFiles::capture();
    let verdicts = parallel::map(&detections, default_threads(), |detection| {
        let _work = progress.work(&detection.candidate.path);
        if let Some(excluded) = scope.excluded.inside(&detection.candidate.path) {
            return Verdict::Skip(SkipReason::Excluded(excluded.display().to_string()));
        }
        let verdict = safety::assess(&detection.candidate, detection.context, &open_files);
        progress.add(matches!(verdict, Verdict::Safe) as u64);
        verdict
    });

    let safe = verdicts.iter().filter(|v| matches!(v, Verdict::Safe));
    progress.stage(Stage::Weigh, Some(safe.count()));
    let mut findings: Vec<(Finding, RepoContext)> = detections
        .into_iter()
        .zip(verdicts)
        .map(|(detection, verdict)| {
            let path = &detection.candidate.path;
            let bytes = match &verdict {
                Verdict::Safe => {
                    let _work = progress.work(path);
                    walk::size_of(path, options.threads, progress.tally())
                        .ok()
                        .map(|report| report.bytes)
                }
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

    let deleted = if deleting {
        delete_safe_findings(&findings, &progress)
    } else {
        Vec::new()
    };
    let findings: Vec<Finding> = findings.into_iter().map(|(finding, _)| finding).collect();

    progress.finish();
    if options.json {
        print_json(&findings, is_clean, deleting, &deleted);
    } else {
        print_table(&findings, is_clean, options.yes, &deleted);
        let (folders, bytes) = if deleting {
            total(
                deleted
                    .iter()
                    .filter(|d| d.error.is_none())
                    .map(|d| d.bytes),
            )
        } else {
            total(findings.iter().filter_map(|finding| finding.bytes))
        };
        progress.finale(deleting, folders, bytes);
    }

    deleted.iter().all(|outcome| outcome.error.is_none())
}

/// The stages a run goes through, so the display can say how far along it is.
fn plan(active_detectors: &[Box<dyn Detector>], deleting: bool) -> Vec<Stage> {
    let is_gitignored = |name: &str| name == GitignoredDetector.name();
    let mut names = active_detectors.iter().map(|detector| detector.name());
    let mut stages = Vec::new();
    if !names.clone().all(is_gitignored) {
        stages.push(Stage::Caches);
    }
    if names.any(is_gitignored) {
        stages.extend([Stage::Repos, Stage::Ignored]);
    }
    stages.extend([Stage::Safety, Stage::Weigh]);
    if deleting {
        stages.push(Stage::Delete);
    }
    stages
}

fn total(sizes: impl Iterator<Item = u64>) -> (usize, u64) {
    sizes.fold((0, 0), |(n, sum), bytes| (n + 1, sum + bytes))
}

/// The outcome of attempting to delete one safe finding.
struct DeleteOutcome {
    path: PathBuf,
    bytes: u64,
    error: Option<String>,
}

/// How old the open-files snapshot may be when something is deleted based on it.
const MAX_SNAPSHOT_AGE: Duration = Duration::from_secs(2);

fn delete_safe_findings(
    findings: &[(Finding, RepoContext)],
    progress: &Progress,
) -> Vec<DeleteOutcome> {
    let safe = findings.iter().filter(|(finding, _)| finding.is_safe());
    progress.stage(Stage::Delete, Some(safe.count()));
    let mut open_files = OpenFiles::capture();
    let mut captured = Instant::now();
    findings
        .iter()
        .filter(|(finding, _)| finding.is_safe())
        .map(|(finding, context)| {
            let _work = progress.work(&finding.candidate.path);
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
            if result.is_ok() {
                progress.add(finding.bytes.unwrap_or(0));
            }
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
            let size = format::bytes(finding.bytes.unwrap_or(0));
            outln!(
                "  {:>10}  [{}]  {}",
                size,
                finding.candidate.category,
                finding.candidate.path.display()
            );
            outln!("              {}", finding.candidate.reason);
        }
        let total: u64 = listed.iter().filter_map(|f| f.bytes).sum();
        outln!("\nTotal: {}", format::bytes(total));
        if cfg!(target_os = "macos") {
            outln!(
                "The disk may gain less: files that macOS cloned, as pnpm does, share their space."
            );
        }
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

fn print_json(findings: &[Finding], is_clean: bool, deleting: bool, deleted: &[DeleteOutcome]) {
    let mut root = BTreeMap::new();
    root.insert(
        "mode".to_string(),
        Value::String(if is_clean { "clean" } else { "scan" }.to_string()),
    );
    root.insert("deleted".to_string(), Value::Bool(deleting));
    root.insert("summary".to_string(), summary(findings));

    let gone: HashSet<&Path> = deleted
        .iter()
        .filter(|outcome| outcome.error.is_none())
        .map(|outcome| outcome.path.as_path())
        .collect();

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
            if deleting {
                let gone = gone.contains(finding.candidate.path.as_path());
                obj.insert("deleted".to_string(), Value::Bool(gone));
            }
            Value::Object(obj)
        })
        .collect();
    root.insert("items".to_string(), Value::Array(items));

    if deleting {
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

/// The totals, so that reading them does not take reading every item.
fn summary(findings: &[Finding]) -> Value {
    let (count, bytes) = total(findings.iter().filter_map(|finding| finding.bytes));
    let mut skipped: BTreeMap<String, Value> = BTreeMap::new();
    for finding in findings {
        if let Verdict::Skip(reason) = &finding.verdict {
            let count = skipped
                .entry(skip_reason_code(reason))
                .or_insert(Value::Number(0.0));
            if let Value::Number(count) = count {
                *count += 1.0;
            }
        }
    }
    Value::Object(BTreeMap::from([
        ("safe_bytes".to_string(), Value::Number(bytes as f64)),
        ("safe_items".to_string(), Value::Number(count as f64)),
        ("skipped_items".to_string(), Value::Object(skipped)),
    ]))
}

fn skip_reason_code(reason: &SkipReason) -> String {
    match reason {
        SkipReason::InUse(_) => "in_use",
        SkipReason::NotIgnored => "not_ignored",
        SkipReason::NotClean(_) => "not_clean",
        SkipReason::Precious(_) => "precious",
        SkipReason::Excluded(_) => "excluded",
        SkipReason::Inspection(_) => "inspection_failed",
    }
    .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::temp_dir;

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
            "--exclude".to_string(),
            "/keep".to_string(),
            "--only".to_string(),
            "/mine".to_string(),
        ];
        let options = parse_options(&args).unwrap();
        assert_eq!(options.categories, vec!["xcode", "gitignored"]);
        assert!(options.json);
        assert!(options.yes);
        assert_eq!(options.threads, 2);
        assert_eq!(options.exclude, [PathBuf::from("/keep")]);
        assert_eq!(options.only, [PathBuf::from("/mine")]);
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
        assert!(parse_options(&["--exclude".to_string()]).is_err());
        assert!(parse_options(&["--only".to_string()]).is_err());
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

        let outcomes = delete_safe_findings(&findings, &Progress::hidden());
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
