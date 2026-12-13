#!/usr/bin/env bash
# GM-91 follow-up probes (run after probe-git.sh on the same workdir).
set -u
W="$1"; cd "$W/work" || exit 1
export GIT_CONFIG_NOSYSTEM=1 GIT_CONFIG_GLOBAL="$W/empty.gitconfig" GIT_TERMINAL_PROMPT=0 LC_ALL=C

echo "== 4b. configured refspec with a refs/heads destination moves a non-checked-out local branch"
git branch -q -f victim "$(git rev-parse HEAD)"
V0=$(git rev-parse victim); U=$(git rev-parse up/main)
echo "victim=$V0 up/main=$U (must differ)"
git config --add remote.up.fetch '+refs/heads/main:refs/heads/victim'
git fetch -q up; echo "exit $? victim now=$(git rev-parse victim) moved: $([ "$(git rev-parse victim)" != "$V0" ] && echo yes || echo no)"
git config --unset remote.up.fetch '\+refs/heads/main:refs/heads/victim'
echo "reflog keeps the old id: $(git reflog show --format=%H victim | grep -c "$V0")"

echo "== 4c. a command-line refspec does NOT stop the configured refspecs (opportunistic update)"
git config --add remote.up.fetch '+refs/heads/main:refs/heads/victim2'
git fetch -q up '+refs/heads/*:refs/remotes/up/*'; echo "exit $? victim2 created: $(git rev-parse -q --verify refs/heads/victim2 >/dev/null && echo yes || echo no)"
git branch -q -D victim2
echo "== 4d. --refmap= (empty) + explicit refspecs ignores the configured ones"
git fetch -q --refmap= --prune --atomic up '+refs/heads/*:refs/remotes/up/*'; echo "exit $? victim2 created: $(git rev-parse -q --verify refs/heads/victim2 >/dev/null && echo yes || echo no)"
git config --unset remote.up.fetch '\+refs/heads/main:refs/heads/victim2'

echo "== 15. config-driven commands: remote.<name>.uploadpack, remote.<name>.vcs"
M="$W/uploadpack-ran"; rm -f "$M"
git config remote.up.uploadpack "touch '$M'; git-upload-pack"
git fetch -q up; echo "configured uploadpack ran: $([ -e "$M" ] && echo yes || echo no)"; rm -f "$M"
git fetch -q --upload-pack=git-upload-pack up; echo "exit $? with --upload-pack=git-upload-pack, ran: $([ -e "$M" ] && echo yes || echo no)"
git config --unset remote.up.uploadpack
git remote add v file:///nonexistent && git config remote.v.vcs foo && GIT_ALLOW_PROTOCOL=https:http:ssh:file git fetch -q v 2>&1 | head -1; git remote remove v
GIT_ALLOW_PROTOCOL=https:http:ssh:file git -c protocol.file.allow=never fetch -q up; echo "GIT_ALLOW_PROTOCOL wins over protocol.file.allow=never: exit $?"

echo "== 7b. option-like remote name and URL"
git remote add -- -x ../up2.git 2>&1 | head -1
git fetch -q -x 2>&1 | head -1; echo "fetch -x exit ${PIPESTATUS[0]}"
git fetch -q -- -x 2>&1 | head -1; echo "fetch -- -x exit ${PIPESTATUS[0]}"
git remote remove -- -x 2>&1 | head -1
git remote add dash -- '-oProxyCommand=true' 2>&1 | head -1; echo "remote add with -url exit ${PIPESTATUS[0]}: url=[$(git config remote.dash.url)]"
git fetch -q dash 2>&1 | head -1; git remote remove dash 2>/dev/null
git remote add sshdash 'ssh://-oProxyCommand=true/x' && GIT_ALLOW_PROTOCOL=https:http:ssh:file git fetch -q sshdash 2>&1 | head -1; git remote remove sshdash

echo "== 14. remote rename onto an existing name / remove a missing remote"
git remote add other ../up2.git; git remote rename other up 2>&1 | head -1; git remote remove other
git remote remove nosuch 2>&1 | head -1; echo "exit ${PIPESTATUS[0]}"
echo "== done"
