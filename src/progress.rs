//! What a run is doing right now, and the thread that shows it.
//!
//! The scan reports to a [`Progress`]; [`crate::scene`] decides what that looks like. The display
//! goes to stderr and only when that is a terminal, so scripts, pipes, and `--json` never see it.
//!
//! Ctrl-C cannot be caught without a dependency or `unsafe`, and it can cut a frame off anywhere.
//! So a frame never changes a terminal mode (hidden cursor, no line wrap, alternate screen), not
//! even briefly: whatever it turned on could stay on in the user's shell.

use crate::scene::{Scene, View};
use std::io::{IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

const FRAME: Duration = Duration::from_millis(80);
/// A scan that is over sooner than this shows nothing, rather than a flash.
const DELAY: Duration = Duration::from_millis(200);
/// How long one item has to take before the display singles it out as the thing being waited for.
const SLOW: Duration = Duration::from_secs(3);
/// How many frames go by between checks for a resized terminal.
const FRAMES_PER_RESIZE_CHECK: u64 = 12;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    Caches,
    Repos,
    Ignored,
    Safety,
    Weigh,
    Delete,
}

struct State {
    home: PathBuf,
    plan: Vec<Stage>,
    started: Instant,
    stop: AtomicBool,
    done: AtomicUsize,
    tally: Arc<AtomicU64>,
    now: Mutex<Now>,
}

/// The parts that change together.
struct Now {
    stage: Stage,
    total: Option<usize>,
    /// The path most recently started on.
    latest: PathBuf,
    /// Paths being worked on, oldest first.
    active: Vec<(PathBuf, Instant)>,
    /// Lines to print above the picture.
    warnings: Vec<String>,
}

pub struct Progress {
    state: Arc<State>,
    /// `None` when nothing is displayed.
    display: Mutex<Option<JoinHandle<()>>>,
    live: bool,
}

/// One item being worked on, until dropped.
pub struct Work<'a> {
    progress: &'a Progress,
    item: Option<(PathBuf, Instant)>,
}

impl Drop for Work<'_> {
    fn drop(&mut self) {
        self.progress.state.done.fetch_add(1, Ordering::Relaxed);
        if let Some(item) = &self.item {
            self.progress.state.now().active.retain(|a| a != item);
        }
    }
}

impl State {
    fn now(&self) -> MutexGuard<'_, Now> {
        match self.now.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        }
    }

    fn view(&self) -> View {
        let now = self.now();
        let slow = now.active.first().filter(|(_, at)| at.elapsed() > SLOW);
        let path = slow.map_or(&now.latest, |(path, _)| path);
        View {
            stage: now.stage,
            step: self
                .plan
                .iter()
                .position(|stage| *stage == now.stage)
                .map_or(1, |index| index + 1),
            steps: self.plan.len(),
            done: self.done.load(Ordering::Relaxed),
            total: now.total,
            tally: self.tally.load(Ordering::Relaxed),
            path: match path.strip_prefix(&self.home) {
                Ok(rest) => format!("~/{}", rest.display()),
                Err(_) => path.display().to_string(),
            },
            waiting: slow.map(|(_, at)| at.elapsed()),
            elapsed: self.started.elapsed(),
        }
    }
}

impl Progress {
    /// Show progress if stderr is a terminal that can.
    pub fn start(home: &Path, plan: Vec<Stage>) -> Self {
        let capable = std::env::var_os("TERM").is_some_and(|term| term != "dumb");
        let mut progress = Self::new(home, plan);
        if capable && std::io::stderr().is_terminal() {
            progress.live = true;
            let state = Arc::clone(&progress.state);
            progress.display = Mutex::new(Some(thread::spawn(move || display(&state))));
        }
        progress
    }

    /// Show nothing.
    pub fn hidden() -> Self {
        Self::new(Path::new(""), Vec::new())
    }

    fn new(home: &Path, plan: Vec<Stage>) -> Self {
        let state = State {
            home: home.to_path_buf(),
            started: Instant::now(),
            stop: AtomicBool::new(false),
            done: AtomicUsize::new(0),
            tally: Arc::default(),
            now: Mutex::new(Now {
                stage: plan.first().copied().unwrap_or(Stage::Caches),
                total: None,
                latest: PathBuf::new(),
                active: Vec::new(),
                warnings: Vec::new(),
            }),
            plan,
        };
        Self {
            state: Arc::new(state),
            display: Mutex::new(None),
            live: false,
        }
    }

    /// Begin a stage of `total` items, if that is known. Starts both counters over.
    pub fn stage(&self, stage: Stage, total: Option<usize>) {
        let mut now = self.state.now();
        if now.stage != stage {
            self.state.done.store(0, Ordering::Relaxed);
            self.state.tally.store(0, Ordering::Relaxed);
            now.latest = PathBuf::new();
        }
        now.stage = stage;
        now.total = total;
    }

    /// Begin one item of the stage. It counts as done when the result is dropped.
    pub fn work(&self, path: &Path) -> Work<'_> {
        let item = self.live.then(|| (path.to_path_buf(), Instant::now()));
        if let Some(item) = &item {
            let mut now = self.state.now();
            now.latest.clone_from(&item.0);
            now.active.push(item.clone());
        }
        Work {
            progress: self,
            item,
        }
    }

    /// Mention a path that is not worth counting.
    pub fn glance(&self, path: &Path) {
        if self.live {
            self.state.now().latest = path.to_path_buf();
        }
    }

    /// Add to the big number.
    pub fn add(&self, amount: u64) {
        self.state.tally.fetch_add(amount, Ordering::Relaxed);
    }

    /// The big number itself, for code that adds to it directly.
    pub fn tally(&self) -> &Arc<AtomicU64> {
        &self.state.tally
    }

    /// Print a line to stderr without garbling the picture.
    pub fn warn(&self, line: String) {
        if self.live {
            self.state.now().warnings.push(line);
        } else {
            eprintln!("{line}");
        }
    }

    /// Take the picture off the screen. Later calls do nothing.
    pub fn finish(&self) {
        let handle = match self.display.lock() {
            Ok(mut display) => display.take(),
            Err(poisoned) => poisoned.into_inner().take(),
        };
        if let Some(handle) = handle {
            self.state.stop.store(true, Ordering::Relaxed);
            handle.thread().unpark();
            let _ = handle.join();
        }
    }

    /// The closing picture, for a run that was displayed and found something.
    pub fn finale(&self, deleted: bool, folders: usize, bytes: u64) {
        if self.live && folders > 0 {
            let (columns, _) = terminal_size();
            let lines = Scene::new().finale(
                deleted,
                folders,
                bytes,
                self.state.started.elapsed(),
                columns,
            );
            let mut out = String::from("\n");
            for line in lines {
                out.push_str(&line);
                out.push('\n');
            }
            let _ = std::io::stderr().write_all(out.as_bytes());
        }
    }
}

impl Drop for Progress {
    fn drop(&mut self) {
        self.finish();
    }
}

fn display(state: &State) {
    let mut scene = Scene::new();
    let mut size = terminal_size();
    let mut drawn = 0;
    thread::park_timeout(DELAY);
    for frame in 1.. {
        let stopping = state.stop.load(Ordering::Relaxed);
        if frame % FRAMES_PER_RESIZE_CHECK == 0 {
            size = terminal_size();
        }
        let warnings = std::mem::take(&mut state.now().warnings);
        let picture = if stopping {
            Vec::new()
        } else {
            scene.frame(&state.view(), size.0, size.1)
        };

        // Draw over the previous frame and clear only what is left of it. Clearing first flickers.
        let mut out = String::new();
        if drawn > 0 {
            out.push_str(&format!("\r\x1b[{drawn}A"));
        }
        for line in warnings.iter().chain(&picture) {
            out.push_str(line);
            out.push_str("\x1b[K\n");
        }
        out.push_str("\x1b[J");
        let _ = std::io::stderr().write_all(out.as_bytes());
        drawn = picture.len();

        if stopping {
            return;
        }
        thread::park_timeout(FRAME);
    }
}

/// Columns and rows. The standard library cannot ask the terminal, but `stty` can.
fn terminal_size() -> (usize, usize) {
    let ask = || {
        let output = Command::new("stty")
            .arg("size")
            .stdin(std::io::stderr())
            .stderr(Stdio::null())
            .output()
            .ok()?;
        let text = String::from_utf8(output.stdout).ok()?;
        let (rows, columns) = text.trim().split_once(' ')?;
        let size = (columns.parse().ok()?, rows.parse().ok()?);
        (size.0 > 0 && size.1 > 0).then_some(size)
    };
    ask().unwrap_or((80, 24))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_work_and_starts_over_with_each_stage() {
        let progress = Progress::new(Path::new("/home"), vec![Stage::Safety, Stage::Weigh]);
        progress.stage(Stage::Safety, Some(2));
        drop(progress.work(Path::new("/home/a")));
        progress.add(5);
        let view = progress.state.view();
        assert_eq!((view.step, view.steps), (1, 2));
        assert_eq!((view.done, view.total, view.tally), (1, Some(2), 5));

        progress.stage(Stage::Weigh, Some(1));
        let view = progress.state.view();
        assert_eq!((view.step, view.done, view.tally), (2, 0, 0));
    }

    #[test]
    fn points_at_the_item_everything_is_waiting_for() {
        let mut progress = Progress::new(Path::new("/home"), vec![Stage::Safety]);
        progress.live = true;
        let _slow = progress.work(Path::new("/home/slow"));
        let _quick = progress.work(Path::new("/elsewhere/quick"));
        assert_eq!(progress.state.view().path, "/elsewhere/quick");

        progress.state.now().active[0].1 -= SLOW * 2;
        let view = progress.state.view();
        assert_eq!(view.path, "~/slow");
        assert!(view.waiting.is_some());
    }
}
