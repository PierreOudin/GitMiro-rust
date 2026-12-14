#!/usr/bin/env bash
# GM-100 WSL validation from an isolated archive of the checked-out commit.
set -euo pipefail
source=/mnt/d/WS/GitMiro-rust
out="$source/docs/gm100/wsl"
mkdir -p "$out"
work=$(mktemp -d /tmp/gm100-wsl.XXXXXX)
trap 'rm -rf -- "$work"' EXIT
git -C "$source" archive HEAD | tar -x -C "$work"
cd "$work/src-tauri"
{
  printf 'Git: '; git --version
  printf 'Rust: '; rustc --version
  printf 'Cargo: '; cargo --version
  printf 'Source SHA: '; git -C "$source" rev-parse HEAD
} > "$out/env.txt"
cargo fmt --check > "$out/fmt.txt" 2>&1
cargo clippy --locked --offline --all-targets -- -D warnings > "$out/clippy.txt" 2>&1
cargo test --locked --offline > "$out/cargo-test.txt" 2>&1
grep '^test result:' "$out/cargo-test.txt"
