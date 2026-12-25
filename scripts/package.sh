#!/bin/sh
# Build a release binary for one target and pack it as dist/reclaim-<target>.tar.gz.
# Usage: scripts/package.sh <rust-target-triple>
set -eu
cd "$(dirname "$0")/.."

target=$1
name="reclaim-$target"

cargo build --release --locked --target "$target"
rm -rf "dist/$name"
mkdir -p "dist/$name"
cp "target/$target/release/reclaim" README.md LICENSE "dist/$name/"
tar -czf "dist/$name.tar.gz" -C dist "$name"
rm -rf "dist/$name"
echo "dist/$name.tar.gz"
