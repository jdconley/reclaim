//! A small parallel filesystem walker, built only on `std`.
//!
//! This is *not* an attempt to out-perform purpose-built scanners like `dua-core`: those use
//! platform-specific unsafe syscalls (`getattrlistbulk` on macOS) and a lock-free work-stealing
//! deque to shave milliseconds off whole-disk scans. `reclaim`'s workload is different and much
//! smaller: a bounded list of known candidate directories, sized one at a time. A simple
//! shared-queue worker pool over safe `std::sync` primitives is more than fast enough for that,
//! and it keeps the `#![forbid(unsafe_code)]` guarantee intact.
//!
//! The design (a shared queue, an atomic pending-work counter, and a condvar to avoid busy-wait)
//! is a standard pattern, not a reimplementation of any specific crate's internals.

use std::collections::{HashMap, VecDeque};
use std::fs::{self, Metadata};
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::Duration;

/// A problem encountered while walking a subtree. Walking continues past errors so that one
/// unreadable directory doesn't prevent sizing the rest of a large tree.
#[derive(Debug, Clone)]
pub struct WalkError {
    pub path: PathBuf,
    pub message: String,
}

/// The result of recursively sizing a directory (or file).
#[derive(Debug, Clone, Default)]
pub struct SizeReport {
    /// What deleting the root would free, in bytes: the disk space its files take up, which for a
    /// sparse file is less than its length. A file that also has a hard link somewhere else, such
    /// as in pnpm's store, counts for nothing, since that link keeps the data. Symbolic links are
    /// never followed.
    pub bytes: u64,
    pub errors: Vec<WalkError>,
}

struct Shared {
    queue: Mutex<VecDeque<PathBuf>>,
    cvar: Condvar,
    pending: AtomicUsize,
    total_bytes: AtomicU64,
    live: Arc<AtomicU64>,
    /// How many of the links to a file with several have been seen, by device and inode.
    links: Mutex<HashMap<(u64, u64), u64>>,
    errors: Mutex<Vec<WalkError>>,
}

impl Shared {
    fn count(&self, file: &Metadata) {
        if file.nlink() > 1 {
            let mut links = match self.links.lock() {
                Ok(guard) => guard,
                Err(poisoned) => poisoned.into_inner(),
            };
            let seen = links.entry((file.dev(), file.ino())).or_default();
            *seen += 1;
            if *seen != file.nlink() {
                return;
            }
        }
        let bytes = on_disk(file);
        self.total_bytes.fetch_add(bytes, Ordering::Relaxed);
        self.live.fetch_add(bytes, Ordering::Relaxed);
    }
}

fn on_disk(file: &Metadata) -> u64 {
    // Always in units of 512 bytes, whatever the block size of the disk.
    file.blocks() * 512
}

/// Recursively compute how much space deleting `root` would free, which may be a file or a directory.
///
/// Uses up to `threads` worker threads (always at least one). Returns a [`SizeReport`] rather
/// than a plain integer because a partial result (with recorded errors) is more useful than a
/// hard failure when a candidate directory contains a handful of permission-denied entries.
///
/// `live` goes up by the same amount as the result while the walk is still running, so that sizing
/// one huge directory can show progress. It is only added to, never reset.
pub fn size_of(root: &Path, threads: usize, live: &Arc<AtomicU64>) -> io::Result<SizeReport> {
    let meta = fs::symlink_metadata(root)?;
    if !meta.is_dir() {
        let bytes = if meta.nlink() > 1 { 0 } else { on_disk(&meta) };
        live.fetch_add(bytes, Ordering::Relaxed);
        return Ok(SizeReport {
            bytes,
            errors: Vec::new(),
        });
    }

    let threads = threads.max(1);
    let shared = Arc::new(Shared {
        queue: Mutex::new(VecDeque::from([root.to_path_buf()])),
        cvar: Condvar::new(),
        pending: AtomicUsize::new(1),
        total_bytes: AtomicU64::new(0),
        live: Arc::clone(live),
        links: Mutex::default(),
        errors: Mutex::new(Vec::new()),
    });

    let handles: Vec<_> = (0..threads)
        .map(|_| {
            let shared = Arc::clone(&shared);
            thread::spawn(move || worker_loop(&shared))
        })
        .collect();
    for handle in handles {
        // A worker thread only ever returns normally; a panic here would indicate a bug in
        // this module, not in a detector or in user input, so there is nothing more useful to
        // do than let the join failure surface as an empty-ish result.
        let _ = handle.join();
    }

    let bytes = shared.total_bytes.load(Ordering::Relaxed);
    let errors = match shared.errors.lock() {
        Ok(guard) => guard.clone(),
        Err(poisoned) => poisoned.into_inner().clone(),
    };
    Ok(SizeReport { bytes, errors })
}

fn worker_loop(shared: &Shared) {
    loop {
        let next = pop_or_finish(shared);
        let Some(path) = next else { break };

        visit_directory(shared, &path);

        // This path is fully handled now (its children, if any, already incremented `pending`
        // for themselves before being queued, so decrementing here cannot race a child
        // decrementing to zero before it has even been queued).
        if shared.pending.fetch_sub(1, Ordering::SeqCst) == 1 {
            shared.cvar.notify_all();
        }
    }
}

/// Pop the next path to process, or `None` once no path is queued and no worker has
/// outstanding work (`pending == 0`), meaning the whole walk is complete.
fn pop_or_finish(shared: &Shared) -> Option<PathBuf> {
    let mut queue = match shared.queue.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };
    loop {
        if let Some(path) = queue.pop_front() {
            return Some(path);
        }
        if shared.pending.load(Ordering::SeqCst) == 0 {
            return None;
        }
        // Another worker is still processing an entry that might enqueue more work for us.
        // A short timeout is a safety net against any missed wakeup; the common case is a
        // prompt `notify_one`/`notify_all` from whichever worker changes the state we're
        // waiting on.
        let (guard, _timed_out) = match shared.cvar.wait_timeout(queue, Duration::from_millis(15)) {
            Ok(result) => result,
            Err(poisoned) => poisoned.into_inner(),
        };
        queue = guard;
    }
}

fn visit_directory(shared: &Shared, path: &Path) {
    let entries = match fs::read_dir(path) {
        Ok(entries) => entries,
        Err(err) => {
            push_error(shared, path, &err);
            return;
        }
    };

    for entry in entries {
        let entry = match entry {
            Ok(entry) => entry,
            Err(err) => {
                push_error(shared, path, &err);
                continue;
            }
        };

        // `DirEntry::metadata` does not follow symlinks (it is an `lstat`, not a `stat`), so a
        // symlink is reported as itself rather than as whatever it points to.
        let metadata = match entry.metadata() {
            Ok(metadata) => metadata,
            Err(err) => {
                push_error(shared, &entry.path(), &err);
                continue;
            }
        };

        if metadata.is_dir() {
            shared.pending.fetch_add(1, Ordering::SeqCst);
            {
                let mut queue = match shared.queue.lock() {
                    Ok(guard) => guard,
                    Err(poisoned) => poisoned.into_inner(),
                };
                queue.push_back(entry.path());
            }
            shared.cvar.notify_one();
        } else {
            shared.count(&metadata);
        }
    }
}

fn push_error(shared: &Shared, path: &Path, err: &io::Error) {
    let mut errors = match shared.errors.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };
    errors.push(WalkError {
        path: path.to_path_buf(),
        message: err.to_string(),
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::temp_dir;

    fn write(path: &Path, length: usize) {
        use std::io::Write;
        let mut file = fs::File::create(path).unwrap();
        file.write_all(&vec![1u8; length]).unwrap();
        // Some file systems only settle how much space a file takes once it is written out.
        file.sync_all().unwrap();
    }

    fn used(path: &Path) -> u64 {
        fs::metadata(path).unwrap().blocks() * 512
    }

    #[test]
    fn sizes_a_single_file() {
        let dir = temp_dir("walk-single-file");
        let file = dir.path().join("a.txt");
        write(&file, 11);

        let report = size_of(&file, 2, &Arc::default()).unwrap();
        assert_eq!(report.bytes, used(&file));
        assert!(report.bytes >= 11);
        assert!(report.errors.is_empty());
    }

    #[test]
    fn sums_nested_directories() {
        let dir = temp_dir("walk-nested");
        fs::create_dir_all(dir.path().join("a/b/c")).unwrap();
        let files = ["a/one.bin", "a/b/two.bin", "a/b/c/three.bin"].map(|f| dir.path().join(f));
        for (file, length) in files.iter().zip([100, 25_000, 7]) {
            write(file, length);
        }

        let live = Arc::new(AtomicU64::new(1));
        let report = size_of(dir.path(), 4, &live).unwrap();
        assert_eq!(report.bytes, files.iter().map(|f| used(f)).sum::<u64>());
        assert!(report.bytes >= 100 + 25_000 + 7);
        assert_eq!(live.load(Ordering::Relaxed), 1 + report.bytes);
        assert!(report.errors.is_empty());
    }

    #[test]
    fn counts_only_what_deleting_would_free() {
        let dir = temp_dir("walk-freed");
        let root = dir.path().join("node_modules");
        fs::create_dir_all(root.join("sub")).unwrap();

        // Also in a store outside the folder: deleting this link frees nothing.
        write(&dir.path().join("store"), 50_000);
        fs::hard_link(dir.path().join("store"), root.join("shared")).unwrap();
        // Every link is in the folder: counts, but once.
        write(&root.join("twice"), 9_000);
        fs::hard_link(root.join("twice"), root.join("sub/twice")).unwrap();
        // A file with a hole takes less space than its length.
        let sparse = fs::File::create(root.join("sparse")).unwrap();
        sparse.set_len(1 << 30).unwrap();

        let report = size_of(&root, 4, &Arc::default()).unwrap();
        let expected = used(&root.join("twice")) + used(&root.join("sparse"));
        assert_eq!(report.bytes, expected);
        assert!(report.bytes < 1 << 20);
        let shared = size_of(&root.join("shared"), 1, &Arc::default()).unwrap();
        assert_eq!(shared.bytes, 0);
    }

    #[test]
    fn single_thread_matches_multi_thread() {
        let dir = temp_dir("walk-thread-parity");
        for i in 0..20 {
            fs::create_dir_all(dir.path().join(format!("d{i}"))).unwrap();
            write(&dir.path().join(format!("d{i}/f.bin")), i * 3000 + 1);
        }

        let single = size_of(dir.path(), 1, &Arc::default()).unwrap();
        let multi = size_of(dir.path(), 8, &Arc::default()).unwrap();
        assert_eq!(single.bytes, multi.bytes);
    }

    #[test]
    fn empty_directory_is_zero() {
        let dir = temp_dir("walk-empty");
        let report = size_of(dir.path(), 3, &Arc::default()).unwrap();
        assert_eq!(report.bytes, 0);
        assert!(report.errors.is_empty());
    }
}
