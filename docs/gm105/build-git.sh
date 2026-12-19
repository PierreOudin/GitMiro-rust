#!/usr/bin/env bash
# GM-105: build the Git versions under test from the kernel.org release tarballs, after checking their signature.
# Runs during `docker build` (docs/gm105/Dockerfile), so it is copied into the image and cannot change while it runs.
# Usage: build-git.sh <version>... ; installs /opt/git-<version>/bin/git and writes /opt/git-provenance.txt.
set -euo pipefail
OUT=/opt/git-provenance.txt
export GNUPGHOME=/tmp/gnupg
mkdir -m 700 -p "$GNUPGHOME"
# Junio C Hamano's release signing key, fetched from keyserver.ubuntu.com; its fingerprint is printed below and
# compared in docs/gm105-fetch-git-compatibility.md with the key GitHub reports for the signed v<version> tags.
curl -fsSL 'https://keyserver.ubuntu.com/pks/lookup?op=get&options=mr&search=0x96AFE6CB' > /tmp/junio.asc
gpg --batch --quiet --import /tmp/junio.asc
{
    echo "signing key:"
    gpg --batch --with-colons --fingerprint | grep -E '^(fpr|uid)' | head -3
} >> "$OUT"
for v in "$@"; do
    cd /tmp
    base="https://www.kernel.org/pub/software/scm/git/git-$v"
    curl -fsSLO "$base.tar.xz"
    curl -fsSLO "$base.tar.sign"
    xz -dk "git-$v.tar.xz"
    {
        echo "git-$v.tar.xz sha256 $(sha256sum "git-$v.tar.xz" | cut -d' ' -f1)"
        gpg --batch --status-fd 1 --verify "git-$v.tar.sign" "git-$v.tar" 2>/dev/null | grep -E 'GOODSIG|VALIDSIG'
    } >> "$OUT"
    gpg --batch --status-fd 1 --verify "git-$v.tar.sign" "git-$v.tar" 2>/dev/null | grep -q GOODSIG
    tar -xf "git-$v.tar"
    make -C "git-$v" -j"$(nproc)" prefix="/opt/git-$v" NO_TCLTK=1 NO_GETTEXT=1 NO_PERL=1 NO_PYTHON=1 \
        install >/dev/null
    echo "installed: $("/opt/git-$v/bin/git" --version)" >> "$OUT"
    rm -rf "git-$v" "git-$v.tar" "git-$v.tar.xz" "git-$v.tar.sign"
done
echo "system: $(/usr/bin/git --version)" >> "$OUT"
rm -rf "$GNUPGHOME"
