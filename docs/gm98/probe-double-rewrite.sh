#!/usr/bin/env bash
# Local-only probe: an expanded push URL passed to Git can be rewritten again.
set -eu
root=$(mktemp -d)
trap 'rm -rf -- "$root"' EXIT
export HOME="$root/home" GIT_CONFIG_NOSYSTEM=1
mkdir -p "$HOME"
git init -q --bare "$root/push.git"
git init -q --bare "$root/other.git"
git init -q "$root/work"
git -C "$root/work" config user.name Probe
git -C "$root/work" config user.email probe@example.invalid
git -C "$root/work" commit -q --allow-empty -m probe
git -C "$root/work" remote add origin probe:first
git -C "$root/work" config url."$root/push.git".pushInsteadOf probe:first
git -C "$root/work" config url."$root/other.git".insteadOf "$root/push.git"
effective=$(git -C "$root/work" remote get-url --push origin)
test "$effective" = "$root/push.git"
git -C "$root/work" push -q origin HEAD:refs/heads/probe
test -n "$(git --git-dir="$root/push.git" rev-parse --verify refs/heads/probe)"
observed=$(git -C "$root/work" ls-remote --heads "$effective" refs/heads/probe)
test -z "$observed"
printf '%s\n' "$(git --version): push reached push.git; ls-remote of expanded URL reached other.git"
