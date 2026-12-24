//! Shared data types passed between detectors, the safety pipeline, and the CLI.

use std::path::PathBuf;

/// A directory a [`crate::detectors::Detector`] believes is disposable, before any safety
/// check has run against it.
#[derive(Debug, Clone)]
pub struct Candidate {
    /// Absolute path to the directory (or, for Docker, a symbolic marker path).
    pub path: PathBuf,
    /// Short machine-stable name of the category that produced this candidate, e.g.
    /// `"gitignored"`, `"xcode-derived-data"`, `"docker"`.
    pub category: &'static str,
    /// Human-readable explanation of *why* this candidate is believed disposable, shown to the
    /// user so a deletion is never a surprise.
    pub reason: String,
}

impl Candidate {
    pub fn new(path: PathBuf, category: &'static str, reason: impl Into<String>) -> Self {
        Self {
            path,
            category,
            reason: reason.into(),
        }
    }
}

/// Why a candidate was excluded from cleanup, kept distinct from "safe to delete" so a user
/// always sees *why* something was skipped rather than having it silently disappear.
#[derive(Debug, Clone)]
pub enum SkipReason {
    /// A process currently has an open file handle or working directory under this path.
    InUse(String),
    /// The path is not covered by the containing repository's own ignore rules.
    NotIgnored,
    /// The containing repository has other uncommitted changes that touch this path.
    NotClean(String),
    /// The path could not be inspected (permission denied, vanished mid-scan, etc).
    Inspection(String),
}

impl std::fmt::Display for SkipReason {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SkipReason::InUse(detail) => write!(f, "in use ({detail})"),
            SkipReason::NotIgnored => write!(f, "not declared disposable by the repo's .gitignore"),
            SkipReason::NotClean(detail) => write!(f, "repo has uncommitted changes ({detail})"),
            SkipReason::Inspection(detail) => write!(f, "could not inspect ({detail})"),
        }
    }
}

/// The result of running the safety pipeline on one [`Candidate`]: either it is safe to show
/// as cleanable, or it is skipped with an explicit, user-visible reason.
#[derive(Debug, Clone)]
pub enum Verdict {
    Safe,
    Skip(SkipReason),
}

/// A candidate after the safety pipeline and sizing have both run: what `reclaim scan` and
/// `reclaim clean` actually operate on and display.
#[derive(Debug, Clone)]
pub struct Finding {
    pub candidate: Candidate,
    pub verdict: Verdict,
    /// Apparent size in bytes, when it was possible to compute one.
    pub bytes: Option<u64>,
}

impl Finding {
    pub fn is_safe(&self) -> bool {
        matches!(self.verdict, Verdict::Safe)
    }
}
