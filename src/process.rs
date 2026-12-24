//! A timeout wrapper around [`std::process::Command`].
//!
//! `reclaim` shells out to `git` and `lsof` dozens or hundreds of times during a single scan of
//! a large `~/src` (one or more calls per repository found). `Command::output()` blocks until
//! the child process exits, with no timeout: a single pathological repository (a submodule
//! waiting on a credential prompt, a corrupt index, a hung filesystem) would silently freeze the
//! entire tool forever, with no way to tell what's wrong. A tool whose purpose is deciding what
//! is safe to delete must never be able to hang indefinitely on one bad input among many good
//! ones, so every external command `reclaim` runs goes through [`run_with_timeout`] instead.

use std::io::{self, Read};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

/// How often to poll a child process for completion while waiting for it to exit or time out.
const POLL_INTERVAL: Duration = Duration::from_millis(20);

/// The default ceiling for a single `git`/`lsof` invocation. Generous enough for `git clean
/// -ndX` on a genuinely large repository, short enough that one hung subprocess cannot stall an
/// entire scan unnoticed.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(20);

/// The captured result of a command that completed within its timeout.
#[derive(Debug)]
pub struct Output {
    pub status: ExitStatus,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

/// Run `command`, capturing stdout/stderr, and kill it if it has not exited within `timeout`.
///
/// Reads of stdout/stderr happen only after the child has exited, which is simpler than
/// streaming output as it arrives and is sufficient here: every command this crate runs (`git
/// clean -ndX`, `git status --porcelain`, `lsof +D`) produces at most a few hundred lines of
/// text, well under typical OS pipe buffer sizes, so the child cannot block on a full pipe
/// before `reclaim` gets a chance to read it.
pub fn run_with_timeout(mut command: Command, timeout: Duration) -> io::Result<Output> {
    command.stdout(Stdio::piped());
    command.stderr(Stdio::piped());
    let mut child = command.spawn()?;

    match wait_with_timeout(&mut child, timeout) {
        Some(status) => {
            let stdout = read_all(child.stdout.take());
            let stderr = read_all(child.stderr.take());
            Ok(Output {
                status,
                stdout,
                stderr,
            })
        }
        None => {
            // Timed out: make a best effort to clean up the child, but the timeout itself is
            // what matters to the caller, not whether the kill or reap succeeded.
            let _ = child.kill();
            let _ = child.wait();
            Err(io::Error::new(
                io::ErrorKind::TimedOut,
                format!("command timed out after {timeout:?}"),
            ))
        }
    }
}

fn wait_with_timeout(child: &mut Child, timeout: Duration) -> Option<ExitStatus> {
    let start = Instant::now();
    loop {
        if let Ok(Some(status)) = child.try_wait() {
            return Some(status);
        }
        if start.elapsed() >= timeout {
            return None;
        }
        std::thread::sleep(POLL_INTERVAL);
    }
}

fn read_all(pipe: Option<impl Read>) -> Vec<u8> {
    let mut buf = Vec::new();
    if let Some(mut pipe) = pipe {
        let _ = pipe.read_to_end(&mut buf);
    }
    buf
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn captures_output_of_a_fast_command() {
        let mut cmd = Command::new("echo");
        cmd.arg("hello");
        let output = run_with_timeout(cmd, Duration::from_secs(5)).unwrap();
        assert!(output.status.success());
        assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "hello");
    }

    #[test]
    fn captures_stderr_and_nonzero_exit() {
        let mut cmd = Command::new("sh");
        cmd.args(["-c", "echo oops >&2; exit 3"]);
        let output = run_with_timeout(cmd, Duration::from_secs(5)).unwrap();
        assert!(!output.status.success());
        assert_eq!(String::from_utf8_lossy(&output.stderr).trim(), "oops");
    }

    #[test]
    fn times_out_a_hanging_command_instead_of_blocking_forever() {
        let mut cmd = Command::new("sleep");
        cmd.arg("30");
        let start = Instant::now();
        let result = run_with_timeout(cmd, Duration::from_millis(200));
        let elapsed = start.elapsed();

        assert!(result.is_err());
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::TimedOut);
        // The whole point: this returns promptly, nowhere near the command's own 30s sleep.
        assert!(
            elapsed < Duration::from_secs(5),
            "took {elapsed:?}, expected well under 5s"
        );
    }
}
