---
name: reclaim
description: Find and safely free disk space used by developer tools, using the reclaim CLI. Covers build output and dependencies that git ignores (node_modules, target, dist, .next) across repos and AI agent worktrees, Xcode DerivedData and old simulators, and npm, pnpm, uv and Go caches. Use when a disk is full or nearly full, a command fails with "No space left on device", or someone asks what is using space, to clean up worktrees or caches, or to free up storage on a development machine.
license: MIT
compatibility: macOS or Linux, with a shell on the user's own machine. Needs git and lsof. The reclaim program is included.
---

# reclaim

`reclaim` lists folders that can be rebuilt, checks that nothing is using them, and deletes the ones
the user chooses. Scanning deletes nothing. Deleting is permanent: nothing goes to the Trash.

## 1. Run the included program

This skill comes with `reclaim`, so there is nothing to install. Run `scripts/reclaim`, in the same
folder as this file, by its full path. The commands below call it `$RECLAIM`. Set that in every
command, since your shell may not remember it from the last one:

```sh
RECLAIM="/full/path/to/this/skill/scripts/reclaim"
"$RECLAIM" --version
```

If that says "permission denied", put `sh` in front. Use this copy even if `reclaim` is also
installed: that one may be older and lack options used here.

If you have no shell on the user's own machine (a cloud sandbox, a web chat), say so and point them
to <https://github.com/jdconley/reclaim#install>. Scanning your sandbox tells them nothing.

## 2. Scan

```sh
scan=$(mktemp -t reclaim.XXXXXX) && echo "$scan"
"$RECLAIM" scan --json > "$scan"
```

- With hundreds of repos this takes two to three minutes and prints nothing until it ends. Run it in
  the background, or allow 10 minutes. It is not stuck.
- Do not print the file. It can hold thousands of items.
- Warnings on stderr name repos that could not be read. The rest of the scan is still good.
- To narrow it, add `--only <DIR>` for one project, or `--category package-caches --category xcode`
  for a quick look that skips the repos. `"$RECLAIM" categories` lists them all.

Read the totals, then the biggest items (use the path printed above):

```sh
jq .summary "$scan"
jq -r '[.items[] | select(.safe)][:25][] | "\(.bytes / 1073741824 * 10 | round / 10) GB\t\(.category)\t\(.path)"' "$scan"
```

Items are sorted largest first. Dividing by 1073741824 gives the same GB that `reclaim` prints. Without
`jq`, use any JSON parser.

## 3. Let the user choose

Show the total, as "up to" on a Mac, and the biggest items, grouped by project when there are many, and ask which to
delete.

`"safe": true` means git ignores the folder, its repo has no uncommitted changes, and no process has
it open. It does **not** prove that the folder can be rebuilt. Look inside anything whose name does
not clearly say build output, dependencies or cache (`downloads`, `data`, `exports`, `models`,
`output`), and point it out instead of recommending it. Simulator items delete the apps and data on
that simulator.

## 4. Delete only what they chose

Pass every chosen path with its own `--only`:

```sh
"$RECLAIM" clean --yes --json --only "/path/one" --only "/path/two"
```

`--only` also accepts a folder above several items, such as a whole project, if the user chose
everything in it. All checks run again before each deletion.

Without `--only`, `clean --yes` scans again and deletes everything it finds, including things the
user never saw. Do that only if they asked for exactly that. `--exclude <DIR>` protects a folder.

## 5. Report

From the JSON: `bytes_freed`, anything in `delete_errors`, and chosen items with `"deleted": false`
along with their `skip_detail`. The exit code is 0 only if every deletion worked. Compare
`df -k ~` before and after, and report both numbers if they differ. Do not guess at the cause: files
that macOS cloned, as pnpm does, share their space invisibly, but other programs also use the disk
in the meantime.

## Do not work around a refusal

Skipped items come with a reason. Pass it on, and let the user decide:

| `skip_reason` | Meaning |
|---|---|
| `in_use` | A process has it open. Do not kill the process |
| `not_clean` | The repo has uncommitted changes. Do not commit, stash or discard them |
| `precious` | It holds something like a secret, a database or original media |
| `not_ignored` | Git does not ignore all of it |
| `excluded` | It contains a folder passed with `--exclude` |
| `inspection_failed` | It could not be checked |

Never delete a skipped folder with `rm -rf` instead. If everything is skipped or every deletion is
refused, your own sandbox is probably blocking `lsof` or writes outside the project: ask the user for
permission to run `reclaim` outside it.
