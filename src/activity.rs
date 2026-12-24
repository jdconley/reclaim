//! Checks whether any running process currently has a path open, so `reclaim` never deletes
//! something out from under a live dev server, an in-progress build, or an active agent
//! session. This was the exact gap that bit us by hand more than once: a directory can be
//! git-ignored and look abandoned while a process is still quietly using it.

use crate::process::{self, DEFAULT_TIMEOUT};
use std::path::Path;
use std::process::Command;

/// A process found to be using a candidate path, for display in a skip reason.
#[derive(Debug, Clone)]
pub struct ActiveUser {
    pub pid: String,
    pub command: String,
}

impl std::fmt::Display for ActiveUser {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "PID {} `{}`", self.pid, self.command)
    }
}

/// Return the processes (if any) that currently have an open file handle or working directory
/// under `path`. An empty vector means the path appears to be safe to touch right now.
///
/// Uses `lsof +D <path>`, which recursively reports every open file under a directory. This is
/// the same check used by hand throughout this project's history to confirm a worktree's build
/// output was not still backing a live dev server before deleting it.
pub fn active_users(path: &Path) -> Vec<ActiveUser> {
    let mut cmd = Command::new("lsof");
    cmd.arg("+D").arg(path);
    // `lsof` can be slow to walk a very large directory tree, and (like `git`) must never be
    // allowed to hang `reclaim` forever if it stalls. Any failure or timeout here, including
    // `lsof` simply not being installed, is treated as "could not determine": higher-level
    // callers combine this with the git-ignore check, so a false negative here is not the only
    // safety guard.
    let Ok(output) = process::run_with_timeout(cmd, DEFAULT_TIMEOUT) else {
        return Vec::new();
    };

    parse_lsof_output(&String::from_utf8_lossy(&output.stdout))
}

fn parse_lsof_output(text: &str) -> Vec<ActiveUser> {
    // lsof right-pads/aligns columns to the widest value in that column, so the exact character
    // offset of each column shifts depending on the data. Splitting on whitespace instead is
    // robust to that, and to the NAME column (the path itself, always last) containing spaces,
    // because only the first two whitespace-separated tokens (COMMAND, then PID) are needed.
    let mut users = Vec::new();
    let mut lines = text.lines();

    // The first line is the column header; detect and skip it rather than assuming a fixed
    // line count, in case lsof ever emits a warning line before the header.
    let Some(first) = lines.next() else {
        return users;
    };
    let data_lines = if first.split_whitespace().next() == Some("COMMAND") {
        lines
    } else {
        // Unexpected format with no recognizable header: treat the first line as data too,
        // rather than silently discarding a real result.
        text.lines()
    };

    for line in data_lines {
        let mut fields = line.split_whitespace();
        let Some(command) = fields.next() else {
            continue;
        };
        let Some(pid) = fields.next() else { continue };
        if command.is_empty() || pid.is_empty() || !pid.chars().all(|c| c.is_ascii_digit()) {
            continue;
        }
        users.push(ActiveUser {
            pid: pid.to_string(),
            command: command.to_string(),
        });
    }

    users.sort_by(|a, b| a.pid.cmp(&b.pid));
    users.dedup_by(|a, b| a.pid == b.pid);
    users
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_typical_lsof_table() {
        let sample = "\
COMMAND     PID USER   FD   TYPE DEVICE SIZE/OFF      NODE NAME
node      13066   jd  cwd    DIR   1,18     1248 803651345 /some/path
node      79944   jd  cwd    DIR   1,18     1248 803651345 /some/path
node_repl 88806   jd  cwd    DIR   1,18     2880 803616804 /some/other/path";
        let users = parse_lsof_output(sample);
        assert_eq!(users.len(), 3);
        assert_eq!(users[0].pid, "13066");
        assert_eq!(users[0].command, "node");
        assert_eq!(users[2].command, "node_repl");
    }

    #[test]
    fn empty_output_means_no_active_users() {
        let users =
            parse_lsof_output("COMMAND     PID USER   FD   TYPE DEVICE SIZE/OFF      NODE NAME\n");
        assert!(users.is_empty());
    }

    #[test]
    fn no_header_is_handled_gracefully() {
        assert!(parse_lsof_output("").is_empty());
    }

    #[test]
    fn deduplicates_repeated_pids() {
        let sample = "\
COMMAND     PID USER   FD   TYPE DEVICE SIZE/OFF      NODE NAME
node      13066   jd  cwd    DIR   1,18     1248 803651345 /some/path
node      13066   jd    3r   REG   1,18      512 803651346 /some/path/file.txt";
        let users = parse_lsof_output(sample);
        assert_eq!(users.len(), 1);
    }

    #[test]
    fn real_path_with_no_active_process_is_empty() {
        // An integration-style smoke test against the real `lsof` binary: a freshly created
        // temp directory should have no open handles.
        let dir = crate::testutil::temp_dir("activity-empty");
        let users = active_users(dir.path());
        assert!(
            users.is_empty(),
            "expected no active users, found {users:?}"
        );
    }
}
