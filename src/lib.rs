//! `reclaim`: a zero-dependency, memory-safe CLI that finds and safely reclaims disk space
//! from developer tool caches and AI coding agent worktree bloat.
//!
//! # Design
//!
//! - **No external crates.** Everything here is built on the standard library only, including
//!   the parallel directory walker, the CLI argument parser, and the `--json` output writer.
//! - **`#![forbid(unsafe_code)]`.** No `unsafe` block can ever be introduced anywhere in this
//!   crate without breaking the build. A tool whose entire purpose is deciding what to delete
//!   should be memory-safe by construction.
//! - **No hardcoded cache directory names.** The core insight behind [`detectors::gitignored`]
//!   is that a repository's own `.gitignore` already declares which of its directories are
//!   disposable (build output, hydrated sub-repos, whatever convention that repo uses). Rather
//!   than hardcoding names like `target` or `node_modules`, `reclaim` asks `git` itself.
//! - **Safety before speed.** Every candidate directory [`safety::assess`] produces is checked
//!   against the repository's own ignore rules and against currently running processes
//!   ([`activity`]) before it is ever shown as something `clean` would delete.
#![forbid(unsafe_code)]

pub mod activity;
pub mod cli;
pub mod detectors;
pub mod exclude;
pub mod format;
pub mod git;
pub mod json;
pub mod model;
pub mod parallel;
pub mod process;
pub mod progress;
pub mod safety;
pub mod scene;
#[cfg(test)]
pub mod testutil;
pub mod walk;
