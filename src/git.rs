//! Thin wrappers around the `git` CLI. `reclaim` never re-implements git's ignore-matching
//! logic (`.gitignore`, `.git/info/exclude`, global excludes, nested `.gitignore` files are all
//! already handled correctly by git itself); it only ever asks git for an answer.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Walk upward from `path` to find the root of the git working tree that contains it, if any.
pub fn repo_root(path: &Path) -> Option<PathBuf> {
    let output = Command::new("git")
        .arg("-C")
        .arg(path)
        .args(["rev-parse", "--show-toplevel"])
        .output()
        .ok()?;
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

/// List every path under `repo_root` that `git clean -ndX` would remove: files and directories
/// that are both ignored by the repository's own rules and not tracked. This is the general
/// mechanism `reclaim` uses to find disposable output without hardcoding any directory name:
/// whatever a repo's own `.gitignore` declares disposable, this reports.
///
/// `-X` (capital) restricts `git clean` to ignored files only, as opposed to `-x` which would
/// also sweep up merely-untracked files a user may not want touched. `-d` includes directories,
/// and `-n` makes it a dry run: nothing is deleted by this call.
pub fn list_ignored(repo_root: &Path) -> Result<Vec<PathBuf>, String> {
    let output = Command::new("git")
        .arg("-C")
        .arg(repo_root)
        .args(["clean", "-ndX"])
        .output()
        .map_err(|err| format!("failed to run git clean: {err}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!("git clean -ndX failed: {}", stderr.trim()));
    }

    let stdout = String::from_utf8_lossy(&output.stdout);
    let mut paths = Vec::new();
    for line in stdout.lines() {
        // Each line looks like "Would remove path/to/thing" or "Would skip ...".
        if let Some(rest) = line.strip_prefix("Would remove ") {
            paths.push(repo_root.join(rest.trim_end_matches('/')));
        }
    }
    Ok(paths)
}

/// Confirm that `path` really is ignored by the containing repo, as a final defense-in-depth
/// check immediately before deletion (in addition to it having come from [`list_ignored`]).
pub fn is_ignored(repo_root: &Path, path: &Path) -> bool {
    Command::new("git")
        .arg("-C")
        .arg(repo_root)
        .arg("check-ignore")
        .arg("--quiet")
        .arg(path)
        .status()
        .map(|status| status.success())
        .unwrap_or(false)
}

/// Return `true` if `git status --porcelain` for `repo_root` shows no changes other than
/// (optionally) within `allowed_ignored_prefix`. In practice `reclaim` only ever deletes
/// git-ignored paths, and `git status --porcelain` does not report ignored paths at all by
/// default, so a non-empty result here means something *other* than the candidate itself is
/// unexpectedly in a dirty state and the repo should be left alone out of caution.
pub fn is_clean(repo_root: &Path) -> Result<bool, String> {
    let output = Command::new("git")
        .arg("-C")
        .arg(repo_root)
        .args(["status", "--porcelain"])
        .output()
        .map_err(|err| format!("failed to run git status: {err}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!("git status --porcelain failed: {}", stderr.trim()));
    }
    Ok(output.stdout.is_empty())
}

/// Discover every distinct git repository root found at or beneath `start` (including `start`
/// itself, and nested repositories such as one worktree per subdirectory of a harness's
/// worktree root). Repositories are only descended one level deep *into* a found repo root's
/// own worktrees/submodule-like siblings when `max_depth` allows it; `reclaim` calls this with
/// a shallow depth because the directories it cares about (harness worktree roots) are a known,
/// bounded shape rather than an arbitrary deep tree.
pub fn find_repo_roots(start: &Path, max_depth: usize) -> Vec<PathBuf> {
    let mut found = HashSet::new();
    let mut roots = Vec::new();
    walk_for_repos(start, max_depth, &mut found, &mut roots);
    roots
}

fn walk_for_repos(
    dir: &Path,
    depth_remaining: usize,
    seen: &mut HashSet<PathBuf>,
    roots: &mut Vec<PathBuf>,
) {
    let git_marker = dir.join(".git");
    if git_marker.exists() && seen.insert(dir.to_path_buf()) {
        roots.push(dir.to_path_buf());
        // A repository's own working tree can still contain nested repos (submodules, or a
        // harness's own sub-worktrees); keep scanning rather than stopping at the first hit.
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
        walk_for_repos(&entry.path(), depth_remaining - 1, seen, roots);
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

        let mut roots = find_repo_roots(dir.path(), 4);
        roots.sort();
        assert_eq!(roots.len(), 2);
    }
}
