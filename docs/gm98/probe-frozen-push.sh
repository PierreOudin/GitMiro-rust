#!/usr/bin/env bash
set -euo pipefail

tmp=$(mktemp -d)
trap 'rm -rf -- "$tmp"' EXIT
cd "$tmp"
unset GIT_CONFIG_PARAMETERS GIT_CONFIG_COUNT GIT_CONFIG_SYSTEM
export GIT_CONFIG_GLOBAL="$PWD/global" GIT_CONFIG_NOSYSTEM=1
git --version
git init -q -b main source
cd source
git -c user.name=Probe -c user.email=probe@example.invalid commit -q --allow-empty -m base
base=$(git rev-parse HEAD)
git clone -q --bare . ../A.git
git clone -q --bare . ../B.git
git --git-dir=../A.git update-ref refs/heads/only-A "$base"
git --git-dir=../B.git update-ref refs/heads/only-B "$base"
git -c user.name=Probe -c user.email=probe@example.invalid commit -q --allow-empty -m next
next=$(git rev-parse HEAD)
git remote add origin remote-probe:main
git config "url.../A.git.pushInsteadOf" remote-probe:main
git config include.path ../route
touch route
git init -q --bare --template= ../frozen.git
# get-url requires a repository-configured remote on the tested Git versions.
git --git-dir=../frozen.git config remote.origin.skipDefaultUpdate true
mkdir ../hooks
cat >../hooks/pre-push <<'HOOK'
#!/bin/sh
printf '%s\t%s\n' "$1" "$2" > hook-arguments
test "${GM98_PROBE_REFUSE:-0}" = 0
HOOK
chmod +x ../hooks/pre-push

frozen() {
    GIT_CONFIG_NOSYSTEM=1 GIT_CONFIG_PARAMETERS= GIT_CONFIG_GLOBAL="$tmp/empty" \
        GIT_DIR=../frozen.git GIT_OBJECT_DIRECTORY="$PWD/.git/objects" \
        GIT_CONFIG_COUNT=2 GIT_CONFIG_KEY_0=remote.origin.url GIT_CONFIG_VALUE_0=../A.git \
        GIT_CONFIG_KEY_1=core.hooksPath GIT_CONFIG_VALUE_1=../hooks git "$@"
}

lease="--force-with-lease=refs/heads/main:$base"
refspec="$next:refs/heads/main"
check() {
    test "$(frozen remote get-url --push --all origin)" = ../A.git
    test "$(frozen ls-remote --refs origin refs/heads/only-A refs/heads/only-B)" = "$base"$'\trefs/heads/only-A'
    frozen push --dry-run --porcelain "$lease" -- origin "$refspec" | grep -Fx 'To ../A.git'
}

test "$(git remote get-url --push --all origin)" = ../A.git
git ls-remote origin >/dev/null 2>&1 && exit 1
check
git config --global 'url.../B.git.insteadOf' ../A.git
git ls-remote ../A.git refs/heads/only-B | grep -F 'refs/heads/only-B'
check
git config --global --unset 'url.../B.git.insteadOf'
git config --file "$tmp/system" remote.origin.pushurl ../B.git
test "$(GIT_CONFIG_NOSYSTEM=0 GIT_CONFIG_SYSTEM="$tmp/system" git remote get-url --push origin)" = ../B.git
GIT_CONFIG_NOSYSTEM=0 GIT_CONFIG_SYSTEM="$tmp/system" check
test "$(git -c remote.origin.pushurl=../B.git remote get-url --push origin)" = ../B.git
GIT_CONFIG_PARAMETERS="'remote.origin.pushurl=../B.git'" git remote get-url --push origin | grep -Fx ../B.git
GIT_CONFIG_PARAMETERS="'remote.origin.pushurl=../B.git'" check
git config --unset 'url.../A.git.pushInsteadOf'
git config 'url.../B.git.pushInsteadOf' remote-probe:main
git push --dry-run --porcelain "$lease" -- origin "$refspec" | grep -Fx 'To ../B.git'
check
git config --unset 'url.../B.git.pushInsteadOf'
git config 'url.../A.git.pushInsteadOf' remote-probe:main
git config --add remote.origin.pushurl ../A.git
git config --add remote.origin.pushurl ../B.git
test "$(git remote get-url --push --all origin | wc -l)" -eq 2
check
git config --unset-all remote.origin.pushurl
git config --file route remote.origin.pushurl ../B.git
# include.path is relative to .git/config, so the file is in the source worktree.
test "$(git remote get-url --push --all origin)" = ../B.git
check
git config --file route --unset remote.origin.pushurl
test "$(git remote get-url --push --all origin)" = ../A.git
if GM98_PROBE_REFUSE=1 frozen push --dry-run --porcelain "$lease" -- origin "$refspec" 2>/dev/null; then
    exit 1
fi
test "$(cat hook-arguments)" = $'origin\t../A.git'
frozen push --porcelain "$lease" -- origin "$refspec" | grep -Fx 'To ../A.git'
test "$(git --git-dir=../A.git rev-parse refs/heads/main)" = "$next"
test "$(git --git-dir=../B.git rev-parse refs/heads/main)" = "$base"
printf '%s\n' 'A advanced, B stayed at the shared lease OID.'
