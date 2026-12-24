//! The gate every [`crate::model::Candidate`] must pass before `reclaim` will ever call it
//! cleanable. Two independent checks, both must pass:
//!
//! 1. The path is confirmed git-ignored (not just "produced by a detector that assumed so").
//! 2. No running process currently has the path open.
//!
//! A candidate that isn't inside any git repository at all (a plain cache directory like
//! `~/.cache/uv`) skips check 1 by design: there is no repo to ask, and that category of
//! candidate is always a pure cache by construction.

use crate::model::{Candidate, SkipReason, Verdict};
use crate::{activity, git};

/// Whether a candidate requires the git-ignore check, or is a plain cache path that was never
/// inside a repository to begin with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RepoContext {
    /// The candidate must be confirmed git-ignored under this repo root.
    InRepo,
    /// The candidate is not part of any git repository (a global tool cache); only the
    /// active-use check applies.
    NoRepo,
}

/// Run the full safety pipeline on one candidate and return a verdict.
pub fn assess(candidate: &Candidate, context: RepoContext) -> Verdict {
    if context == RepoContext::InRepo {
        if let Some(verdict) = assess_repo_membership(candidate) {
            return verdict;
        }
    }

    let active = activity::active_users(&candidate.path);
    if let Some(user) = active.first() {
        return Verdict::Skip(SkipReason::InUse(user.to_string()));
    }

    Verdict::Safe
}

fn assess_repo_membership(candidate: &Candidate) -> Option<Verdict> {
    let Some(root) = git::repo_root(&candidate.path) else {
        // A detector claimed this candidate lives in a repo, but git disagrees (perhaps the
        // directory was removed, or moved, between detection and assessment). Treat this as
        // "could not confirm it's safe" rather than silently proceeding.
        return Some(Verdict::Skip(SkipReason::Inspection(
            "no git repository found at this path".to_string(),
        )));
    };

    if !git::is_ignored(&root, &candidate.path) {
        return Some(Verdict::Skip(SkipReason::NotIgnored));
    }

    match git::is_clean(&root) {
        Ok(true) => None,
        Ok(false) => Some(Verdict::Skip(SkipReason::NotClean(format!(
            "{} has uncommitted changes outside this ignored path",
            root.display()
        )))),
        Err(err) => Some(Verdict::Skip(SkipReason::Inspection(err))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::temp_dir;
    use std::fs;
    use std::process::Command;

    fn init_repo(path: &std::path::Path) {
        assert!(Command::new("git")
            .arg("-C")
            .arg(path)
            .args(["init", "-q"])
            .status()
            .unwrap()
            .success());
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

    /// Commit everything currently in the working tree, so the repo's baseline is clean and a
    /// later `git status --porcelain` reflects only what a test deliberately adds afterward
    /// (such as the gitignored directory itself, which never shows up in plain `git status`).
    fn commit_all(path: &std::path::Path) {
        assert!(Command::new("git")
            .arg("-C")
            .arg(path)
            .args(["add", "-A"])
            .status()
            .unwrap()
            .success());
        assert!(Command::new("git")
            .arg("-C")
            .arg(path)
            .args(["commit", "-q", "-m", "initial"])
            .status()
            .unwrap()
            .success());
    }

    #[test]
    fn safe_when_ignored_and_repo_clean_and_unused() {
        let dir = temp_dir("safety-safe");
        init_repo(dir.path());
        fs::write(dir.path().join(".gitignore"), "target/\n").unwrap();
        commit_all(dir.path());
        fs::create_dir_all(dir.path().join("target")).unwrap();

        let candidate = Candidate::new(dir.path().join("target"), "test", "build output");
        let verdict = assess(&candidate, RepoContext::InRepo);
        assert!(matches!(verdict, Verdict::Safe));
    }

    #[test]
    fn skipped_when_not_ignored() {
        let dir = temp_dir("safety-not-ignored");
        init_repo(dir.path());
        fs::create_dir_all(dir.path().join("src")).unwrap();

        let candidate = Candidate::new(dir.path().join("src"), "test", "not actually ignored");
        let verdict = assess(&candidate, RepoContext::InRepo);
        assert!(matches!(verdict, Verdict::Skip(SkipReason::NotIgnored)));
    }

    #[test]
    fn skipped_when_repo_has_unrelated_dirty_changes() {
        let dir = temp_dir("safety-dirty-repo");
        init_repo(dir.path());
        fs::write(dir.path().join(".gitignore"), "target/\n").unwrap();
        commit_all(dir.path());
        fs::create_dir_all(dir.path().join("target")).unwrap();
        // An unrelated uncommitted change elsewhere in the repo.
        fs::write(dir.path().join("WIP.md"), b"work in progress").unwrap();

        let candidate = Candidate::new(dir.path().join("target"), "test", "build output");
        let verdict = assess(&candidate, RepoContext::InRepo);
        assert!(matches!(verdict, Verdict::Skip(SkipReason::NotClean(_))));
    }

    #[test]
    fn no_repo_context_skips_git_checks_entirely() {
        let dir = temp_dir("safety-no-repo");
        // Deliberately not a git repository at all: a plain cache directory.
        let cache = dir.path().join("cache");
        fs::create_dir_all(&cache).unwrap();

        let candidate = Candidate::new(cache, "test", "plain cache");
        let verdict = assess(&candidate, RepoContext::NoRepo);
        assert!(matches!(verdict, Verdict::Safe));
    }

    #[test]
    fn in_use_path_is_skipped_even_if_ignored_and_clean() {
        let dir = temp_dir("safety-in-use");
        init_repo(dir.path());
        fs::write(dir.path().join(".gitignore"), "busy/\n").unwrap();
        commit_all(dir.path());
        let busy = dir.path().join("busy");
        fs::create_dir_all(&busy).unwrap();

        // Hold the directory open by making it our own current directory for the duration of
        // an `lsof`-visible child process: spawn `sleep` with that cwd.
        let mut child = Command::new("sleep")
            .arg("5")
            .current_dir(&busy)
            .spawn()
            .expect("failed to spawn sleep");

        let candidate = Candidate::new(busy, "test", "build output");
        let verdict = assess(&candidate, RepoContext::InRepo);

        let _ = child.kill();
        let _ = child.wait();

        assert!(
            matches!(verdict, Verdict::Skip(SkipReason::InUse(_))),
            "expected an in-use skip, got {verdict:?}"
        );
    }
}
