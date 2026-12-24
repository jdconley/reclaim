# reclaim

A zero-dependency, memory-safe Rust CLI that finds and safely reclaims disk space from developer
tool caches and AI coding agent worktree bloat.

## Why this exists

Running multiple coding agents (Codex, Claude Code, a remote T3 instance, Conductor, Antigravity)
against the same large monorepo has a quiet failure mode: every worktree one of them creates
independently re-hydrates or rebuilds its own copy of whatever that repo's own build/cache
convention is. One repo's convention might be a `.context/` client-repo hydration cache; another
might just be a Rust `target/` or a Node `node_modules/`. Multiplied across dozens of worktrees,
this silently consumes hundreds of gigabytes, and general-purpose disk usage tools (`du`, `dust`,
`ncdu`, GUI tools like Leech or WizTree) are good at finding *that something is large*, but none
of them know which large directories are actually safe to delete, or whether a live process is
still quietly using one.

`reclaim` is the tool version of the manual process that kept working: confirm a directory is
declared disposable by the repository's own `.gitignore`, confirm the repository has no other
uncommitted changes, confirm no running process has it open, and only then call it cleanable.

## What makes this different

- **No hardcoded cache directory names.** The core detector (`gitignored`) never guesses based on
  a name like `target`, `node_modules`, or any particular repo's own convention. It asks `git`
  itself, via `git clean -ndX`, which paths a repository has already declared both ignored and
  untracked. Whatever a repo calls its disposable output, this finds it.
- **Active-use aware.** Every candidate is checked with `lsof +D <path>` before it is ever shown
  as cleanable. A directory that is git-ignored and clean can still be skipped because a dev
  server or an agent session currently has it open.
- **Applied where it matters most.** The `gitignored` detector runs across known AI-agent harness
  worktree roots (`~/.codex/worktrees`, `~/.t3/worktrees`, `~/.conductor`, `~/src`), since that is
  where this kind of unattended duplication accumulates.
- **Zero dependencies, `#![forbid(unsafe_code)]`.** Everything here, including the parallel
  directory walker, the JSON reader/writer, and the CLI argument parser, is built on the Rust
  standard library only. No `unsafe` block can exist anywhere in this crate without breaking the
  build — a tool whose entire purpose is deciding what to delete should be memory-safe by
  construction.

## Install

```sh
git clone https://github.com/jdconley/reclaim.git
cd reclaim
cargo install --path .
```

Requires Rust 1.75+ (stable). No other dependencies, build-time or runtime.

## Usage

```sh
reclaim categories          # list every built-in detector and what it looks for
reclaim scan                # report what's reclaimable, without touching anything
reclaim scan --category xcode --category gitignored
reclaim clean                # same report as scan (dry run by default)
reclaim clean --yes          # actually delete the safe candidates found above
reclaim scan --json          # machine-readable output for scripting
```

`clean` is a dry run unless you pass `--yes`. Every run prints two sections: what it would
reclaim (or did reclaim, with `--yes`), and what it skipped, with the exact reason — "in use by
PID 1234 `node`", "not declared disposable by the repo's .gitignore", or "repo has uncommitted
changes outside this ignored path". Nothing is ever silently dropped.

## Built-in categories (v0.1)

| Category | What it finds |
|---|---|
| `gitignored` | Any directory a repo's own `.gitignore` declares disposable, found across known AI-agent worktree roots |
| `xcode` | Xcode DerivedData, iOS DeviceSupport symbol caches beyond the 5 most recently used, and Simulator devices Shutdown and untouched for 7+ days |
| `package-caches` | Global download/build caches for `uv`, `npm`, `pnpm`, `go`, and `act` |
| `antigravity` | Antigravity's Electron/Chromium cache directories (its session data and extensions are left untouched) |

Docker's reclaimable space (`docker system df`) is intentionally not yet a detector in v0.1; `docker system prune` remains the right tool for that until a safe, dependency-free way to parse its output is added.

## Safety model

Every candidate a detector proposes passes through the same two-stage check before `reclaim`
will call it cleanable:

1. **Git membership.** If the candidate lives inside a git repository, `reclaim` confirms with
   `git check-ignore` that the path really is ignored, and with `git status --porcelain` that the
   repository has no *other* uncommitted changes. A repository with unrelated dirty state is left
   alone entirely, out of caution. Candidates outside any repository (plain tool caches) skip this
   check by construction.
2. **Active use.** `lsof +D <path>` must show no open file handle or process working directory
   under the candidate.

Only candidates that clear both checks are ever deleted, and only with `clean --yes`.

## Performance notes

The `gitignored` detector spawns one `git` subprocess per discovered repository (`git clean
-ndX`, plus `check-ignore`/`status --porcelain` for any candidate it finds), parallelized across
available CPU cores. Every subprocess call is bounded by a 20-second timeout (`src/process.rs`),
so a single stuck repository (a credential prompt, a corrupt index, a network-mounted checkout)
cannot hang the whole scan forever. On a `~/src` with only a handful of repos this is effectively
instant. On a large, worktree-heavy home directory (dozens of AI-agent worktrees per monorepo,
possibly hundreds of repos total under `~/.codex/worktrees`, `~/.t3/worktrees`, and `~/src`
combined), real-world testing showed this category alone can take several minutes of wall-clock
time, even fully parallelized, simply because of the sheer number of `git` invocations required.
The other categories (`xcode`, `package-caches`, `antigravity`) check a small, fixed set of known
paths and complete in well under a second regardless of scale.

## Design notes

- The parallel directory walker (`src/walk.rs`) is a small `std::thread` worker pool over a
  shared queue, not a port of any existing crate's internals. [`dua-core`](https://github.com/Byron/dua-cli)
  (MIT, the actively maintained successor to the now-archived `jwalk`) is the architectural
  reference for the general approach (batch metadata reads, avoid per-file locking), but its own
  implementation depends on `crossbeam`'s lock-free deque and macOS-native unsafe syscalls for
  its last mile of performance, which `reclaim` deliberately does not take on in exchange for
  being memory-safe by construction. `reclaim`'s workload (a bounded list of known candidate
  directories) does not need that scheduler's extreme-scale performance.
- The JSON module (`src/json.rs`) is a minimal hand-written parser and writer, used only to read
  `xcrun simctl ... -j` output and to write `reclaim`'s own `--json` output for fixed shapes. It
  is not a general-purpose JSON library.
- [`diskuse`](https://github.com/nmichlo/diskuse) is a nice reference for labeling common caches
  for *display*, but it is deliberately read-only; `reclaim`'s safety pipeline is what lets it
  go further and actually delete things.

## License

MIT
