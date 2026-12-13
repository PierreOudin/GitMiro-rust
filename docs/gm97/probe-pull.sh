#!/bin/sh
# GM-97 probes: Git behaviours the pull backend depends on, beyond docs/gm96/probe-sync.sh.
# Usage: sh probe-pull.sh <empty work directory>. Throwaway repositories only, no network, no global/system config.
set -u
work=$1
cd "$work" || exit 1
export GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_NOSYSTEM=1 LC_ALL=C
g() { git -c user.name=t -c user.email=t@example.invalid -c core.autocrlf=false -c protocol.file.allow=always "$@"; }
ff() { g "$@" merge --ff-only --no-squash --no-autostash --no-overwrite-ignore --no-edit --quiet "$O"; echo "exit $?"; }
echo "git: $(git --version)"

echo "== P1 required refspec without destination: FETCH_HEAD first line, then a deleted upstream"
g init -q --bare -b main r.git
g init -q -b main a && cd a
printf '1\n' > f && g add f && g commit -qm c1
g remote add origin ../r.git && g push -q -u origin main && g push -q origin main:gone && g fetch -q origin
cd .. && g clone -q r.git b && cd b
printf '2\n' > f && g commit -qam c2 && g push -q origin main && g push -q origin :gone
cd ../a
g fetch -q --atomic --refmap= --no-tags --no-prune --write-fetch-head -- origin refs/heads/main '+refs/heads/*:refs/remotes/origin/*'
echo "exit $?"; cut -f1,2 .git/FETCH_HEAD | head -1 | sed 's/\t/ [flag=/; s/$/]/'; echo "origin/main $(g rev-parse origin/main)"
before=$(g for-each-ref refs/remotes)
g fetch --atomic --refmap= --no-tags --no-prune --write-fetch-head -- origin refs/heads/gone '+refs/heads/*:refs/remotes/origin/*'
echo "exit $?"; [ "$before" = "$(g for-each-ref refs/remotes)" ] && echo "remote-tracking refs unchanged"

echo "== P2 negative refspec and %(upstream)"
g config --add remote.origin.fetch '^refs/heads/main'
g for-each-ref --format='upstream=%(upstream)' refs/heads/main
g config --unset remote.origin.fetch '\^refs/heads/main'

echo "== P3 branch.main.mergeOptions=--squash with --ff-only, without and with --no-squash"
O=$(g rev-parse origin/main); B=$(g rev-parse HEAD)
g config branch.main.mergeOptions --squash
g merge --ff-only --no-autostash --no-overwrite-ignore --no-edit --quiet "$O"; echo "exit $?"
echo "HEAD moved: $([ "$(g rev-parse HEAD)" = "$O" ] && echo yes || echo no); staged: $(g diff --cached --name-only | tr '\n' ' ')"
g reset -q --hard "$B"
ff; echo "HEAD moved: $([ "$(g rev-parse HEAD)" = "$O" ] && echo yes || echo no)"
g config --unset branch.main.mergeOptions; g reset -q --hard "$B"

echo "== P4 untracked file in the way: exit, ORIG_HEAD"
g update-ref -d ORIG_HEAD 2>/dev/null
printf 'x\n' > g.txt
cd ../b && printf 'g\n' > g.txt && g add g.txt && g commit -qm c3 && g push -q origin main && cd ../a
g fetch -q origin; O=$(g rev-parse origin/main)
ff; echo "HEAD moved: $([ "$(g rev-parse HEAD)" = "$O" ] && echo yes || echo no); ORIG_HEAD=$(g rev-parse -q --verify ORIG_HEAD || echo none) (old $B)"
rm g.txt && g reset -q --hard "$O"

echo "== P5 submodule.recurse=true: does merge --ff-only update the submodule worktree?"
cd .. && g init -q -b main sub && cd sub
printf '1\n' > s && g add s && g commit -qm s1 && S1=$(g rev-parse HEAD)
printf '2\n' > s && g commit -qam s2 && S2=$(g rev-parse HEAD)
cd ../a && g submodule --quiet add ../sub sm && (cd sm && g checkout -q "$S1") && g add sm && g commit -qm sm && g push -q origin main
cd ../b && g pull -q --ff-only origin main && g update-index --cacheinfo "160000,$S2,sm" && g commit -qm bump && g push -q origin main
cd ../a && g fetch -q origin; O=$(g rev-parse origin/main); B=$(g rev-parse HEAD)
g config submodule.recurse true
for override in "" "-c submodule.recurse=false"; do
  # shellcheck disable=SC2086
  ff $override
  echo "override [$override]: HEAD moved $([ "$(g rev-parse HEAD)" = "$O" ] && echo yes || echo no), submodule at $( [ "$(cd sm && g rev-parse HEAD)" = "$S1" ] && echo S1 || echo S2)"
  g -c submodule.recurse=false reset -q --hard "$B"; (cd sm && g checkout -q "$S1")
done
