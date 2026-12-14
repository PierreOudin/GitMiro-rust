#!/usr/bin/env bash
# GM-100 Debian/Git 2.39.5 validation. Source is mounted read-only; outputs go to /out.
set -euo pipefail
export DEBIAN_FRONTEND=noninteractive
apt-get update -qq
apt-get install -y -qq libwebkit2gtk-4.1-dev libayatana-appindicator3-dev librsvg2-dev libxdo-dev libssl-dev pkg-config >/dev/null
useradd -m tester
mkdir /work
tar -C /src --exclude=./.git --exclude=./src-tauri/target --exclude=./node_modules --exclude=./dist -cf - . | tar -C /work -xf -
chown -R tester /work /out
mkdir -p /opt/gitwrap
cat > /opt/gitwrap/git <<'EOF'
#!/bin/sh
echo "$(/usr/bin/git --version)" >> /tmp/git-calls.log
exec /usr/bin/git "$@"
EOF
chmod 755 /opt/gitwrap/git
cat > /tmp/run-as-tester.sh <<'EOF'
#!/usr/bin/env bash
set -euo pipefail
export PATH=/opt/gitwrap:$PATH HOME=/home/tester
cd /work
{
  printf 'Git: '; git --version
  printf 'Rust: '; rustc --version
  printf 'Cargo: '; cargo --version
  printf 'Source SHA: '; git rev-parse HEAD 2>/dev/null || echo archive-of-mounted-source
} > /out/env.txt
cd /work/src-tauri
: > /tmp/git-calls.log
cargo test --locked > /out/cargo-test.txt 2>&1
mkdir -p /tmp/gm96 /tmp/gm97 /tmp/gm98
bash /work/docs/gm96/probe-sync.sh /tmp/gm96 > /out/probe-gm96.txt 2>&1
bash /work/docs/gm97/probe-pull.sh /tmp/gm97 > /out/probe-gm97.txt 2>&1
bash /work/docs/gm98/probe-frozen-push.sh > /out/probe-gm98-frozen.txt 2>&1
bash /work/docs/gm98/probe-double-rewrite.sh > /out/probe-gm98-rewrite.txt 2>&1
printf 'Git calls: '; wc -l < /tmp/git-calls.log
sort /tmp/git-calls.log | uniq -c > /out/git-versions.txt
cp /tmp/git-calls.log /out/git-calls.txt
grep '^test result:' /out/cargo-test.txt
cat /out/git-versions.txt
EOF
chmod 755 /tmp/run-as-tester.sh
su tester -s /bin/bash -c /tmp/run-as-tester.sh
