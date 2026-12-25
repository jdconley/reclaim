#!/bin/sh
# Copy the release binaries from the archives in dist/ into the agent skill, so that it works
# without installing anything. The release workflow runs this.
set -eu
cd "$(dirname "$0")/.."

bin=skills/reclaim/bin
rm -rf "$bin"
mkdir -p "$bin"

# add <rust-target-triple> <name in the skill>
add() {
  tar -xzOf "dist/reclaim-$1.tar.gz" "reclaim-$1/reclaim" > "$bin/reclaim-$2"
  [ -s "$bin/reclaim-$2" ] || { echo "no binary in dist/reclaim-$1.tar.gz" >&2; exit 1; }
  chmod +x "$bin/reclaim-$2"
}

add aarch64-apple-darwin macos-apple-silicon
add x86_64-apple-darwin macos-intel
add aarch64-unknown-linux-musl linux-arm64
add x86_64-unknown-linux-musl linux-x86_64
