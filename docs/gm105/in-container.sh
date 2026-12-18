#!/usr/bin/env bash
# GM-105: runs inside the gm105-git image, as the unprivileged user `tester`, from a copy in /tmp (the mounted
# docs/gm105 is read-only and never executed in place). Usage:
#   in-container.sh probes <out dir> <version>...
#   in-container.sh cargo <source archive> <out dir> <version>...
# <version> 2.39.5 is Debian's /usr/bin/git; the others are /opt/git-<version>. A wrapper first in PATH records the
# version of every Git process the tests start. HOME is empty: no global config, no credential.
set -u
mode=$1
shift
bin_of() { if [ "$1" = 2.39.5 ]; then echo /usr/bin; else echo "/opt/git-$1/bin"; fi; }
wrap() { # version -> wrapper dir
    local dir="/tmp/wrap-$1" bin
    bin=$(bin_of "$1")
    mkdir -p "$dir"
    printf '#!/bin/sh\necho "$(%s/git --version)" >> /tmp/calls-%s.log\nexec %s/git "$@"\n' "$bin" "$1" "$bin" > "$dir/git"
    chmod 755 "$dir/git"
    : > "/tmp/calls-$1.log"
    echo "$dir"
}
export HOME=/home/tester GIT_CONFIG_NOSYSTEM=1
case $mode in
probes)
    out=$1
    shift
    for v in "$@"; do
        mkdir -p "/tmp/probe-$v"
        bash /tmp/probe-follow-remote-head.sh "$(bin_of "$v")" "/tmp/probe-$v" > "$out/probe-$v.txt" 2>&1
        echo "probe $v exit=$?"
    done
    ;;
cargo)
    archive=$1 out=$2
    shift 2
    mkdir -p /tmp/w
    tar -C /tmp/w -xf "$archive"
    cd /tmp/w/src-tauri || exit 1
    cargo test --locked --no-run > "$out/build.txt" 2>&1 || { tail -30 "$out/build.txt"; exit 1; }
    for v in "$@"; do
        dir=$(wrap "$v")
        PATH="$dir:$PATH" cargo test --locked -- --show-output > "$out/cargo-test-$v.txt" 2>&1
        {
            echo "git processes during cargo test: $(wc -l < "/tmp/calls-$v.log")"
            sort "/tmp/calls-$v.log" | uniq -c
        } > "$out/git-calls-$v.txt"
        echo "cargo $v: $(grep -E '^test result' "$out/cargo-test-$v.txt" | head -1)"
    done
    ;;
esac
