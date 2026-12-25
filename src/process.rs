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
use std::thread::JoinHandle;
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
/// Both pipes are drained on their own threads while the child runs. Reading only after exit would
/// deadlock any command that prints more than a pipe buffer (as little as 16 KB on macOS): the
/// child blocks writing, never exits, and is then killed as if it had hung.
pub fn run_with_timeout(mut command: Command, timeout: Duration) -> io::Result<Output> {
    command.stdin(Stdio::null());
    command.stdout(Stdio::piped());
    command.stderr(Stdio::piped());
    let mut child = command.spawn()?;
    let stdout = read_in_background(child.stdout.take());
    let stderr = read_in_background(child.stderr.take());

    match wait_with_timeout(&mut child, timeout) {
        Some(status) => Ok(Output {
            status,
            stdout: finish_reading(stdout)?,
            stderr: finish_reading(stderr)?,
        }),
        None => {
            // Timed out: make a best effort to clean up the child, but the timeout itself is
            // what matters to the caller, not whether the kill or reap succeeded. The reader
            // threads are left to end by themselves, since a grandchild may still hold the pipe.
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

type Reader = JoinHandle<io::Result<Vec<u8>>>;

fn read_in_background(pipe: Option<impl Read + Send + 'static>) -> Reader {
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(mut pipe) = pipe {
            pipe.read_to_end(&mut buf)?;
        }
        Ok(buf)
    })
}

/// A failed read is an error, never a short result: truncated output could hide an active process
/// or an uncommitted change.
fn finish_reading(reader: Reader) -> io::Result<Vec<u8>> {
    reader
        .join()
        .unwrap_or_else(|_| Err(io::Error::other("output reader panicked")))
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
    fn captures_output_larger_than_a_pipe_buffer() {
        let mut cmd = Command::new("sh");
        cmd.args([
            "-c",
            "head -c 1000000 /dev/zero; head -c 1000000 /dev/zero >&2",
        ]);
        let output = run_with_timeout(cmd, Duration::from_secs(10)).unwrap();
        assert_eq!(output.stdout.len(), 1_000_000);
        assert_eq!(output.stderr.len(), 1_000_000);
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
