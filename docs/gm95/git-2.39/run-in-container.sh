#!/usr/bin/env bash
# GM-95: run the GitMiro Rust tests and the GM-91/GM-93 probes with Debian 12's Git 2.39 in a throwaway container.
# Mounts: /src (repository, read-only), /out (results). Network used only for apt and crates.io; the tests and probes
# use temporary repositories and 127.0.0.1 only. From the repository root (Git Bash, Docker Desktop running):
#   MSYS_NO_PATHCONV=1 docker run --rm -v "$PWD:/src:ro" -v "<outDir>:/out" \
#     -v "$PWD/docs/gm95/git-2.39/run-in-container.sh:/run.sh:ro" rust:1.94-bookworm bash /run.sh
set -eu
export DEBIAN_FRONTEND=noninteractive
apt-get update -qq
apt-get install -y -qq libwebkit2gtk-4.1-dev libayatana-appindicator3-dev librsvg2-dev libxdo-dev libssl-dev \
  pkg-config >/dev/null
useradd -m tester
mkdir /work && tar -C /src --exclude=./src-tauri/target --exclude=./node_modules --exclude=./dist -cf - . | tar -C /work -xf -
chown -R tester /work /out
# Every git the tests start goes through this wrapper: it counts the calls and records the version that ran.
mkdir -p /opt/gitwrap
cat > /opt/gitwrap/git <<'EOF'
#!/bin/sh
echo "$(/usr/bin/git --version)" >> /tmp/git-calls.log
exec /usr/bin/git "$@"
EOF
chmod 755 /opt/gitwrap/git
su tester -s /bin/bash -c '
set -u
export PATH=/opt/gitwrap:$PATH HOME=/home/tester
cd /work/src-tauri
{
  echo "uname: $(uname -a)"
  echo "which -a git:"; which -a git
  echo "git --version (PATH): $(git --version)"
  echo "/usr/bin/git --version: $(/usr/bin/git --version)"
  echo "rustc: $(rustc --version)"
  echo "commit: $(git -C /work rev-parse HEAD)"
  echo "source changes not committed (line endings ignored):"
  git -C /work -c safe.directory=* diff --ignore-cr-at-eol --stat -- src-tauri/src src tests
} > /out/env.txt 2>&1
: > /tmp/git-calls.log
cargo test --locked 2>&1 | tee /out/cargo-test.txt | grep -E "^test result|FAILED|panicked" || true
{
  echo "git calls during cargo test: $(wc -l < /tmp/git-calls.log)"
  echo "distinct versions:"; sort /tmp/git-calls.log | uniq -c
} > /out/git-calls.txt
mkdir -p /tmp/p91 /tmp/p93
bash /work/docs/gm91/probe-git.sh /tmp/p91/w > /out/probe-gm91.txt 2>&1 || true
bash /work/docs/gm91/probe-git-2.sh /tmp/p91/w > /out/probe-gm91-2.txt 2>&1 || true
bash /work/docs/gm93/probe-fetch.sh /tmp/p93 > /out/probe-gm93.txt 2>&1 || true
'
