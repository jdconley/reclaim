//! Thin wrappers around the `git` CLI. `reclaim` never re-implements git's ignore-matching
//! logic (`.gitignore`, `.git/info/exclude`, global excludes, nested `.gitignore` files are all
//! already handled correctly by git itself); it only ever asks git for an answer.

use crate::parallel::default_threads;
use crate::process::{self, DEFAULT_TIMEOUT};
use crate::progress::Progress;
use crate::scope::Scope;
use std::collections::VecDeque;
use std::ffi::OsString;
use std::os::unix::ffi::OsStringExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Condvar, Mutex};
use std::thread;
use std::time::Duration;

/// For [`list_ignored`], which reads the whole working tree. On a busy machine that takes a large
/// repository far longer than any other query, and giving up leaves the repository out.
const LIST_TIMEOUT: Duration = Duration::from_secs(90);

/// A `git` command that runs in `dir` and only in `dir`.
fn git(dir: &Path) -> Command {
    let mut cmd = Command::new("git");
    // Set when reclaim is started from a git hook or alias, these would silently redirect every
    // query to that other repository.
    for var in ["GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE", "GIT_PREFIX"] {
        cmd.env_remove(var);
    }
    // LC_ALL: `git clean` output is parsed, and is translated in other locales.
    // GIT_OPTIONAL_LOCKS: a read-only scan must not take a lock an agent's own git needs.
    cmd.env("LC_ALL", "C")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_TERMINAL_PROMPT", "0")
        .arg("-C")
        .arg(dir);
    cmd
}

/// Walk upward from `path` to find the root of the git working tree that contains it, if any.
///
/// Every `git` invocation in this module goes through [`process::run_with_timeout`] rather than
/// `Command::output()` directly: a scan of a large `~/src` can run this against dozens of
/// repositories, and one pathological repo (a submodule stuck waiting on a credential prompt, a
/// corrupt index) must never be able to hang the whole tool indefinitely.
pub fn repo_root(path: &Path) -> Option<PathBuf> {
    let mut cmd = git(path);
    cmd.args(["rev-parse", "--show-toplevel"]);
    let output = process::run_with_timeout(cmd, DEFAULT_TIMEOUT).ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8(output.stdout).ok()?;
    let trimmed = text.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(PathBuf::from(trimmed))
    }
}

/// List every directory under `repo_root` that `git clean -ndX` would remove: those both ignored
/// by the repository's own rules and holding nothing tracked. Individually ignored files are left
/// out: they are rarely large, and are often things like `.env` that nothing can regenerate.
/// Git itself leaves out any directory holding another repository or worktree. This is the general
/// mechanism `reclaim` uses to find disposable output without hardcoding any directory name:
/// whatever a repo's own `.gitignore` declares disposable, this reports.
///
/// `-X` (capital) restricts `git clean` to ignored files only, as opposed to `-x` which would
/// also sweep up merely-untracked files a user may not want touched. `-d` includes directories,
/// and `-n` makes it a dry run: nothing is deleted by this call.
pub fn list_ignored(repo_root: &Path) -> Result<Vec<PathBuf>, String> {
    let mut cmd = git(repo_root);
    cmd.args(["clean", "-ndX"]);
    let output = process::run_with_timeout(cmd, LIST_TIMEOUT)
        .map_err(|err| format!("failed to run git clean: {err}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!("git clean -ndX failed: {}", stderr.trim()));
    }

    Ok(output
        .stdout
        .split(|b| *b == b'\n')
        .filter_map(|line| line.strip_prefix(b"Would remove "))
        .map(unquote)
        // Git marks directories, and only directories, with a trailing slash.
        .filter_map(|path| Some(OsString::from_vec(path.strip_suffix(b"/")?.to_vec())))
        .map(|path| repo_root.join(path))
        .collect())
}

/// Undo git's C-style quoting of paths with special or non-ASCII characters, such as
/// `"m\303\274nch/"`. Paths that need no quoting are printed as they are.
fn unquote(path: &[u8]) -> Vec<u8> {
    let Some(inner) = path
        .strip_prefix(b"\"")
        .and_then(|rest| rest.strip_suffix(b"\""))
    else {
        return path.to_vec();
    };
    let mut out = Vec::with_capacity(inner.len());
    let mut bytes = inner.iter().copied();
    while let Some(byte) = bytes.next() {
        if byte != b'\\' {
            out.push(byte);
            continue;
        }
        out.push(match bytes.next() {
            Some(b'a') => 7,
            Some(b'b') => 8,
            Some(b't') => b'\t',
            Some(b'n') => b'\n',
            Some(b'v') => 11,
            Some(b'f') => 12,
            Some(b'r') => b'\r',
            Some(first @ b'0'..=b'3') => {
                // Always exactly three octal digits.
                let mut digit = || bytes.next().unwrap_or(b'0').wrapping_sub(b'0') & 7;
                (first - b'0') << 6 | digit() << 3 | digit()
            }
            Some(other) => other,
            None => b'\\',
        });
    }
    out
}

/// Confirm that `path` really is ignored by the containing repo, as a final defense-in-depth
/// check immediately before deletion (in addition to it having come from [`list_ignored`]).
pub fn is_ignored(repo_root: &Path, path: &Path) -> bool {
    let mut cmd = git(repo_root);
    cmd.args(["check-ignore", "--quiet", "--"]).arg(path);
    process::run_with_timeout(cmd, DEFAULT_TIMEOUT)
        .map(|output| output.status.success())
        .unwrap_or(false)
}

/// Return `true` if `git status --porcelain` for `repo_root` shows no changes other than
/// (optionally) within `allowed_ignored_prefix`. In practice `reclaim` only ever deletes
/// git-ignored paths, and `git status --porcelain` does not report ignored paths at all by
/// default, so a non-empty result here means something *other* than the candidate itself is
/// unexpectedly in a dirty state and the repo should be left alone out of caution.
pub fn is_clean(repo_root: &Path) -> Result<bool, String> {
    let mut cmd = git(repo_root);
    cmd.args(["status", "--porcelain"]);
    let output = process::run_with_timeout(cmd, DEFAULT_TIMEOUT)
        .map_err(|err| format!("failed to run git status: {err}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!("git status --porcelain failed: {}", stderr.trim()));
    }
    Ok(output.stdout.is_empty())
}

/// Discover every distinct git repository root found at or beneath `start` (including `start`
/// itself, and nested repositories such as one worktree per subdirectory of a harness's
/// worktree root). Repositories are only descended *into* for a found repo root's own
/// worktrees/submodule-like siblings while `max_depth` allows it; `reclaim` calls this with a
/// shallow depth because the directories it cares about (harness worktree roots) are a known,
/// bounded shape rather than an arbitrary deep tree.
///
/// The walk itself is parallelized across a small worker pool, the same pattern as
/// [`crate::walk::size_of`]: a real `~/src` can contain millions of directories once build
/// output and `node_modules` trees are counted, and a single-threaded `read_dir` recursion over
/// that is slow purely from syscall latency, independent of how small `max_depth` is kept.
///
/// `start` must not be in an excluded folder itself; excluded folders below it are not entered. If
/// the scope is limited to some folders, only those and the ones on the way to them are entered:
/// the repository that decides about a folder is often above it.
pub fn find_repo_roots(
    start: &Path,
    max_depth: usize,
    scope: &Scope,
    progress: &Progress,
) -> Vec<PathBuf> {
    let wanted = scope.only.is_empty() || scope.only.covers(start);
    let search = RepoSearch {
        queue: Mutex::new(VecDeque::from([(start.to_path_buf(), max_depth, wanted)])),
        cvar: Condvar::new(),
        pending: AtomicUsize::new(1),
        roots: Mutex::new(Vec::new()),
        scope,
        progress,
    };
    thread::scope(|threads| {
        for _ in 0..default_threads() {
            threads.spawn(|| repo_search_worker(&search));
        }
    });
    match search.roots.into_inner() {
        Ok(roots) => roots,
        Err(poisoned) => poisoned.into_inner(),
    }
}

struct RepoSearch<'a> {
    /// Folders to visit, how much deeper to go, and whether they are inside a wanted folder.
    queue: Mutex<VecDeque<(PathBuf, usize, bool)>>,
    cvar: Condvar,
    pending: AtomicUsize,
    roots: Mutex<Vec<PathBuf>>,
    scope: &'a Scope,
    progress: &'a Progress,
}

fn repo_search_worker(search: &RepoSearch) {
    loop {
        let next = {
            let mut queue = match search.queue.lock() {
                Ok(guard) => guard,
                Err(poisoned) => poisoned.into_inner(),
            };
            loop {
                if let Some(item) = queue.pop_front() {
                    break Some(item);
                }
                if search.pending.load(Ordering::SeqCst) == 0 {
                    break None;
                }
                let (guard, _timed_out) =
                    match search.cvar.wait_timeout(queue, Duration::from_millis(15)) {
                        Ok(result) => result,
                        Err(poisoned) => poisoned.into_inner(),
                    };
                queue = guard;
            }
        };

        let Some((dir, depth_remaining, wanted)) = next else {
            break;
        };
        visit_for_repos(search, &dir, depth_remaining, wanted);

        if search.pending.fetch_sub(1, Ordering::SeqCst) == 1 {
            search.cvar.notify_all();
        }
    }
}

fn visit_for_repos(search: &RepoSearch, dir: &Path, depth_remaining: usize, wanted: bool) {
    let only = &search.scope.only;
    let wanted = wanted || only.lists(dir);
    if search.scope.excluded.lists(dir) || (!wanted && only.inside(dir).is_none()) {
        return;
    }
    search.progress.glance(dir);
    if dir.join(".git").exists() {
        let mut roots = match search.roots.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        // A repository's own working tree can still contain nested repos (submodules, or a
        // harness's own sub-worktrees), so this does not stop the walk from continuing below.
        roots.push(dir.to_path_buf());
        search.progress.add(1);
    }

    if depth_remaining == 0 {
        return;
    }

    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if !file_type.is_dir() {
            continue;
        }
        if entry.file_name() == ".git" {
            continue;
        }
        search.pending.fetch_add(1, Ordering::SeqCst);
        {
            let mut queue = match search.queue.lock() {
                Ok(guard) => guard,
                Err(poisoned) => poisoned.into_inner(),
            };
            queue.push_back((entry.path(), depth_remaining - 1, wanted));
        }
        search.cvar.notify_one();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::temp_dir;
    use std::fs;

    fn init_repo(path: &Path) {
        let status = Command::new("git")
            .arg("-C")
            .arg(path)
            .args(["init", "-q"])
            .status()
            .expect("git must be installed to run these tests");
        assert!(status.success());
        // Tests run in CI containers that may not have a global git identity configured.
        let _ = Command::new("git")
            .arg("-C")
            .arg(path)
            .args(["config", "user.email", "test@example.com"])
            .status();
        let _ = Command::new("git")
            .arg("-C")
            .arg(path)
            .args(["config", "user.name", "Test"])
            .status();
    }

    #[test]
    fn finds_repo_root_from_nested_path() {
        let dir = temp_dir("git-root");
        init_repo(dir.path());
        let nested = dir.path().join("a/b/c");
        fs::create_dir_all(&nested).unwrap();

        let root = repo_root(&nested).expect("should find the repo root");
        assert_eq!(
            fs::canonicalize(root).unwrap(),
            fs::canonicalize(dir.path()).unwrap()
        );
    }

    #[test]
    fn non_repo_has_no_root() {
        let dir = temp_dir("git-non-repo");
        assert!(repo_root(dir.path()).is_none());
    }

    #[test]
    fn list_ignored_finds_only_ignored_untracked_paths() {
        let dir = temp_dir("git-list-ignored");
        init_repo(dir.path());
        fs::write(dir.path().join(".gitignore"), "target/\n").unwrap();
        fs::create_dir_all(dir.path().join("target/debug")).unwrap();
        fs::write(dir.path().join("target/debug/binary"), b"fake build output").unwrap();
        fs::create_dir_all(dir.path().join("src")).unwrap();
        fs::write(dir.path().join("src/main.rs"), b"fn main() {}").unwrap();
        // An untracked file that is *not* ignored must never show up here.
        fs::write(dir.path().join("scratch.txt"), b"not ignored, not tracked").unwrap();

        let ignored = list_ignored(dir.path()).unwrap();
        assert_eq!(ignored.len(), 1);
        assert_eq!(
            fs::canonicalize(&ignored[0]).unwrap(),
            fs::canonicalize(dir.path().join("target")).unwrap()
        );
    }

    #[test]
    fn list_ignored_handles_unusual_names_and_skips_files_and_nested_worktrees() {
        let dir = temp_dir("git-unusual");
        init_repo(dir.path());
        fs::write(dir.path().join(".gitignore"), "/*/\n.env\n").unwrap();
        fs::write(dir.path().join(".env"), "KEY=1").unwrap();
        let names = ["m\u{fc}nch", "with space", "tab\there", "quo\"te"];
        for name in names {
            fs::create_dir(dir.path().join(name)).unwrap();
            fs::write(dir.path().join(name).join("f"), "x").unwrap();
        }
        let nested = dir.path().join("agents/worktree");
        fs::create_dir_all(&nested).unwrap();
        init_repo(&nested);

        let mut found = list_ignored(dir.path()).unwrap();
        found.sort();
        let mut expected: Vec<_> = names.iter().map(|n| dir.path().join(n)).collect();
        expected.sort();
        assert_eq!(found, expected);
    }

    #[test]
    fn is_ignored_matches_gitignore() {
        let dir = temp_dir("git-is-ignored");
        init_repo(dir.path());
        fs::write(dir.path().join(".gitignore"), "build/\n").unwrap();
        fs::create_dir_all(dir.path().join("build")).unwrap();
        fs::create_dir_all(dir.path().join("src")).unwrap();

        assert!(is_ignored(dir.path(), &dir.path().join("build")));
        assert!(!is_ignored(dir.path(), &dir.path().join("src")));
    }

    #[test]
    fn is_clean_true_on_fresh_repo_and_false_after_edit() {
        let dir = temp_dir("git-is-clean");
        init_repo(dir.path());
        assert!(is_clean(dir.path()).unwrap());

        fs::write(dir.path().join("untracked.txt"), b"hi").unwrap();
        assert!(!is_clean(dir.path()).unwrap());
    }

    #[test]
    fn find_repo_roots_discovers_nested_worktree_style_repos() {
        let dir = temp_dir("git-find-roots");
        let worktrees = dir.path().join("worktrees");
        fs::create_dir_all(&worktrees).unwrap();
        for name in ["one", "two"] {
            let repo = worktrees.join(name);
            fs::create_dir_all(&repo).unwrap();
            init_repo(&repo);
        }

        let find = |scope: &Scope| find_repo_roots(dir.path(), 4, scope, &Progress::hidden());
        assert_eq!(find(&Scope::default()).len(), 2);

        let one = [worktrees.join("one")];
        let excluded = Scope::new(&one, &[]).unwrap();
        assert_eq!(find(&excluded), [worktrees.join("two")]);

        // The repository around a wanted folder is found, and no other.
        let inner = one[0].join("a/b");
        fs::create_dir_all(&inner).unwrap();
        for only in [&one[0], &inner] {
            let only = Scope::new(&[], std::slice::from_ref(only)).unwrap();
            assert_eq!(find(&only), one);
        }
        let above = Scope::new(&[], &[dir.path().to_path_buf()]).unwrap();
        assert_eq!(find(&above).len(), 2);
    }
}
