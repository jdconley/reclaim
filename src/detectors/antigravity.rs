//! Antigravity is an Electron-based coding agent IDE. Like most Electron/Chromium apps it keeps
//! a handful of clearly-disposable cache directories (HTTP cache, GPU shader cache, V8 code
//! cache) alongside its real state. Only those cache subdirectories are proposed here; the top
//! level of its data directory (`~/.gemini/antigravity`) holds session history, extensions, and
//! configuration, not pure cache, so it is deliberately left alone, the same way `~/.codex` or
//! `~/.claude` are never bulk-deleted.
//!
//! Antigravity does not (yet, as of this writing) use a `.codex/.claude/.t3`-style worktree
//! hydration pattern, so unlike [`super::gitignored`] it is handled here as a plain known-cache
//! detector. If it adopts that pattern later, it belongs alongside the other harness worktree
//! roots instead.

use super::{Detection, Detector, Scan};
use crate::model::Candidate;
use crate::safety::RepoContext;

pub struct AntigravityDetector;

impl Detector for AntigravityDetector {
    fn name(&self) -> &'static str {
        "antigravity"
    }

    fn description(&self) -> &'static str {
        "Antigravity's Electron/Chromium cache directories (HTTP cache, GPU cache, code cache); its session data and extensions are left untouched."
    }

    fn detect(&self, scan: &Scan) -> Vec<Detection> {
        let home = scan.home;
        let base = home.join("Library/Application Support/Antigravity");
        if !base.exists() {
            return Vec::new();
        }

        [
            "Cache",
            "GPUCache",
            "Code Cache",
            "blob_storage",
            "Shared Dictionary",
            "DawnGraphiteCache",
        ]
        .iter()
        .map(|name| base.join(name))
        .filter(|path| path.exists())
        .map(|path| Detection {
            candidate: Candidate::new(
                path,
                self.name(),
                "Electron/Chromium cache for the Antigravity app; rebuilt automatically",
            ),
            context: RepoContext::NoRepo,
        })
        .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::temp_dir;
    use std::fs;

    #[test]
    fn finds_only_known_cache_subdirectories() {
        let home = temp_dir("antigravity-detect");
        let base = home.path().join("Library/Application Support/Antigravity");
        fs::create_dir_all(base.join("Cache")).unwrap();
        fs::create_dir_all(base.join("Session Storage")).unwrap(); // real state, not cache
        fs::create_dir_all(base.join("Partitions")).unwrap(); // real state, not cache

        let detections = AntigravityDetector.detect(&Scan::quiet(home.path()));
        assert_eq!(detections.len(), 1);
        assert!(detections[0].candidate.path.ends_with("Cache"));
    }

    #[test]
    fn absent_app_yields_no_detections() {
        let home = temp_dir("antigravity-absent");
        assert!(AntigravityDetector
            .detect(&Scan::quiet(home.path()))
            .is_empty());
    }
}
