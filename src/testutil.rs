//! A tiny RAII temporary-directory helper for tests, so the test suite does not need the
//! `tempfile` crate (or any crate) to stay within `reclaim`'s zero-dependency policy.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

static COUNTER: AtomicU64 = AtomicU64::new(0);

/// A directory under the system temp dir that is recursively removed when it is dropped.
pub struct TempDir {
    path: PathBuf,
}

impl TempDir {
    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

/// Create a fresh, empty temporary directory whose name is prefixed with `label` (purely to
/// make a failed test's leftovers, if cleanup is ever interrupted, easy to identify).
pub fn temp_dir(label: &str) -> TempDir {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let unique = COUNTER.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let path = std::env::temp_dir().join(format!("reclaim-test-{label}-{pid}-{nanos}-{unique}"));
    fs::create_dir_all(&path).expect("failed to create temp dir for test");
    TempDir { path }
}
