#!/usr/bin/env bash
# GM-104 WSL checks from an isolated archive; no packages are installed.
set -euo pipefail
source=/mnt/d/WS/GitMiro-rust
out="$source/docs/gm104/wsl"
mkdir -p "$out"
work=$(mktemp -d /tmp/gm104-wsl.XXXXXX)
target=$(mktemp -d /tmp/gm104-target.XXXXXX)
trap 'rm -rf -- "$work" "$target"' EXIT
git -C "$source" archive HEAD | tar -x -C "$work"
{
  printf 'Git: '; git --version
  printf 'Rust: '; rustc --version
  printf 'Cargo: '; cargo --version
  printf 'Source SHA: '; git -C "$source" rev-parse HEAD
} > "$out/env.txt"
cd "$work/src-tauri"
export CARGO_TARGET_DIR="$target"
cargo fmt --check > "$out/fmt.txt" 2>&1
cargo clippy --locked --offline --all-targets -- -D warnings > "$out/clippy.txt" 2>&1
cargo test --locked --offline > "$out/cargo-test.txt" 2>&1
grep '^test result:' "$out/cargo-test.txt"
