#!/usr/bin/env bash
# GM-93 probes: how git fetch combines GitMiro's options with repository config. Throwaway repositories only, no
# global or system config, no credential helper; the only network address is 127.0.0.1.
# Usage: probe-fetch.sh <empty work dir>
set -u
cd "$1" || exit 1
export GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_NOSYSTEM=1 LC_ALL=C GIT_TERMINAL_PROMPT=0
export GIT_ALLOW_PROTOCOL=https:http:ssh:file
G() { git -c user.name=p -c user.email=p@p "$@"; }
OPTS=(--atomic --refmap= --upload-pack=git-upload-pack --no-recurse-submodules --no-tags --no-prune-tags
      --no-auto-maintenance --no-write-commit-graph)
SPEC='+refs/heads/*:refs/remotes/origin/*'
refs() { git for-each-ref --format='%(refname) %(objectname:short) %(symref)' "$@"; }
git --version

G init -q -b main src
G -C src commit -q --allow-empty -m one
G -C src branch gone
G -C src branch keep
G -C src tag t1
G -C src tag t2
reset() {
  rm -rf bare.git w && G clone -q --bare src bare.git && G clone -q bare.git w && git -C w remote set-url origin "$PWD/bare.git"
  git -C w fetch -q --tags origin
  git -C bare.git branch -D gone -q 2>/dev/null; git -C bare.git tag -d t2 >/dev/null 2>&1
  G -C bare.git tag -f t1 "$(G -C bare.git commit-tree -p main -m moved 'main^{tree}')" >/dev/null
}

echo "== 1 options accepted together"
reset; (cd w && git fetch "${OPTS[@]}" --no-prune -- origin "$SPEC"; echo "exit $?")

echo "== 2 fetch.prune=true, remote.origin.prune=true, --no-prune: gone kept?"
reset; (cd w && git config fetch.prune true && git config remote.origin.prune true &&
  git fetch -q "${OPTS[@]}" --no-prune -- origin "$SPEC"; refs refs/remotes/origin/gone | grep -q . && echo "gone kept" || echo "gone pruned")

echo "== 3 --prune with pruneTags=true (remote and fetch), tagOpt=--tags: tags kept and t1 not moved?"
reset; (cd w && git config remote.origin.pruneTags true && git config fetch.pruneTags true &&
  git config remote.origin.tagOpt --tags && before=$(refs refs/tags) &&
  git fetch -q "${OPTS[@]}" --prune -- origin "$SPEC"; echo "exit $?"
  [ "$before" = "$(refs refs/tags)" ] && echo "tags unchanged" || { echo "tags CHANGED"; refs refs/tags; }
  refs refs/remotes/origin/gone | grep -q . && echo "gone kept" || echo "gone pruned")

echo "== 4 config refspec into refs/heads ignored with --refmap= and explicit refspecs"
reset; (cd w && git branch victim HEAD~0 && v=$(git rev-parse victim) &&
  G -C ../src commit -q --allow-empty -m two && git -C ../bare.git fetch -q ../src main:main &&
  git config --add remote.origin.fetch '+refs/heads/main:refs/heads/victim' &&
  git fetch -q "${OPTS[@]}" --no-prune -- origin "$SPEC"; echo "exit $?"
  [ "$v" = "$(git rev-parse victim)" ] && echo "victim unchanged" || echo "victim MOVED")

echo "== 5 negative refspec and --prune: is an excluded stale ref pruned?"
reset; (cd w && git update-ref refs/remotes/origin/tmp/x HEAD &&
  git fetch -q "${OPTS[@]}" --prune -- origin "$SPEC" '^refs/heads/tmp/*'; echo "exit $?"
  refs refs/remotes/origin/tmp refs/remotes/origin/gone)

echo "== 6 refs/remotes/origin/HEAD created by fetch with explicit refspecs?"
reset; (cd w && git symbolic-ref -d refs/remotes/origin/HEAD;
  git fetch -q "${OPTS[@]}" --no-prune -- origin "$SPEC"; echo "exit $?"; refs refs/remotes/origin/HEAD | grep -q . && echo "HEAD created" || echo "no HEAD")

echo "== 7 non-fast-forward with and without + under --atomic"
reset; (cd w && G -C ../bare.git branch -f keep "$(G -C ../bare.git commit-tree -m rewritten 'main^{tree}')" &&
  G -C ../bare.git branch -f extra main &&
  git fetch "${OPTS[@]}" --no-prune -- origin 'refs/heads/*:refs/remotes/origin/*' 2>&1 | grep -E 'rejected|error' ; echo "exit ${PIPESTATUS[0]}"
  refs refs/remotes/origin/extra | grep -q . && echo "extra written (not atomic)" || echo "extra not written (atomic)"
  git fetch -q "${OPTS[@]}" --no-prune -- origin "$SPEC"; echo "forced exit $?"; refs refs/remotes/origin/keep refs/remotes/origin/extra)

echo "== 8 remote with a refspec but no URL: what does git fetch -- name contact?"
reset; (cd w && git config remote.nourl.fetch '+refs/heads/*:refs/remotes/nourl/*' && G init -q --bare nourl &&
  git fetch -q "${OPTS[@]}" --no-prune -- nourl '+refs/heads/*:refs/remotes/nourl/*' 2>&1; echo "exit $?"
  git remote get-url nourl; rm -rf nourl)

echo "== 9 secrets in errors: insteadOf rewrite to a URL with user-info, query and fragment"
reset; (cd w && git config url."http://tok:s3cr3t@127.0.0.1:9/r.git?k=s3cr3t#s3cr3t".insteadOf "https://example.invalid/r" &&
  git remote add rw https://example.invalid/r &&
  git -c credential.helper= fetch "${OPTS[@]}" --no-prune -- rw '+refs/heads/*:refs/remotes/rw/*' 2>&1; echo "exit $?")

echo "== 10 an invalid refspec in another remote"
reset; (cd w && git config remote.bad.url ../bare.git && git config remote.bad.fetch '+refs/heads/*:refs/remotes/b d/*' &&
  git fetch -q "${OPTS[@]}" --no-prune -- origin "$SPEC" 2>&1; echo "exit $?")

echo "== 11 uploadpack and vcs"
reset; (cd w && git config remote.origin.uploadpack "touch $PWD/pwned; git-upload-pack" &&
  git fetch -q "${OPTS[@]}" --no-prune -- origin "$SPEC"; echo "exit $?"; [ -e pwned ] && echo PWNED || echo "no marker"
  git config remote.v.vcs foo && git config remote.v.url x && git fetch -q "${OPTS[@]}" -- v '+refs/heads/*:refs/remotes/v/*' 2>&1; echo "exit $?")
