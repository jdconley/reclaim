//! Category detectors: each one looks at a well-known location and proposes
//! [`crate::model::Candidate`] directories. A detector only ever *proposes*; every candidate
//! still passes through [`crate::safety::assess`] before `reclaim` will call it cleanable.

pub mod antigravity;
pub mod caches;
pub mod gitignored;
pub mod xcode;

use crate::exclude::Exclusions;
use crate::model::Candidate;
use crate::progress::Progress;
use crate::safety::RepoContext;
use std::path::Path;

/// One candidate paired with the safety context it needs to be assessed with.
pub struct Detection {
    pub candidate: Candidate,
    pub context: RepoContext,
}

/// What a detector gets to work with.
pub struct Scan<'a> {
    /// The user's home directory.
    pub home: &'a Path,
    /// Folders not to look into. The CLI also filters what detectors return, so honoring this
    /// only saves a detector time.
    pub exclusions: &'a Exclusions,
    pub progress: &'a Progress,
}

#[cfg(test)]
impl<'a> Scan<'a> {
    /// Nothing excluded and nothing displayed.
    pub fn quiet(home: &'a Path) -> Self {
        Self {
            home,
            exclusions: Box::leak(Box::default()),
            progress: Box::leak(Box::new(Progress::hidden())),
        }
    }
}

/// A category of disposable disk usage `reclaim` knows how to find.
pub trait Detector {
    /// Short, stable, lowercase-with-hyphens identifier, used for `--category` filtering and
    /// matched against each [`Candidate::category`] it produces.
    fn name(&self) -> &'static str;
    /// One sentence explaining what this detector looks for and why it's considered safe,
    /// shown by `reclaim categories`.
    fn description(&self) -> &'static str;
    /// Find candidates under the user's home directory. Detectors are expected to be
    /// cheap to run (metadata-only traversal and a handful of subprocess calls); the expensive
    /// part, recursively sizing each candidate, happens afterward in the CLI layer.
    fn detect(&self, scan: &Scan) -> Vec<Detection>;
}

/// Every built-in detector, in the order `reclaim categories` and `reclaim scan` present them.
pub fn all() -> Vec<Box<dyn Detector>> {
    vec![
        Box::new(caches::PackageCacheDetector),
        Box::new(xcode::XcodeDetector),
        Box::new(antigravity::AntigravityDetector),
        Box::new(gitignored::GitignoredDetector),
    ]
}

/// Look up a single detector by its [`Detector::name`], for `--category` filtering.
pub fn by_name(name: &str) -> Option<Box<dyn Detector>> {
    all().into_iter().find(|detector| detector.name() == name)
}
