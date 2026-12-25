//! The gate every [`crate::model::Candidate`] must pass before `reclaim` will ever call it
//! cleanable. All of these must pass:
//!
//! 1. The path is confirmed git-ignored (not just "produced by a detector that assumed so"), in a
//!    repository with no uncommitted changes.
//! 2. It holds nothing that looks irreplaceable. "Ignored" is not the same as "disposable":
//!    secrets and local databases are ignored too, precisely because they exist nowhere else.
//! 3. No running process currently has the path open.
//!
//! A candidate that isn't inside any git repository at all (a plain cache directory like
//! `~/.cache/uv`) skips checks 1 and 2 by design: there is no repo to ask, and that category of
//! candidate is always a pure cache by construction.

use crate::activity::OpenFiles;
use crate::git;
use crate::model::{Candidate, SkipReason, Verdict};
use std::path::{Path, PathBuf};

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
pub fn assess(candidate: &Candidate, context: RepoContext, open_files: &OpenFiles) -> Verdict {
    if context == RepoContext::InRepo {
        if let Some(verdict) = assess_repo_membership(candidate) {
            return verdict;
        }
        match find_precious(&candidate.path, PRECIOUS_DEPTH) {
            Ok(None) => {}
            Ok(Some(found)) => {
                let shown = found.strip_prefix(&candidate.path).unwrap_or(&found);
                return Verdict::Skip(SkipReason::Precious(shown.display().to_string()));
            }
            Err(err) => return Verdict::Skip(SkipReason::Inspection(err.to_string())),
        }
    }

    match open_files.user_of(&candidate.path) {
        Ok(None) => Verdict::Safe,
        Ok(Some(user)) => Verdict::Skip(SkipReason::InUse(user.to_string())),
        Err(err) => Verdict::Skip(SkipReason::Inspection(err)),
    }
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

/// How many levels of a candidate to check for irreplaceable files. Deliberately shallow: deep
/// inside a `node_modules`, a `.pem` is some package's test fixture.
const PRECIOUS_DEPTH: usize = 2;

fn find_precious(dir: &Path, depth: usize) -> std::io::Result<Option<PathBuf>> {
    let mut subdirectories = Vec::new();
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            subdirectories.push(entry.path());
        } else if is_precious_name(&entry.file_name().to_string_lossy()) {
            return Ok(Some(entry.path()));
        }
    }
    if depth > 1 {
        for subdirectory in subdirectories {
            if let Some(found) = find_precious(&subdirectory, depth - 1)? {
                return Ok(Some(found));
            }
        }
    }
    Ok(None)
}

/// Whether a file name looks like a credential, a database, local-only configuration, or original
/// media such as a screen recording.
fn is_precious_name(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    if name == ".env" || name.starts_with(".env.") {
        return ![".example", ".sample", ".template"]
            .iter()
            .any(|suffix| name.ends_with(suffix));
    }
    if ["id_rsa", "id_ed25519", "id_ecdsa", "settings.local.json"].contains(&name.as_str()) {
        return true;
    }
    let extension = name.rsplit_once('.').map(|(_, extension)| extension);
    matches!(
        extension,
        Some(
            "pem"
                | "key"
                | "p8"
                | "p12"
                | "pfx"
                | "jks"
                | "keystore"
                | "sqlite"
                | "sqlite3"
                | "db"
                | "tfstate"
                | "mov"
                | "psd"
        )
    )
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
        let verdict = assess(&candidate, RepoContext::InRepo, &OpenFiles::capture());
        assert!(matches!(verdict, Verdict::Safe));
    }

    #[test]
    fn ignored_secrets_and_databases_are_never_safe() {
        let dir = temp_dir("safety-precious");
        init_repo(dir.path());
        fs::write(dir.path().join(".gitignore"), "/*/\n").unwrap();
        commit_all(dir.path());
        for (file, precious) in [
            ("secrets/prod.pem", true),
            ("config/local/.env", true),
            ("data/dev.sqlite3", true),
            ("footage/raw/take-1.MOV", true),
            ("node_modules/pkg/test/fixture.pem", false),
            ("dist/.env.example", false),
        ] {
            let path = dir.path().join(file);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, "x").unwrap();
            let top = dir.path().join(file.split('/').next().unwrap());
            let candidate = Candidate::new(top, "test", "ignored");
            let verdict = assess(&candidate, RepoContext::InRepo, &OpenFiles::capture());
            assert_eq!(
                matches!(verdict, Verdict::Skip(SkipReason::Precious(_))),
                precious,
                "{file}: {verdict:?}"
            );
        }
    }

    #[test]
    fn skipped_when_not_ignored() {
        let dir = temp_dir("safety-not-ignored");
        init_repo(dir.path());
        fs::create_dir_all(dir.path().join("src")).unwrap();

        let candidate = Candidate::new(dir.path().join("src"), "test", "not actually ignored");
        let verdict = assess(&candidate, RepoContext::InRepo, &OpenFiles::capture());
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
        let verdict = assess(&candidate, RepoContext::InRepo, &OpenFiles::capture());
        assert!(matches!(verdict, Verdict::Skip(SkipReason::NotClean(_))));
    }

    #[test]
    fn no_repo_context_skips_git_checks_entirely() {
        let dir = temp_dir("safety-no-repo");
        // Deliberately not a git repository at all: a plain cache directory.
        let cache = dir.path().join("cache");
        fs::create_dir_all(&cache).unwrap();

        let candidate = Candidate::new(cache, "test", "plain cache");
        let verdict = assess(&candidate, RepoContext::NoRepo, &OpenFiles::capture());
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
        let verdict = assess(&candidate, RepoContext::InRepo, &OpenFiles::capture());

        let _ = child.kill();
        let _ = child.wait();

        assert!(
            matches!(verdict, Verdict::Skip(SkipReason::InUse(_))),
            "expected an in-use skip, got {verdict:?}"
        );
    }
}
