//! Global package manager caches: never inside a git repository, always pure download/build
//! cache that the tool itself recreates on demand, so these skip the git-ignore check entirely
//! (see [`crate::safety::RepoContext::NoRepo`]).

use super::{Detection, Detector, Scan};
use crate::model::Candidate;
use crate::safety::RepoContext;
use std::path::{Path, PathBuf};

pub struct PackageCacheDetector;

impl Detector for PackageCacheDetector {
    fn name(&self) -> &'static str {
        "package-caches"
    }

    fn description(&self) -> &'static str {
        "Global package manager download/build caches (uv, pnpm, npm, go, act) that the tool itself re-downloads or rebuilds on demand."
    }

    fn detect(&self, scan: &Scan) -> Vec<Detection> {
        let home = scan.home;
        known_cache_paths(home)
            .into_iter()
            .filter(|(path, _)| path.exists())
            .map(|(path, reason)| Detection {
                candidate: Candidate::new(path, self.name(), reason),
                context: RepoContext::NoRepo,
            })
            .collect()
    }
}

fn known_cache_paths(home: &Path) -> Vec<(PathBuf, &'static str)> {
    vec![
        (
            home.join(".cache/uv"),
            "uv's package download/build cache; re-populated on next install",
        ),
        (
            home.join(".npm"),
            "npm's package cache; re-populated on next install",
        ),
        (
            home.join(".cache/go-build"),
            "Go's build cache; rebuilt on next compile",
        ),
        (
            home.join("Library/Caches/go-build"),
            "Go's build cache (macOS location); rebuilt on next compile",
        ),
        (
            home.join(".cache/act"),
            "act's (GitHub Actions locally) container/tool cache; re-populated on next run",
        ),
        (
            home.join(".local/share/pnpm/store"),
            "pnpm's content-addressable package store; re-populated on next install",
        ),
        (
            home.join("Library/pnpm/store"),
            "pnpm's content-addressable package store (macOS location); re-populated on next install",
        ),
        (
            home.join(".pnpm-store"),
            "pnpm's content-addressable package store; re-populated on next install",
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::temp_dir;
    use std::fs;

    #[test]
    fn only_reports_paths_that_exist() {
        let home = temp_dir("caches-detect");
        fs::create_dir_all(home.path().join(".cache/uv")).unwrap();
        // .npm deliberately not created.

        let detections = PackageCacheDetector.detect(&Scan::quiet(home.path()));
        assert_eq!(detections.len(), 1);
        assert_eq!(detections[0].candidate.category, "package-caches");
        assert!(matches!(detections[0].context, RepoContext::NoRepo));
        assert!(detections[0].candidate.path.ends_with(".cache/uv"));
    }

    #[test]
    fn empty_home_yields_no_detections() {
        let home = temp_dir("caches-empty");
        assert!(PackageCacheDetector
            .detect(&Scan::quiet(home.path()))
            .is_empty());
    }
}
