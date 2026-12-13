#!/usr/bin/env bash
# GM-96 probes: how git pull, git merge --ff-only and git push behave with the options and repository settings that
# matter for a safe pull (fast-forward only) and a controlled push (exact refspec, explicit lease). Throwaway
# repositories only (a bare "remote" and two clones), no global or system config, no credential helper; the only
# network address is 127.0.0.1 (probe 38). Usage: probe-sync.sh <empty work dir>
set -u
HERE=$(cd "$(dirname "$0")" && { pwd -W 2>/dev/null || pwd; })
cd "$1" || exit 1
export GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_NOSYSTEM=1 LC_ALL=C GIT_TERMINAL_PROMPT=0
export GIT_ALLOW_PROTOCOL=https:http:ssh:file
unset GIT_ASKPASS SSH_ASKPASS GCM_INTERACTIVE
# Paths as Git itself prints them (C:/... on Windows): config values are not converted by MSYS.
P=$(pwd -W 2>/dev/null || pwd)
# The work dir never appears in the output (it holds the user's name on Windows). The push porcelain flag " "
# (fast-forward) is printed as "[ ]" so that the recorded outputs pass `git diff --check`.
exec > >(sed -u "s#$P#<work>#g; s#$PWD#<work>#g; s/^ \t/[ ]\t/") 2>&1
G() { git -c user.name=p -c user.email=p@p -c credential.helper= -c init.defaultBranch=main "$@"; }
FETCH=(fetch -q --atomic --refmap= --upload-pack=git-upload-pack --no-recurse-submodules --no-tags --no-prune-tags
       --no-auto-maintenance --no-write-commit-graph --no-prune)
SPEC='+refs/heads/*:refs/remotes/origin/*'
MERGE=(merge --ff-only --no-autostash --no-overwrite-ignore --no-verify-signatures --no-edit --quiet)
PUSH=(push --porcelain --no-follow-tags --no-signed --recurse-submodules=no --receive-pack=git-receive-pack)
git --version

id() { git -C "$1" rev-parse -q --verify "$2" 2>/dev/null || echo none; }
# Commit one line to <file> in <clone>.
cm() { printf '%s\n' "$3" >> "$1/$2"; G -C "$1" add -- "$2" && G -C "$1" commit -q -m "$3"; }
# The other clone publishes a commit on main.
up() { cm b "${2:-f.txt}" "$1" && G -C b push -q origin main; }
fetch_a() { G -C a "${FETCH[@]}" -- origin "$SPEC"; }
# Everything a sync could touch in <clone>: refs, HEAD, status (untracked and ignored), own config, HEAD reflog,
# stashes, file bytes.
snap() {
  git -C "$1" for-each-ref --format='%(refname) %(objectname)'
  echo "HEAD $(git -C "$1" symbolic-ref -q HEAD || echo detached) $(id "$1" HEAD)"
  git -C "$1" status --porcelain=v2 --untracked-files=all --ignored
  git -C "$1" config --local --list
  git -C "$1" reflog --format='%H %gs' -n 3 2>/dev/null
  git -C "$1" stash list
  for f in "$1"/*.txt "$1"/ign/*; do [ -f "$f" ] && echo "$f $(git hash-object "$f")"; done
}
same() { [ "$1" = "$2" ] && echo "state: unchanged" || { echo "state: CHANGED"; diff <(echo "$1") <(echo "$2") | grep '^[<>]'; }; }
# Bare remote r.git with main (f.txt, g.txt, .gitignore ign/), clone a (ours), clone b (another user).
reset() {
  rm -rf r.git r2.git r3.git a b u sub.git subw marker-* *.port
  G init -q --bare r.git
  G clone -q "$P/r.git" a 2>/dev/null
  printf 'one\n' > a/f.txt; printf 'g\n' > a/g.txt; printf 'ign/\n' > a/.gitignore
  G -C a add -A && G -C a commit -q -m base && G -C a push -q origin main
  G clone -q "$P/r.git" b
}
head_verdict() { # <old HEAD> <expected after>
  local now; now=$(id a HEAD)
  if [ "$now" = "$1" ]; then echo "HEAD unchanged"
  elif [ "$now" = "$2" ]; then echo "HEAD fast-forwarded to the upstream"
  else echo "HEAD moved elsewhere: $(git -C a log -1 --format='%p / %s' HEAD) (parents / subject)"; fi
}

echo; echo "######## A. git pull --ff-only (approach 1): what repository settings do to it"

echo "== 1 pull.rebase=true, diverged: does --ff-only win or does it rebase?"
reset; up remote1; cm a g.txt local1; L=$(id a HEAD); git -C a config pull.rebase true
(cd a && G pull --ff-only -q 2>&1 | head -3; echo "exit ${PIPESTATUS[0]}"); head_verdict "$L" none

echo "== 2 branch.main.rebase=true, diverged"
reset; up remote1; cm a g.txt local1; L=$(id a HEAD); git -C a config branch.main.rebase true
(cd a && G pull --ff-only -q 2>&1 | head -3; echo "exit ${PIPESTATUS[0]}"); head_verdict "$L" none

echo "== 3 pull.ff=false, behind: fast-forward or merge commit?"
reset; up remote1; L=$(id a HEAD); R=$(id b HEAD); git -C a config pull.ff false
(cd a && G pull --ff-only -q 2>&1 | head -3; echo "exit ${PIPESTATUS[0]}"); head_verdict "$L" "$R"

echo "== 4 side effects of the fetch inside git pull: tag auto-follow, configured refspec, FETCH_HEAD"
reset; up remote1; G -C b tag -a -m t t1 && G -C b push -q origin t1
G -C a branch victim; V=$(id a victim); git -C a config --add remote.origin.fetch '+refs/heads/main:refs/heads/victim'
(cd a && G pull --ff-only -q 2>&1 | head -3; echo "exit ${PIPESTATUS[0]}")
echo "tag t1 created locally: $([ "$(id a refs/tags/t1)" != none ] && echo yes || echo no)"
echo "local branch victim moved by the pull's fetch: $([ "$(id a victim)" != "$V" ] && echo yes || echo no)"
echo "FETCH_HEAD written: $([ -f a/.git/FETCH_HEAD ] && echo yes || echo no)"

echo "== 5 pull.autostash=true, behind, unstaged change to a file the upstream also changes"
reset; up remote1; git -C a config pull.autostash true; printf 'mine\n' >> a/f.txt
(cd a && G pull --ff-only -q 2>&1 | head -4; echo "exit ${PIPESTATUS[0]}")
echo "status after: $(git -C a status --porcelain | tr '\n' ' ') stashes: $(git -C a stash list | wc -l)"

echo; echo "######## B. fetch (GM-93 options) then git merge --ff-only <exact oid> (approach 2)"
echo "merge options: ${MERGE[*]}"

echo "== 6 behind: fast-forward to the fetched id; what else is written?"
reset; up remote1; fetch_a; O=$(id a refs/remotes/origin/main); L=$(id a HEAD); B=$(snap a)
G -C a "${MERGE[@]}" "$O"; echo "exit $?"; head_verdict "$L" "$O"
echo "reflog: $(git -C a reflog -1 --format='%gs' HEAD) | branch reflog: $(git -C a reflog -1 --format='%gs' refs/heads/main)"
echo "ORIG_HEAD = old HEAD: $([ "$(id a ORIG_HEAD)" = "$L" ] && echo yes || echo "no ($(id a ORIG_HEAD))")"
diff <(echo "$B") <(snap a) | grep '^[<>]' | sed 's/[0-9a-f]\{40\}/<id>/g'

echo "== 7 ahead only: merge of the upstream id"
reset; cm a g.txt local1; fetch_a; O=$(id a refs/remotes/origin/main); B=$(snap a)
G -C a "${MERGE[@]}" "$O" 2>&1; echo "exit $?"; same "$B" "$(snap a)"

echo "== 8 diverged: refused, nothing written?"
reset; up remote1; cm a g.txt local1; fetch_a; O=$(id a refs/remotes/origin/main); B=$(snap a)
G -C a "${MERGE[@]}" "$O" 2>&1; echo "exit $?"; same "$B" "$(snap a)"

echo "== 9 exact id: the upstream moves again (and is fetched) after the id was captured"
reset; up remote1; fetch_a; O=$(id a refs/remotes/origin/main); up remote2; fetch_a; O2=$(id a refs/remotes/origin/main)
G -C a "${MERGE[@]}" "$O"; echo "exit $?"
echo "HEAD = captured id: $([ "$(id a HEAD)" = "$O" ] && echo yes || echo no); tracking ref now newer: $([ "$O2" != "$O" ] && echo yes || echo no)"

echo "== 10 merge.ff=false, branch.main.mergeOptions=--no-ff, merge.autostash, merge.verifySignatures, pull.rebase"
for opts in plain gitmiro; do
  reset; up remote1; fetch_a; O=$(id a refs/remotes/origin/main); L=$(id a HEAD)
  for kv in merge.ff=false branch.main.mergeOptions=--no-ff merge.autostash=true merge.verifySignatures=true pull.rebase=true; do
    git -C a config "${kv%%=*}" "${kv#*=}"; done
  if [ $opts = plain ]; then G -C a merge --ff-only -q "$O" 2>&1 | head -2; else G -C a "${MERGE[@]}" "$O" 2>&1 | head -2; fi
  echo "[$opts] exit ${PIPESTATUS[0]}: $(head_verdict "$L" "$O")"
done

echo "== 11 unstaged change to a file the upstream changes, merge.autostash=true"
reset; up remote1; fetch_a; O=$(id a refs/remotes/origin/main); git -C a config merge.autostash true
printf 'mine\n' >> a/f.txt; B=$(snap a)
G -C a "${MERGE[@]}" "$O" 2>&1 | head -3; echo "exit ${PIPESTATUS[0]}"; same "$B" "$(snap a)"
G -C a merge --ff-only -q "$O" 2>&1 | head -3; echo "without --no-autostash: exit ${PIPESTATUS[0]}, status $(git -C a status --porcelain | tr '\n' ' '), HEAD $( [ "$(id a HEAD)" = "$O" ] && echo moved || echo kept), stashes $(git -C a stash list | wc -l)"

echo "== 12 unstaged change to a file the upstream does not change"
reset; up remote1; fetch_a; O=$(id a refs/remotes/origin/main); printf 'mine\n' >> a/g.txt; L=$(id a HEAD)
G -C a "${MERGE[@]}" "$O" 2>&1 | head -2; echo "exit ${PIPESTATUS[0]}: $(head_verdict "$L" "$O"), status $(git -C a status --porcelain | tr '\n' ' ')"

echo "== 13 staged change to a file the upstream does not change"
reset; up remote1; fetch_a; O=$(id a refs/remotes/origin/main); printf 'mine\n' >> a/g.txt; G -C a add g.txt; L=$(id a HEAD)
G -C a "${MERGE[@]}" "$O" 2>&1 | head -2; echo "exit ${PIPESTATUS[0]}: $(head_verdict "$L" "$O"), status $(git -C a status --porcelain | tr '\n' ' ')"

echo "== 14 untracked file the upstream adds (colliding) / untracked file elsewhere"
reset; up remote1 new.txt; fetch_a; O=$(id a refs/remotes/origin/main); printf 'local\n' > a/new.txt; B=$(snap a)
G -C a "${MERGE[@]}" "$O" 2>&1 | head -3; echo "exit ${PIPESTATUS[0]}"; same "$B" "$(snap a)"
reset; up remote1; fetch_a; O=$(id a refs/remotes/origin/main); printf 'local\n' > a/other.txt; L=$(id a HEAD)
G -C a "${MERGE[@]}" "$O"; echo "exit $?: $(head_verdict "$L" "$O"), other.txt kept: $(cat a/other.txt)"

echo "== 15 ignored file the upstream adds (ign/x.txt): default merge vs --no-overwrite-ignore"
for opts in plain gitmiro; do
  reset; mkdir -p b/ign; printf 'theirs\n' > b/ign/x.txt; G -C b add -f ign/x.txt; G -C b commit -q -m ign; G -C b push -q origin main
  fetch_a; O=$(id a refs/remotes/origin/main); mkdir -p a/ign; printf 'precious\n' > a/ign/x.txt
  if [ $opts = plain ]; then G -C a merge --ff-only -q "$O" 2>&1 | head -3; else G -C a "${MERGE[@]}" "$O" 2>&1 | head -3; fi
  echo "[$opts] exit ${PIPESTATUS[0]}, ign/x.txt now: $(cat a/ign/x.txt)"
done

echo "== 16 hooks run by a fast-forward merge (post-merge, reference-transaction)"
reset; up remote1; fetch_a; O=$(id a refs/remotes/origin/main)
for h in post-merge reference-transaction post-checkout; do printf '#!/bin/sh\necho %s >> "%s/marker-hooks"\n' "$h" "$P" > "a/.git/hooks/$h"; chmod +x "a/.git/hooks/$h"; done
G -C a "${MERGE[@]}" "$O"; echo "exit $?, hooks run: $(sort marker-hooks 2>/dev/null | uniq -c | tr -s ' \n' ' ')"

echo "== 17 detached HEAD"
reset; up remote1; fetch_a; O=$(id a refs/remotes/origin/main); G -C a checkout -q --detach; L=$(id a HEAD)
G -C a "${MERGE[@]}" "$O"; echo "exit $?: $(head_verdict "$L" "$O"), HEAD: $(git -C a symbolic-ref -q HEAD || echo detached), main moved: $([ "$(id a main)" = "$O" ] && echo yes || echo no)"

echo "== 18 unborn branch (repository without commit) with a fetched upstream"
reset; G init -q u; G -C u remote add origin "$P/r.git"; G -C u "${FETCH[@]}" -- origin "$SPEC"; O=$(id u refs/remotes/origin/main)
G -C u "${MERGE[@]}" "$O" 2>&1 | head -2; echo "exit ${PIPESTATUS[0]}, HEAD now: $(id u HEAD | cut -c1-7) on $(git -C u symbolic-ref -q HEAD)"

echo; echo "######## C. git push with an explicit remote and refspec"
echo "push options: ${PUSH[*]}"

echo "== 20 explicit refspec vs remote.origin.push, push.default=matching, remote.pushDefault, branch.main.pushRemote"
reset; G init -q --bare r2.git; G -C a remote add other "$P/r2.git"
G -C a checkout -q -b side; cm a g.txt side-only; G -C a checkout -q main
git -C a config remote.origin.push 'refs/heads/*:refs/heads/*'; git -C a config push.default matching
git -C a config remote.pushDefault other; git -C a config branch.main.pushRemote other
cm a f.txt c1; C=$(id a HEAD)
echo "plain 'git push' would do: $(G -C a push --dry-run --porcelain 2>&1 | grep -v '^Done' | tr '\n' ' ')"
G -C a "${PUSH[@]}" origin "$C:refs/heads/main" 2>&1 | grep -v '^Done'; echo "exit ${PIPESTATUS[0]}"
echo "r.git main = C: $([ "$(id r.git main)" = "$C" ] && echo yes || echo no); r.git side: $(id r.git side | cut -c1-7); r2.git main: $(id r2.git main | cut -c1-7)"

echo "== 21 push.followTags=true: annotated tag on the pushed commit"
for opts in with-config-and-no-follow-tags with-config-plain; do
  reset; cm a f.txt c1; C=$(id a HEAD); G -C a tag -a -m v v1; git -C a config push.followTags true
  if [ $opts = with-config-plain ]; then G -C a push -q origin "$C:refs/heads/main"; else G -C a "${PUSH[@]}" -q origin "$C:refs/heads/main" >/dev/null; fi
  echo "[$opts] r.git v1: $(id r.git refs/tags/v1 | cut -c1-7)"
done

echo "== 22 remote.origin.mirror=true with an explicit refspec"
reset; cm a f.txt c1; C=$(id a HEAD); git -C a config remote.origin.mirror true
G -C a "${PUSH[@]}" origin "$C:refs/heads/main" 2>&1 | head -2; echo "exit ${PIPESTATUS[0]}, r.git main = C: $([ "$(id r.git main)" = "$C" ] && echo yes || echo no)"

echo "== 23 several URLs / several push URLs"
reset; G init -q --bare r2.git; G init -q --bare r3.git; git -C a config --add remote.origin.url "$P/r2.git"
cm a f.txt c1; C=$(id a HEAD)
echo "get-url --push --all: $(git -C a remote get-url --push --all origin | sed "s#$P/##" | tr '\n' ' ')"
G -C a "${PUSH[@]}" origin "$C:refs/heads/main" 2>&1 | grep -E '^(To|[ *!=+-]\s)'; echo "exit ${PIPESTATUS[0]}"
echo "two url values -> r.git main=C: $([ "$(id r.git main)" = "$C" ] && echo yes || echo no), r2.git main=C: $([ "$(id r2.git main)" = "$C" ] && echo yes || echo no)"
git -C a config --unset-all remote.origin.url; git -C a config remote.origin.url "$P/r.git"
git -C a config --add remote.origin.pushurl "$P/r2.git"; git -C a config --add remote.origin.pushurl "$P/r3.git"; cm a f.txt c2; C=$(id a HEAD)
G -C a "${PUSH[@]}" -q origin "$C:refs/heads/main" >/dev/null 2>&1; echo "exit $?"
echo "two pushurl values -> r.git=C: $([ "$(id r.git main)" = "$C" ] && echo yes || echo no), r2.git=C: $([ "$(id r2.git main)" = "$C" ] && echo yes || echo no), r3.git=C: $([ "$(id r3.git main)" = "$C" ] && echo yes || echo no)"

echo "== 24 url.<base>.pushInsteadOf and insteadOf"
reset; G init -q --bare r2.git; cm a f.txt c1; C=$(id a HEAD)
git -C a config "url.$P/r2.git.pushInsteadOf" "$P/r.git"
echo "get-url: $(git -C a remote get-url origin | sed "s#$P/##"), get-url --push: $(git -C a remote get-url --push origin | sed "s#$P/##")"
G -C a "${PUSH[@]}" -q origin "$C:refs/heads/main" >/dev/null 2>&1
echo "pushInsteadOf -> r.git=C: $([ "$(id r.git main)" = "$C" ] && echo yes || echo no), r2.git=C: $([ "$(id r2.git main)" = "$C" ] && echo yes || echo no)"
git -C a config remote.origin.pushurl "$P/r.git"
echo "with an explicit pushurl: get-url --push: $(git -C a remote get-url --push origin | sed "s#$P/##")"
git -C a config --unset remote.origin.pushurl; git -C a config --remove-section "url.$P/r2.git"
git -C a config "url.$P/r2.git.insteadOf" "$P/r.git"
echo "insteadOf only: get-url --push: $(git -C a remote get-url --push origin | sed "s#$P/##")"

echo "== 25 remote.origin.receivepack runs a command; --receive-pack=git-receive-pack overrides it"
reset; cm a f.txt c1; C=$(id a HEAD); M="$P/marker-rp"
git -C a config remote.origin.receivepack "touch '$M'; git-receive-pack"
G -C a push -q origin "$C:refs/heads/main" 2>/dev/null; echo "configured receivepack ran: $([ -e "$M" ] && echo yes || echo no)"; rm -f "$M"
cm a f.txt c2; C=$(id a HEAD)
G -C a "${PUSH[@]}" -q origin "$C:refs/heads/main" >/dev/null 2>&1; echo "exit $? with --receive-pack, ran: $([ -e "$M" ] && echo yes || echo no)"

echo "== 26 ext:: push URL with GIT_ALLOW_PROTOCOL"
reset; cm a f.txt c1; C=$(id a HEAD); M="$P/marker-ext"
git -C a config remote.origin.pushurl "ext::sh -c touch% $M"
G -C a "${PUSH[@]}" origin "$C:refs/heads/main" 2>&1 | head -1; echo "marker: $([ -e "$M" ] && echo created || echo absent)"

echo "== 27 push.autoSetupRemote=true and -u with an explicit refspec"
reset; G -C a checkout -q -b feat; cm a f.txt c1; C=$(id a HEAD); git -C a config push.autoSetupRemote true
G -C a "${PUSH[@]}" -q origin "$C:refs/heads/feat" >/dev/null 2>&1
echo "after push <id>:refs/heads/feat with autoSetupRemote: branch.feat.remote=$(git -C a config branch.feat.remote || echo unset)"
G -C a "${PUSH[@]}" -u origin "$C:refs/heads/feat" 2>&1 | grep -iv '^done\|^To \|^=' | head -2
echo "after -u <id>:...: branch.feat.merge=$(git -C a config branch.feat.merge || echo unset)"
G -C a "${PUSH[@]}" -u origin "refs/heads/feat:refs/heads/feat" >/dev/null 2>&1
echo "after -u refs/heads/feat:...: branch.feat.merge=$(git -C a config branch.feat.merge || echo unset)"

echo "== 28 exact id: the local branch moves after the id was captured; tracking ref update; porcelain output"
reset; cm a f.txt c1; C=$(id a HEAD); cm a f.txt c2-after-confirmation
G -C a "${PUSH[@]}" origin "$C:refs/heads/main" 2>&1 | sed "s#$P/##"; echo "exit ${PIPESTATUS[0]}"
echo "r.git main = captured: $([ "$(id r.git main)" = "$C" ] && echo yes || echo no); refs/remotes/origin/main = captured: $([ "$(id a refs/remotes/origin/main)" = "$C" ] && echo yes || echo no)"

echo "== 29 non-fast-forward without lease or +"
reset; up remote1; X=$(id b HEAD); cm a g.txt local1; Y=$(id a HEAD); T=$(id a refs/remotes/origin/main)
G -C a "${PUSH[@]}" origin "$Y:refs/heads/main" 2>&1 | sed "s#$P/##"; echo "exit ${PIPESTATUS[0]}"
echo "r.git main = other's: $([ "$(id r.git main)" = "$X" ] && echo yes || echo no); tracking unchanged: $([ "$(id a refs/remotes/origin/main)" = "$T" ] && echo yes || echo no)"

echo "== 30 explicit lease, remote still at the expected id: rewritten"
reset; up remote1; fetch_a; E=$(id a refs/remotes/origin/main); cm a g.txt local1; Y=$(id a HEAD)
G -C a "${PUSH[@]}" "--force-with-lease=refs/heads/main:$E" origin "$Y:refs/heads/main" 2>&1 | sed "s#$P/##"; echo "exit ${PIPESTATUS[0]}"
echo "r.git main = ours: $([ "$(id r.git main)" = "$Y" ] && echo yes || echo no)"

echo "== 31 stale lease: the other clone pushed after the expected id was read"
reset; up remote1; fetch_a; E=$(id a refs/remotes/origin/main); up remote2; X2=$(id b HEAD); cm a g.txt local1; Y=$(id a HEAD)
G -C a "${PUSH[@]}" "--force-with-lease=refs/heads/main:$E" origin "$Y:refs/heads/main" 2>&1 | sed "s#$P/##"; echo "exit ${PIPESTATUS[0]}"
echo "r.git main = other's: $([ "$(id r.git main)" = "$X2" ] && echo yes || echo no)"
echo "same, after a fetch that moved the tracking ref (lease still the id read before):"
fetch_a; G -C a "${PUSH[@]}" "--force-with-lease=refs/heads/main:$E" origin "$Y:refs/heads/main" 2>&1 | grep -E '^!'; echo "r.git main = other's: $([ "$(id r.git main)" = "$X2" ] && echo yes || echo no)"
echo "contrast, --force-with-lease without a value after that fetch:"
G -C a push -q --force-with-lease origin "$Y:refs/heads/main" 2>&1 | head -1; echo "r.git main = ours (other's commit lost): $([ "$(id r.git main)" = "$Y" ] && echo yes || echo no)"

echo "== 32 lease on a branch the other clone deleted"
reset; G -C a branch feat; G -C a push -q origin feat; fetch_a; E=$(id a refs/remotes/origin/feat); G -C b push -q origin --delete feat
G -C a checkout -q feat; cm a g.txt local1; Y=$(id a HEAD)
G -C a "${PUSH[@]}" "--force-with-lease=refs/heads/feat:$E" origin "$Y:refs/heads/feat" 2>&1 | sed "s#$P/##"; echo "exit ${PIPESTATUS[0]}, r.git feat: $(id r.git feat | cut -c1-7)"

echo "== 33 lease with an empty expected value (must not exist)"
reset; cm a f.txt c1; C=$(id a HEAD)
G -C a "${PUSH[@]}" "--force-with-lease=refs/heads/new:" origin "$C:refs/heads/new" 2>&1 | grep -E '^[ *!=+-]\s'; echo "exit ${PIPESTATUS[0]} (absent)"
cm a f.txt c2; C2=$(id a HEAD)
G -C a "${PUSH[@]}" "--force-with-lease=refs/heads/new:" origin "$C2:refs/heads/new" 2>&1 | grep -E '^[ *!=+-]\s'; echo "exit ${PIPESTATUS[0]} (present), r.git new = first: $([ "$(id r.git new)" = "$C" ] && echo yes || echo no)"

echo "== 34 normal push as compare-and-swap: lease = id shown, remote moved but our commit contains it"
reset; E=$(id a HEAD); up remote1; fetch_a; G -C a "${MERGE[@]}" refs/remotes/origin/main; cm a g.txt local1; Y=$(id a HEAD)
G -C a "${PUSH[@]}" "--force-with-lease=refs/heads/main:$E" origin "$Y:refs/heads/main" 2>&1 | grep -E '^[ *!=+-]\s'; echo "with lease (stale id): exit ${PIPESTATUS[0]}"
G -C a "${PUSH[@]}" origin "$Y:refs/heads/main" 2>&1 | grep -E '^[ *!=+-]\s'; echo "without lease: exit ${PIPESTATUS[0]}"

echo "== 35 server refusal: pre-receive hook declines (protected branch)"
reset; printf '#!/bin/sh\necho "main is protected" >&2\nexit 1\n' > r.git/hooks/pre-receive; chmod +x r.git/hooks/pre-receive
cm a f.txt c1; C=$(id a HEAD); T=$(id a refs/remotes/origin/main)
G -C a "${PUSH[@]}" origin "$C:refs/heads/main" 2>&1 | sed "s#$P/##"; echo "exit ${PIPESTATUS[0]}"
echo "tracking unchanged: $([ "$(id a refs/remotes/origin/main)" = "$T" ] && echo yes || echo no)"

echo "== 36 server receive.denyNonFastForwards=true and a valid explicit lease"
reset; git -C r.git config receive.denyNonFastForwards true; up remote1; fetch_a; E=$(id a refs/remotes/origin/main); cm a g.txt local1; Y=$(id a HEAD)
G -C a "${PUSH[@]}" "--force-with-lease=refs/heads/main:$E" origin "$Y:refs/heads/main" 2>&1 | sed "s#$P/##"; echo "exit ${PIPESTATUS[0]}"

echo "== 37 pre-push hook: runs, what it reads, and a refusal"
reset; cm a f.txt c1; C=$(id a HEAD); cm a f.txt c2
printf '#!/bin/sh\necho "args: $*" > "%s/marker-prepush"\ncat >> "%s/marker-prepush"\nexit 0\n' "$P" "$P" > a/.git/hooks/pre-push; chmod +x a/.git/hooks/pre-push
G -C a "${PUSH[@]}" -q origin "$C:refs/heads/main" >/dev/null 2>&1; echo "exit $?"; sed "s#$P/##; s/[0-9a-f]\{40\}/<id>/g" marker-prepush
printf '#!/bin/sh\necho "blocked by pre-push" >&2\nexit 1\n' > a/.git/hooks/pre-push; B=$(id r.git main)
G -C a "${PUSH[@]}" origin "HEAD:refs/heads/main" 2>&1 | sed "s#$P/##"; echo "exit ${PIPESTATUS[0]}, remote unchanged: $([ "$(id r.git main)" = "$B" ] && echo yes || echo no)"

echo "== 38 authentication refused (HTTP 401 on 127.0.0.1): message and secrets"
reset; cm a f.txt c1; C=$(id a HEAD)
PY=""; for p in python3 python; do [ "$($p -c 'print(1)' 2>/dev/null)" = 1 ] && PY=$p && break; done
if [ -n "$PY" ]; then
  $PY "$HERE/http401.py" > srv.port & SRV=$!; for i in 1 2 3 4 5 6 7 8 9 10; do [ -s srv.port ] && break; sleep 0.5; done; PORT=$(head -1 srv.port)
  for url in "http://127.0.0.1:$PORT/r.git?token=S3CRET#S3CRET" "http://user:S3CRET@127.0.0.1:$PORT/r.git"; do
    out=$(G -C a "${PUSH[@]}" "$url" "$C:refs/heads/main" 2>&1); echo "exit $?: $(echo "$out" | head -3 | tr '\n' '|')"
    echo "secret in output: $(echo "$out" | grep -c S3CRET) line(s)"
  done
  kill $SRV 2>/dev/null
else echo "no python: skipped"; fi

echo "== 39 cancel: the client is stopped 1 s in, while a server hook sleeps 3 s (pre-receive: before the update,"
echo "   post-receive: after it)"
for case in pre-receive:client-only pre-receive:tree post-receive:client-only post-receive:tree; do
  hook=${case%%:*}; mode=${case#*:}
  reset; printf '#!/bin/sh\nsleep 3\n' > "r.git/hooks/$hook"; chmod +x "r.git/hooks/$hook"; cm a f.txt c1; C=$(id a HEAD)
  if [ $mode = tree ] && command -v setsid >/dev/null; then setsid git -C a "${PUSH[@]}" -q origin "$C:refs/heads/main" >/dev/null 2>&1 & PID=$!
  else (exec git -C a "${PUSH[@]}" -q origin "$C:refs/heads/main" >/dev/null 2>&1) & PID=$!; fi
  sleep 1
  if [ $mode = client-only ]; then kill -9 $PID 2>/dev/null
  elif [ -r /proc/$PID/winpid ]; then taskkill //T //F //PID "$(cat /proc/$PID/winpid)" >/dev/null 2>&1
  else kill -9 -- -$PID 2>/dev/null; fi
  wait $PID 2>/dev/null; echo "[$hook, $mode] just after the stop: r.git main = pushed id: $([ "$(id r.git main)" = "$C" ] && echo yes || echo no)"
  sleep 4; echo "[$hook, $mode] 4 s later: r.git main = pushed id: $([ "$(id r.git main)" = "$C" ] && echo yes || echo no), tracking = pushed id: $([ "$(id a refs/remotes/origin/main)" = "$C" ] && echo yes || echo no)"
done

echo "== 40 push.recurseSubmodules=check with an unpushed submodule commit"
reset; G init -q --bare sub.git; G clone -q "$P/sub.git" subw 2>/dev/null; cm subw s.txt s1; G -C subw push -q origin main
G -C a -c protocol.file.allow=always submodule --quiet add "$P/sub.git" sub 2>&1 | head -1; G -C a commit -q -m "add sub"
cm a/sub s.txt s2-unpushed; G -C a add sub; G -C a commit -q -m "bump sub"; C=$(id a HEAD); git -C a config push.recurseSubmodules check
G -C a push -q origin "$C:refs/heads/main" 2>&1 | head -2; echo "without override: exit ${PIPESTATUS[0]}"
G -C a "${PUSH[@]}" -q origin "$C:refs/heads/main" >/dev/null 2>&1; echo "with --recurse-submodules=no: exit $?, r.git main = C: $([ "$(id r.git main)" = "$C" ] && echo yes || echo no)"

echo "== 41 push.gpgSign=true (server without push certificates)"
reset; cm a f.txt c1; C=$(id a HEAD); git -C a config push.gpgSign true
G -C a push -q origin "$C:refs/heads/main" 2>&1 | head -1; echo "without --no-signed: exit ${PIPESTATUS[0]}"
G -C a "${PUSH[@]}" -q origin "$C:refs/heads/main" >/dev/null 2>&1; echo "with --no-signed: exit $?"
echo; echo "done"
