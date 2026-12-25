//! Checks whether any running process currently has a path open, so `reclaim` never deletes
//! something out from under a live dev server, an in-progress build, or an active agent
//! session. This was the exact gap that bit us by hand more than once: a directory can be
//! git-ignored and look abandoned while a process is still quietly using it.
//!
//! One `lsof` run lists every file the user's processes have open, and each candidate is then
//! looked up in that snapshot. The alternative, `lsof +D <path>` per candidate, makes `lsof` walk
//! the whole candidate tree, which on multi-gigabyte directories routinely exceeds any sensible
//! timeout.
//!
//! This check **fails closed**: if the snapshot could not be taken, nothing is reported as unused.
//! For caches outside any repository it is the only safety check there is.

use crate::process::{self, DEFAULT_TIMEOUT};
use std::collections::BTreeMap;
use std::ops::Bound;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::process::Command;

/// A process found to be using a candidate path, for display in a skip reason.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveUser {
    pub pid: String,
    pub command: String,
}

impl std::fmt::Display for ActiveUser {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "PID {} `{}`", self.pid, self.command)
    }
}

/// Every path open in some process at one moment, or the reason that could not be determined.
pub struct OpenFiles {
    by_path: Result<BTreeMap<Vec<u8>, ActiveUser>, String>,
}

impl OpenFiles {
    pub fn capture() -> Self {
        Self::capture_with("lsof")
    }

    fn capture_with(program: &str) -> Self {
        let mut cmd = Command::new(program);
        // -n/-P: no DNS or port-name lookups. -w: no warnings. -F pcn: one field per line.
        cmd.args(["-n", "-P", "-w", "-F", "pcn"]);
        let by_path = process::run_with_timeout(cmd, DEFAULT_TIMEOUT)
            .map_err(|err| format!("could not list open files with lsof: {err}"))
            .and_then(|output| {
                let (by_path, saw_self) = parse(&output.stdout, &std::process::id().to_string());
                // lsof's exit status is nonzero for harmless reasons, so it proves nothing. This
                // process always has files open; if lsof did not see them, its output is unusable.
                if saw_self {
                    Ok(by_path)
                } else {
                    Err("lsof returned an incomplete list of open files".to_string())
                }
            });
        Self { by_path }
    }

    /// The process using `path` or anything beneath it, `None` if there is none, or an error if
    /// that could not be determined. Callers must treat an error as "not safe".
    pub fn user_of(&self, path: &Path) -> Result<Option<&ActiveUser>, String> {
        let by_path = self.by_path.as_ref().map_err(Clone::clone)?;
        // lsof reports fully resolved paths (`/private/tmp`, not `/tmp`).
        let path = std::fs::canonicalize(path).map_err(|err| err.to_string())?;
        let mut key = path.as_os_str().as_bytes().to_vec();
        if let Some(user) = by_path.get(&key) {
            return Ok(Some(user));
        }
        key.push(b'/');
        Ok(by_path
            .range::<[u8], _>((Bound::Included(key.as_slice()), Bound::Unbounded))
            .next()
            .filter(|(open, _)| open.starts_with(&key))
            .map(|(_, user)| user))
    }
}

/// Parse `lsof -F pcn` output: a `p<pid>` line, a `c<command>` line, then an `n<name>` line per
/// open file. Also reports whether `own_pid` appeared.
fn parse(output: &[u8], own_pid: &str) -> (BTreeMap<Vec<u8>, ActiveUser>, bool) {
    let mut by_path = BTreeMap::new();
    let mut saw_self = false;
    let mut user = ActiveUser {
        pid: String::new(),
        command: String::new(),
    };
    for line in output.split(|b| *b == b'\n') {
        let Some((tag, value)) = line.split_first() else {
            continue;
        };
        match tag {
            b'p' => {
                user.pid = String::from_utf8_lossy(value).into_owned();
                user.command.clear();
                saw_self |= user.pid == own_pid;
            }
            b'c' => user.command = String::from_utf8_lossy(value).into_owned(),
            b'n' if value.starts_with(b"/") => {
                by_path.insert(unescape(value), user.clone());
            }
            _ => {}
        }
    }
    (by_path, saw_self)
}

/// Undo lsof's escaping of bytes it considers unprintable (`\xc3`, `\n`, `\\`, ...), which in a
/// non-UTF-8 locale includes every non-ASCII character.
fn unescape(name: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(name.len());
    let mut rest = name;
    while let Some((&byte, tail)) = rest.split_first() {
        rest = tail;
        if byte != b'\\' {
            out.push(byte);
            continue;
        }
        let hex = tail
            .strip_prefix(b"x")
            .and_then(|t| t.get(..2))
            .and_then(|digits| std::str::from_utf8(digits).ok())
            .and_then(|digits| u8::from_str_radix(digits, 16).ok());
        if let Some(value) = hex {
            out.push(value);
            rest = &tail[3..];
            continue;
        }
        let simple = match tail.first() {
            Some(b'\\') => Some(b'\\'),
            Some(b'b') => Some(8),
            Some(b'f') => Some(12),
            Some(b'n') => Some(b'\n'),
            Some(b'r') => Some(b'\r'),
            Some(b't') => Some(b'\t'),
            _ => None,
        };
        match simple {
            Some(value) => {
                out.push(value);
                rest = &tail[1..];
            }
            None => out.push(byte),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::temp_dir;
    use std::fs::{self, File};

    const SAMPLE: &[u8] =
        b"p10\ncnode\nfcwd\nn/work/app\nf3\nn/work/app/x y.txt\nn*:8080\np20\ncvim\nn/work/m\\xc3\\xbc\n";

    #[test]
    fn parses_processes_paths_and_escapes() {
        let (by_path, saw_self) = parse(SAMPLE, "20");
        assert!(saw_self);
        assert_eq!(by_path.len(), 3, "the socket is not a path");
        assert_eq!(by_path[&b"/work/app/x y.txt"[..]].command, "node");
        assert_eq!(by_path["/work/mü".as_bytes()].pid, "20");
        assert!(!parse(SAMPLE, "99").1);
        assert!(!parse(b"", "99").1);
    }

    #[test]
    fn unescapes_only_real_escapes() {
        assert_eq!(unescape(br"/a\\b\tc\xzz\q\"), b"/a\\b\tc\\xzz\\q\\");
    }

    #[test]
    fn finds_users_of_nested_files_but_not_of_similarly_named_siblings() {
        let dir = temp_dir("activity-nested");
        for name in ["app/deep/er", "app-other", "ap"] {
            fs::create_dir_all(dir.path().join(name)).unwrap();
        }
        let _held = File::create(dir.path().join("app/deep/er/über.log")).unwrap();

        let open = OpenFiles::capture();
        let user = open.user_of(&dir.path().join("app")).unwrap().unwrap();
        assert_eq!(user.pid, std::process::id().to_string());
        let held_file = dir.path().join("app/deep/er/über.log");
        assert!(open.user_of(&held_file).unwrap().is_some());
        assert_eq!(open.user_of(&dir.path().join("app-other")), Ok(None));
        assert_eq!(open.user_of(&dir.path().join("ap")), Ok(None));
    }

    #[test]
    fn fails_closed_when_lsof_is_missing_or_useless() {
        let dir = temp_dir("activity-fail-closed");
        for program in ["reclaim-no-such-program", "true"] {
            let open = OpenFiles::capture_with(program);
            assert!(open.user_of(dir.path()).is_err(), "{program}");
        }
    }
}
