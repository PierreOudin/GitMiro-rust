#!/usr/bin/env bash
# GM-104 Git 2.39.5 validation in the existing rust:1.94-bookworm environment.
# Source is mounted read-only; results are written to /out. No host tools are installed.
set -euo pipefail
export DEBIAN_FRONTEND=noninteractive
source_sha=${1:?pass the mounted source SHA}
printf '%s\n' "$source_sha" > /out/source-sha.txt
apt-get update -qq
apt-get install -y -qq libwebkit2gtk-4.1-dev libayatana-appindicator3-dev librsvg2-dev libxdo-dev libssl-dev pkg-config >/dev/null
useradd -m tester
mkdir /work
git -c safe.directory=/src -C /src archive HEAD | tar -C /work -xf -
# The Windows checkout stores CRLF blobs for scripts; normalize only the disposable Linux test copy.
find /work -type f -name '*.sh' -exec sed -i 's/\r$//' {} +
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
  printf 'Source SHA: %s\n' "$(cat /out/source-sha.txt)"
  printf 'Object formats: sha1 and sha256; ref backend: files (Git 2.39.5 has no reftable support)\n'
} > /out/env.txt
cd /work/src-tauri
: > /tmp/git-calls.log
cargo test --locked > /out/cargo-test.txt 2>&1
mkdir -p /tmp/gm96 /tmp/gm97 /tmp/gm98
bash /work/docs/gm101/probe-tags.sh > /out/probe-gm101-tags.txt 2>&1
bash /work/docs/gm102/probe-ref-types.sh > /out/probe-gm102-ref-types.txt 2>&1
python3 /work/docs/gm102/probe-prepared-ref-transaction.py --object-format sha1 --ref-format files > /out/probe-gm102-transaction-sha1-files.txt 2>&1
python3 /work/docs/gm102/probe-prepared-ref-transaction.py --object-format sha256 --ref-format files > /out/probe-gm102-transaction-sha256-files.txt 2>&1
bash /work/docs/gm96/probe-sync.sh /tmp/gm96 > /out/probe-gm96.txt 2>&1
bash /work/docs/gm97/probe-pull.sh /tmp/gm97 > /out/probe-gm97.txt 2>&1
bash /work/docs/gm98/probe-frozen-push.sh > /out/probe-gm98-frozen.txt 2>&1
bash /work/docs/gm98/probe-double-rewrite.sh > /out/probe-gm98-rewrite.txt 2>&1
sort /tmp/git-calls.log | uniq -c > /out/git-versions.txt
cp /tmp/git-calls.log /out/git-calls.txt
grep '^test result:' /out/cargo-test.txt
cat /out/git-versions.txt
EOF
chmod 755 /tmp/run-as-tester.sh
su tester -s /bin/bash -c /tmp/run-as-tester.sh
