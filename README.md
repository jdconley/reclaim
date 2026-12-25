<div align="center">

<img src="assets/icon.png" width="112" alt="The reclaim monster, a green one-eyed pixel creature">

# reclaim

**Your coding agents are eating your disk. Eat back.**

Finds the build junk that AI agent worktrees and dev tools leave behind,<br>checks that nothing needs it, and deletes only what you say.

[![Release](https://img.shields.io/github/v/release/jdconley/reclaim?color=5fd75f)](https://github.com/jdconley/reclaim/releases/latest)
[![CI](https://github.com/jdconley/reclaim/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/jdconley/reclaim/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/license-MIT-5fafff)](LICENSE)
![macOS and Linux](https://img.shields.io/badge/runs_on-macOS_%7C_Linux-d75fd7)
![Zero dependencies](https://img.shields.io/badge/dependencies-0-ffaf00)

<a href="#demo"><img src="assets/scan.gif" width="720" alt="reclaim scanning a Mac: a green monster eats its way along a pile of blocks while the total climbs to 322.4 GB"></a>

<sub>A real scan of one Mac, sped up, with folder names changed. The total is an upper limit: see <a href="#sizes">Sizes</a>.</sub>

**[▶ Watch the 38-second demo](#demo)**

[Install](#install) · [Set up your agent](#set-up-your-agent) · [Usage](#usage) · [Is it safe?](#safety-model)

</div>

## Quick start

```sh
brew tap jdconley/reclaim https://github.com/jdconley/reclaim
brew install jdconley/reclaim/reclaim
reclaim scan
```

`scan` never deletes anything. When you have read the list, `reclaim clean --yes` deletes it, and
`--only` or `--exclude` narrows it down. Or [set up your agent](#set-up-your-agent) and just ask.

## Demo

A real scan, then a real agent that finds the junk, keeps the photos, and deletes only what it was
told to. Unmute it for the soundtrack.

https://github.com/user-attachments/assets/e4379cd4-60b8-436c-b3b5-2835e3b4db9d

[Download the video](https://github.com/jdconley/reclaim/raw/demo/reclaim-demo.mp4), or see
[how it was made](https://github.com/jdconley/reclaim/tree/demo).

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

**Read the list before you pass `--yes`.** "Ignored by git" usually means "can be rebuilt", but not
always: people also ignore downloads, exported artwork, and other things that exist nowhere else.
`reclaim` holds back folders with obvious signs of that (see [Safety model](#safety-model)), but it
cannot recognize every case.

## What makes this different

- **No hardcoded cache directory names.** The core detector (`gitignored`) never guesses based on
  a name like `target`, `node_modules`, or any particular repo's own convention. It asks `git`
  itself, via `git clean -ndX`, which paths a repository has already declared both ignored and
  untracked. Whatever a repo calls its disposable output, this finds it.
- **Active-use aware.** Every candidate is checked against the files running processes have open
  (via `lsof`) before it is ever shown as cleanable, and again right before it is deleted. A directory that is git-ignored and clean can still be skipped because a dev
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

**Homebrew**, on macOS or Linux, with nothing to compile:

```sh
brew tap jdconley/reclaim https://github.com/jdconley/reclaim
brew install jdconley/reclaim/reclaim
```

`brew upgrade reclaim` picks up new versions.

**Without Homebrew**, download the build for your machine and put the `reclaim` binary inside it on
your `PATH`:

| Machine | Download |
|---|---|
| Mac with Apple silicon (M1 or newer) | [reclaim-aarch64-apple-darwin.tar.gz](https://github.com/jdconley/reclaim/releases/latest/download/reclaim-aarch64-apple-darwin.tar.gz) |
| Mac with an Intel processor | [reclaim-x86_64-apple-darwin.tar.gz](https://github.com/jdconley/reclaim/releases/latest/download/reclaim-x86_64-apple-darwin.tar.gz) |
| Linux on Intel or AMD | [reclaim-x86_64-unknown-linux-musl.tar.gz](https://github.com/jdconley/reclaim/releases/latest/download/reclaim-x86_64-unknown-linux-musl.tar.gz) |
| Linux on ARM | [reclaim-aarch64-unknown-linux-musl.tar.gz](https://github.com/jdconley/reclaim/releases/latest/download/reclaim-aarch64-unknown-linux-musl.tar.gz) |

The Mac builds run on macOS 11 or newer. They are not notarized by Apple, so macOS blocks one
downloaded with a browser; Homebrew and `curl` downloads are not affected.

**From source**, with Rust 1.78 or newer and no other dependencies:

```sh
cargo install --git https://github.com/jdconley/reclaim
```

`reclaim` runs `git` and `lsof`, which macOS already has once the Xcode Command Line Tools are
installed. Without `lsof` it reports everything as skipped.

## Set up your agent

The [`reclaim` skill](skills/reclaim/SKILL.md) teaches an agent to scan, show you what is worth
deleting, and delete only what you picked. `reclaim` comes with it, for Macs with Apple silicon or
Intel and for Linux, so there is nothing else to install. Add it to your agent, then ask:

> My disk is full. What can I delete?

<p align="center"><img src="assets/agent.png" width="600" alt="An agent runs reclaim scan, lists up to 10.0 GB by project, and warns to keep the product-photos folder because it holds original photos"></p>
<p align="center"><sub>A real conversation with Claude Code, shortened.</sub></p>

| Agent | How |
|---|---|
| [Claude Code](#claude-code) | Plugin |
| [Codex](#codex-and-the-chatgpt-desktop-app) | Plugin |
| [ChatGPT desktop app](#codex-and-the-chatgpt-desktop-app) | The same plugin as Codex |
| [Antigravity](#antigravity) | Plugin |
| [T3 Code](#t3-code) | Uses the agent it runs |
| [Cursor, Gemini CLI, GitHub Copilot, OpenCode, Windsurf and more](#every-other-agent) | [skills.sh](https://skills.sh) |

### Claude Code

```sh
claude plugin marketplace add jdconley/reclaim
claude plugin install reclaim@reclaim
```

To update: `claude plugin marketplace update reclaim`, then `claude plugin update reclaim@reclaim`.

### Codex and the ChatGPT desktop app

```sh
codex plugin marketplace add jdconley/reclaim
codex plugin add reclaim@reclaim
```

To update: `codex plugin marketplace upgrade reclaim`, then the second command again. ChatGPT on the
web cannot use it, because the skill needs a shell on your machine.

### Antigravity

```sh
agy plugin install https://github.com/jdconley/reclaim
```

To update, run it again.

### T3 Code

Nothing extra to install. T3 Code runs other agents, so set up the one you use in it, such as Claude
Code or Codex.

### Every other agent

[skills.sh](https://skills.sh) installs the skill for the agents it finds on your machine:

```sh
npx skills add jdconley/reclaim -g
```

Or name the ones you want:

```sh
npx skills add jdconley/reclaim -g -a cursor gemini-cli github-copilot opencode windsurf
```

To update: `npx skills update reclaim -g`.

## Usage

```sh
reclaim categories          # list every built-in detector and what it looks for
reclaim scan                # report what's reclaimable, without touching anything
reclaim scan --category xcode --category gitignored
reclaim clean                # same report as scan (dry run by default)
reclaim clean --yes          # actually delete the safe candidates found above
reclaim scan --exclude ~/src/art --exclude ~/src/app/downloads   # leave these alone
reclaim clean --yes --only ~/src/app/target   # touch nothing but this
reclaim scan --json          # machine-readable output for scripting
```

`clean` is a dry run unless you pass `--yes`. Every run prints two sections: what it would
reclaim (or did reclaim, with `--yes`), and what it skipped, with the exact reason — "in use by
PID 1234 `node`", "not declared disposable by the repo's .gitignore", or "repo has uncommitted
changes outside this ignored path". `clean --yes` exits with an error if anything could not be
deleted, and lists what and why.

`--exclude` leaves a folder and everything in it alone, and works with both `scan` and `clean`. A
larger folder that contains an excluded one is not deleted either; it is listed as skipped.
Exclusions are not remembered, so pass the same ones to `clean --yes` as to the scan you read. A
folder that does not exist is an error, so that a typo cannot get something deleted.

`--only` is the opposite: nothing outside that folder is looked at or deleted. It never adds
anything a full scan would not find, and it is much faster, since other repositories are skipped.

`--json` prints a `summary` with the totals, then every item, largest first. After `clean --yes`,
each item says whether it was `deleted`, and `bytes_freed` and `delete_errors` give the outcome.

In a terminal, both commands show what they are doing while they work. That display goes to stderr
and never appears in piped or scripted output. `--no-progress` turns it off, and `NO_COLOR=1` turns
off its colors.

## Built-in categories

| Category | What it finds |
|---|---|
| `gitignored` | Any directory a repo's own `.gitignore` declares disposable, found across known AI-agent worktree roots. Individually ignored files, such as `.env`, are never touched |
| `xcode` | Xcode DerivedData, iOS DeviceSupport symbol caches beyond the 5 most recently used, and Simulator devices Shutdown and untouched for 7+ days (removed with `simctl delete`, along with the apps and data on them) |
| `package-caches` | Global download/build caches for `uv`, `npm`, `pnpm`, `go`, and `act` |
| `antigravity` | Antigravity's Electron/Chromium cache directories (its session data and extensions are left untouched) |

Docker's reclaimable space (`docker system df`) is intentionally not yet a detector; `docker system prune` remains the right tool for that until a safe, dependency-free way to parse its output is added.

## Safety model

Every candidate a detector proposes has to pass these checks before `reclaim` will call it
cleanable:

1. **Git membership.** If the candidate lives inside a git repository, `reclaim` confirms with
   `git check-ignore` that the path really is ignored, and with `git status --porcelain` that the
   repository has no *other* uncommitted changes. A repository with unrelated dirty state is left
   alone entirely, out of caution. A directory that contains another repository or worktree is
   never proposed.
2. **Nothing irreplaceable in sight.** A git-ignored directory is left alone if its top two levels
   hold a file that looks like a secret (`.env`, `*.pem`, `*.key`, ...), a database (`*.sqlite`,
   `*.db`), Terraform state, or original media (`*.mov`, `*.psd`). This goes by file name only.
3. **Active use.** No process may have the candidate, or anything in it, open. `lsof` only sees
   other users' processes when run as root. If `lsof` fails, nothing is considered safe.

Candidates outside any repository (plain tool caches) skip the first two by construction.

Only candidates that clear every check are ever deleted, and only with `clean --yes`, which runs
the checks again immediately before each deletion.

## Sizes

A size is the disk space that deleting the folder would free, not the length of its files. A file
that is hard-linked from somewhere else, as pnpm does with its store, counts for nothing, because
the other link keeps the data. One case cannot be detected: files cloned on APFS, macOS's file
system, share their data invisibly, so a folder full of clones frees less than it says. pnpm
does this to every `node_modules`, so on a Mac read the total as "up to".

## Under the hood

<details>
<summary><b>Performance</b></summary>

The `gitignored` detector spawns one `git` subprocess per discovered repository (`git clean
-ndX`, plus `check-ignore`/`status --porcelain` for any candidate it finds), parallelized across
available CPU cores. Every subprocess call is bounded by a timeout of 20 seconds, or 90 for `git clean`,
so a single stuck repository (a corrupt index, a network-mounted checkout) cannot hang the whole
scan; a repository that times out is named in a warning. With a handful of repositories this is
effectively instant. On a home directory with about 300 repositories and worktrees and 2,000
candidates, a scan takes two to three minutes.

Active use is checked against a single `lsof` snapshot, taken once per scan in about a second,
rather than one `lsof +D` directory walk per candidate.

</details>

<details>
<summary><b>Design</b></summary>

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

</details>

<details>
<summary><b>Releasing</b></summary>

Set the version in `Cargo.toml` and `plugin.json`, run `cargo build` to update `Cargo.lock`, commit,
then push a matching tag such as `v0.2.0`. The [release workflow](.github/workflows/release.yml)
builds the macOS and Linux binaries, publishes the GitHub release, and updates `Formula/reclaim.rb`
and the binaries in `skills/reclaim/bin`. Until it finishes, the skill still has the previous
binaries, so do not let `SKILL.md` use a new option before the release that adds it.

</details>

## License

[MIT](LICENSE)
