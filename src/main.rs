//! `reclaim`: a zero-dependency, memory-safe CLI that finds and safely reclaims disk space
//! from developer tool caches and AI coding agent worktree bloat.
#![forbid(unsafe_code)]

use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().collect();
    reclaim::cli::run(&args)
}
