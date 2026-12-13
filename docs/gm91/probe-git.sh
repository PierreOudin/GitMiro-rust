#!/usr/bin/env bash
# GM-91 probes: Git CLI behaviours behind the US5.4 contracts. Ephemeral repos only, no network,
# global/system config isolated. Usage: probe-git.sh <workdir>
set -u
W="$1"; rm -rf "$W"; mkdir -p "$W"; cd "$W" || exit 1
export GIT_CONFIG_NOSYSTEM=1 GIT_CONFIG_GLOBAL="$W/empty.gitconfig" GIT_TERMINAL_PROMPT=0 LC_ALL=C
: > "$W/empty.gitconfig"
g() { git -c user.name=t -c user.email=t@t -c init.defaultBranch=main "$@"; }
snap() { # refs + index + worktree + config fingerprint of the clone
  ( cd "$1" && { git for-each-ref --format='%(refname) %(objectname)'; git ls-files -s; git status --porcelain=v2; cat .git/config; } | git hash-object --stdin )
}
echo "git: $(git --version)"

g init -q --bare up1.git; g init -q --bare up2.git
g init -q seed; (cd seed && echo a > a && g add a && g commit -qm a && g branch feat && g branch gone \
  && g push -q ../up1.git main feat gone && g push -q ../up2.git main)
g clone -q up1.git work; (cd work && g remote add second ../up2.git && g fetch -q second && g branch -q --track feat origin/feat)
(cd seed && g push -q ../up1.git --delete gone && echo b > b && g add b && g commit -qm b && g push -q ../up1.git main)
(cd work && echo dirty >> a && echo staged > s && git add s && echo u > untracked)

echo "== 1. fetch.prune=true in repo config: plain fetch prunes; --no-prune overrides"
(cd work && git config fetch.prune true && git fetch -q origin && git for-each-ref --format='%(refname)' refs/remotes/origin | tr '\n' ' '; echo)
(cd seed && g push -q ../up1.git main:gone2) ; (cd work && git fetch -q origin && git -C ../seed push -q ../up1.git --delete gone2)
(cd work && git fetch -q --no-prune origin && echo "after --no-prune: $(git for-each-ref --format='%(refname)' refs/remotes/origin/gone2)"; git config --unset fetch.prune)
(cd work && git config remote.origin.prune true && git fetch -q --no-prune origin && echo "remote.origin.prune + --no-prune keeps: $(git for-each-ref --format='%(refname)' refs/remotes/origin/gone2)" && git fetch -q origin && echo "remote.origin.prune alone (empty = pruned): [$(git for-each-ref --format='%(refname)' refs/remotes/origin/gone2)]"; git config --unset remote.origin.prune)

echo "== 2. fetch leaves index, worktree, HEAD, local branches unchanged (also --prune, --atomic)"
B=$(snap work); (cd work && git fetch -q --no-prune --atomic origin && git fetch -q --prune --atomic second); A=$(snap work)
(cd work && git for-each-ref --format='%(refname) %(objectname)' refs/heads refs/tags > ../heads.txt; git ls-files -s | git hash-object --stdin > ../idx.txt; git status --porcelain=v2 -z | git hash-object --stdin > ../st.txt)
echo "full snapshot changed (remote refs expected): $([ "$B" != "$A" ] && echo yes || echo no)"
(cd work && git fetch -q --prune --atomic origin && cmp -s <(git for-each-ref --format='%(refname) %(objectname)' refs/heads refs/tags) ../heads.txt && cmp -s <(git ls-files -s | git hash-object --stdin) ../idx.txt && cmp -s <(git status --porcelain=v2 -z | git hash-object --stdin) ../st.txt && echo "heads/tags, index, status unchanged by a second fetch --prune: yes")

echo "== 3. --porcelain output (Git >= 2.41; informational, not relied on)"
(cd seed && echo c > c && g add c && g commit -qm c && g push -q ../up1.git main && g push -q ../up1.git main:newb)
(cd work && git fetch --porcelain --no-prune --atomic origin; echo "exit $?")

echo "== 4. configured refspec into the checked-out branch: refused by Git"
(cd work && git config --add remote.origin.fetch '+refs/heads/main:refs/heads/main' && git fetch -q origin 2>&1 | head -2; echo "exit ${PIPESTATUS[0]}"; git config --unset remote.origin.fetch '\+refs/heads/main:refs/heads/main')

echo "== 5. GIT_ALLOW_PROTOCOL blocks ext:: and git:// on fetch"
(cd work && git remote add evil 'ext::sh -c touch% /tmp/gm91-ext-ran' && GIT_ALLOW_PROTOCOL=https:http:ssh:file git fetch -q evil 2>&1 | head -1; ls /tmp/gm91-ext-ran 2>&1 | head -1; git remote remove evil)
(cd work && git remote add plain git://127.0.0.1:9/x && GIT_ALLOW_PROTOCOL=https:http:ssh:file git fetch -q plain 2>&1 | head -1; git remote remove plain)
(cd work && git remote add redirect https://example.invalid/x && git config url."ext::sh -c touch% /tmp/gm91-insteadof-ran #".insteadOf https://example.invalid/ && GIT_ALLOW_PROTOCOL=https:http:ssh:file git fetch -q redirect 2>&1 | head -1; ls /tmp/gm91-insteadof-ran 2>&1 | head -1; echo "get-url (effective): $(git remote get-url redirect)"; git config --remove-section url."ext::sh -c touch% /tmp/gm91-insteadof-ran #"; git remote remove redirect)

echo "== 6. credentials in URL: git remote -v / get-url print them raw; fetch errors"
(cd work && git remote add tok 'https://user:s3cr3t@127.0.0.1:9/x.git' && git remote -v | grep tok | head -1; git -c http.lowSpeedTime=2 fetch -q tok 2>&1 | head -2; git -c transfer.credentialsInUrl=die fetch -q tok 2>&1 | head -1; git remote remove tok)

echo "== 7. remote name validation (git remote add)"
for n in 'ok/name' 'with space' 'a..b' '-x' 'x.lock' 'été'; do (cd work && git remote add -- "$n" ../up2.git >/dev/null 2>&1 && echo "accepted: [$n]" && git remote remove -- "$n" || echo "refused: [$n]"); done
(cd work && git remote add origin ../up2.git 2>&1 | head -1)
(cd work && git remote add x -- '-oProxyCommand=x' 2>&1 | head -1; git remote remove x 2>/dev/null)

echo "== 8. git remote remove: tracking refs and branch.<x>.remote/merge"
(cd work && git branch -q --track t2 second/main && git remote remove second && echo "refs left: [$(git for-each-ref --format='%(refname)' refs/remotes/second)] branch.t2: [$(git config --get-regexp '^branch\.t2\.' | tr '\n' ' ')]")

echo "== 9. git remote rename: refs, branch config, default refspec; custom refspec"
(cd work && git remote rename origin up && echo "refs: $(git for-each-ref --format='%(refname)' refs/remotes/up | wc -l) branch.feat.remote=$(git config branch.feat.remote) fetch=$(git config --get-all remote.up.fetch | tr '\n' ' ')")

echo "== 10. set-url / pushurl / multiple urls"
(cd work && git remote set-url --push up ../up2.git && git remote set-url --add up ../up2.git; git config --get-all remote.up.url; git config --get-all remote.up.pushurl; git remote get-url --all up; git remote get-url --push --all up)

echo "== 11. unreachable remote, missing repo, partial failure across remotes"
(cd work && git remote add missing ../nope.git && git fetch -q missing 2>&1 | head -1; echo "exit ${PIPESTATUS[0]}")
(cd work && git fetch --all -q 2>&1 | head -3; echo "fetch --all exit ${PIPESTATUS[0]}"; git remote remove missing)

echo "== 12. no-op fetch flags exist"
(cd work && git fetch -q --no-prune --no-prune-tags --atomic --no-recurse-submodules --no-write-fetch-head --porcelain up >/dev/null; echo "flags ok: exit $?")
echo "== 13. config scope of remote settings"
(cd work && git config -z --show-scope --show-origin --get-regexp '^remote\.' | tr '\0' ' ' | head -c 400; echo)
echo "== done"
