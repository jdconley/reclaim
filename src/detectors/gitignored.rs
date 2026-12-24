//! The general-purpose detector: for any git repository, ask `git` itself which of its
//! directories are disposable (`git clean -ndX`) rather than guessing based on a hardcoded name
//! like `target`, `node_modules`, or one repo's own `.context` convention. This single mechanism
//! naturally covers all of those, plus whatever name a repo invents that nobody has seen before.
//!
//! It is applied across a bounded set of known AI-agent harness worktree roots, because that is
//! where this kind of bloat has repeatedly accumulated unnoticed: each worktree is an
//! independent checkout nobody routinely runs `cargo clean` or `rm -rf node_modules` in.

use super::{Detection, Detector};
use crate::git;
use crate::model::Candidate;
use crate::safety::RepoContext;
use std::path::{Path, PathBuf};

pub struct GitignoredDetector;

impl GitignoredDetector {
    /// Run `git clean -ndX` against each repo in `repos`, building a [`Detection`] for every
    /// path it reports. Split out so it can be called independently per worker-pool chunk.
    fn scan_repos(&self, repos: &[PathBuf]) -> Vec<Detection> {
        let mut detections = Vec::new();
        for repo in repos {
            let Ok(paths) = git::list_ignored(repo) else {
                continue;
            };
            for path in paths {
                detections.push(Detection {
                    candidate: Candidate::new(
                        path,
                        self.name(),
                        format!(
                            "declared disposable by {}/.gitignore (git clean -ndX)",
                            repo.display()
                        ),
                    ),
                    context: RepoContext::InRepo,
                });
            }
        }
        detections
    }
}

impl Detector for GitignoredDetector {
    fn name(&self) -> &'static str {
        "gitignored"
    }

    fn description(&self) -> &'static str {
        "Directories a repository's own .gitignore already declares disposable (via `git clean -ndX`), found across known AI coding agent worktree roots. No directory names are hardcoded."
    }

    fn detect(&self, home: &Path) -> Vec<Detection> {
        let mut repos = Vec::new();
        for root in harness_worktree_roots(home) {
            if !root.exists() {
                continue;
            }
            // A bounded depth: these roots have a known, shallow shape (one or two levels of
            // worktree directories before reaching an actual repo checkout), not an arbitrary
            // deep tree, so there is no need (and no safe way) to scan without a limit.
            repos.extend(git::find_repo_roots(&root, 6));
        }

        // A real `~/src` can hold dozens of AI-agent worktrees, each needing its own `git clean
        // -ndX` subprocess (one spawn, wait, and read per repo, timeout-protected but still real
        // wall-clock time). Running these sequentially was the actual bottleneck observed on a
        // large real-world `~/src`, not the repo-discovery walk itself, so the list of found
        // repos is split across a worker pool the same way the walker and repo search are.
        let threads = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(4)
            .max(1);
        let chunk_size = repos.len().div_ceil(threads).max(1);

        std::thread::scope(|scope| {
            let handles: Vec<_> = repos
                .chunks(chunk_size)
                .map(|chunk| scope.spawn(|| self.scan_repos(chunk)))
                .collect();
            handles
                .into_iter()
                .flat_map(|handle| handle.join().unwrap_or_default())
                .collect()
        })
    }
}

/// Known locations where AI coding agent harnesses keep worktrees, global to the user's home
/// directory. `~/src` is included because it's where this project's own worktrees (and most
/// developers' repos generally) live, which is also where a harness's *repo-local* worktree
/// convention (such as a `.claude/worktrees/` folder created inside an existing checkout) would
/// be discovered by the recursive repo search above.
fn harness_worktree_roots(home: &Path) -> Vec<PathBuf> {
    vec![
        home.join(".codex/worktrees"),
        home.join(".t3/worktrees"),
        home.join(".conductor"),
        home.join("src"),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::temp_dir;
    use std::fs;
    use std::process::Command;

    fn init_repo_with_ignored_dir(repo: &Path) {
        assert!(Command::new("git")
            .arg("-C")
            .arg(repo)
            .args(["init", "-q"])
            .status()
            .unwrap()
            .success());
        let _ = Command::new("git")
            .arg("-C")
            .arg(repo)
            .args(["config", "user.email", "test@example.com"])
            .status();
        let _ = Command::new("git")
            .arg("-C")
            .arg(repo)
            .args(["config", "user.name", "Test"])
            .status();
        fs::write(repo.join(".gitignore"), "build-output/\n").unwrap();
        fs::create_dir_all(repo.join("build-output")).unwrap();
        fs::write(repo.join("build-output/artifact.bin"), vec![0u8; 42]).unwrap();
    }

    #[test]
    fn finds_ignored_output_inside_codex_worktree_root() {
        let home = temp_dir("gitignored-codex-root");
        let repo = home.path().join(".codex/worktrees/abcd/myrepo");
        fs::create_dir_all(&repo).unwrap();
        init_repo_with_ignored_dir(&repo);

        let detections = GitignoredDetector.detect(home.path());
        assert_eq!(detections.len(), 1);
        assert!(detections[0].candidate.path.ends_with("build-output"));
        assert_eq!(detections[0].candidate.category, "gitignored");
    }

    #[test]
    fn does_not_hardcode_any_particular_directory_name() {
        // The whole point of this detector: a repo-specific convention nobody has seen before
        // (here, a made-up ".whatever-this-repo-calls-it-cache" name) is still found, because
        // the detector only ever asks git, never a hardcoded list of names.
        let home = temp_dir("gitignored-arbitrary-name");
        let repo = home.path().join("src/somerepo");
        fs::create_dir_all(&repo).unwrap();
        assert!(Command::new("git")
            .arg("-C")
            .arg(&repo)
            .args(["init", "-q"])
            .status()
            .unwrap()
            .success());
        let _ = Command::new("git")
            .arg("-C")
            .arg(&repo)
            .args(["config", "user.email", "test@example.com"])
            .status();
        let _ = Command::new("git")
            .arg("-C")
            .arg(&repo)
            .args(["config", "user.name", "Test"])
            .status();
        fs::write(
            repo.join(".gitignore"),
            ".whatever-this-repo-calls-it-cache/\n",
        )
        .unwrap();
        fs::create_dir_all(repo.join(".whatever-this-repo-calls-it-cache")).unwrap();

        let detections = GitignoredDetector.detect(home.path());
        assert_eq!(detections.len(), 1);
        assert!(detections[0]
            .candidate
            .path
            .ends_with(".whatever-this-repo-calls-it-cache"));
    }

    #[test]
    fn repo_outside_any_known_root_is_not_scanned() {
        let home = temp_dir("gitignored-outside-root");
        // Deliberately not under .codex/worktrees, .t3/worktrees, .conductor, or src.
        let repo = home.path().join("elsewhere/myrepo");
        fs::create_dir_all(&repo).unwrap();
        init_repo_with_ignored_dir(&repo);

        assert!(GitignoredDetector.detect(home.path()).is_empty());
    }

    #[test]
    fn untracked_but_not_ignored_files_are_never_proposed() {
        let home = temp_dir("gitignored-untracked-not-ignored");
        let repo = home.path().join("src/myrepo");
        fs::create_dir_all(&repo).unwrap();
        init_repo_with_ignored_dir(&repo);
        fs::write(repo.join("scratch-notes.txt"), b"just some untracked notes").unwrap();

        let detections = GitignoredDetector.detect(home.path());
        assert_eq!(detections.len(), 1);
        assert!(detections[0].candidate.path.ends_with("build-output"));
    }
}
