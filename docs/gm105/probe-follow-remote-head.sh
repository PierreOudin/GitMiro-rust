#!/usr/bin/env bash
# GM-105: does a GitMiro fetch create or move refs/remotes/<name>/HEAD, by Git version?
# Usage: probe-follow-remote-head.sh <git bin dir> <empty work dir>
# Runs the exact command line of fetch_one (src-tauri/src/fetch.rs, git_command and the tests' -c settings), before
# the fix (fix=0) and with the GM-105 fix (fix=1: --config-env=remote.<name>.followRemoteHEAD=<env var> = never).
# Temporary repositories only, no system or global config, no credential, no network (file transport).
set -u  # empty arrays are expanded as ${a[@]+"${a[@]}"} for the bash 3.2 of macOS
BIN=$1
W=$2
export PATH="$BIN:$PATH"
export HOME="$W/home" XDG_CONFIG_HOME="$W/home/.config" GIT_CONFIG_NOSYSTEM=1 GIT_CONFIG_GLOBAL=/dev/null
export LC_ALL=C GIT_TERMINAL_PROMPT=0
unset GIT_CONFIG_COUNT GIT_CONFIG_PARAMETERS GIT_DIR GIT_WORK_TREE
mkdir -p "$HOME"
ID=(-c user.name=t -c user.email=t@example.invalid -c init.defaultBranch=main)
V=$(git --version)
echo "# $V ($(command -v git))"

# Remote-tracking refs with their symref target: what a fetch may change.
refs() { git -C "$1" for-each-ref --format='%(refname) %(objectname:short) %(symref)' refs/remotes | sort; }

# fetch_one's command line. $1 repo, $2 remote, $3 fix (0|1), then the refspecs GitMiro passes; extra options before
# `--` in the array OPTS (pull: --write-fetch-head).
OPTS=()
gm_fetch() {
    local repo=$1 name=$2 fix=$3 pre=()
    shift 3
    [ "$fix" = 1 ] && pre=("--config-env=remote.$name.followRemoteHEAD=GITMIRO_FOLLOW_REMOTE_HEAD")
    GITMIRO_FOLLOW_REMOTE_HEAD=never GIT_ALLOW_PROTOCOL=https:http:ssh:file \
        git -c core.fsmonitor=false -c log.showSignature=false -c credential.helper= -c core.askPass= \
        -C "$repo" ${pre[@]+"${pre[@]}"} fetch --atomic --refmap= --upload-pack=git-upload-pack --no-recurse-submodules \
        --no-tags --no-prune-tags --no-auto-maintenance --no-write-commit-graph --no-prune ${OPTS[@]+"${OPTS[@]}"} -- "$name" "$@"
}

configured() { git -C "$1" config --get-all "remote.$2.fetch"; }

# A bare upstream (HEAD -> main; branches main, keep, gone, tmp/x) and a local repository with `origin` added by
# `git remote add` (no fetch yet, so no origin/HEAD). Prints the local repository path.
fixture() {
    local d
    d=$(mktemp -d "$W/s.XXXXXX")
    git "${ID[@]}" init -q "$d/seed"
    git "${ID[@]}" -C "$d/seed" commit -q --allow-empty -m u1
    for b in gone keep tmp/x; do git -C "$d/seed" branch "$b"; done
    git clone -q --bare "$d/seed" "$d/up.git"
    git "${ID[@]}" init -q "$d/ours"
    git "${ID[@]}" -C "$d/ours" commit -q --allow-empty -m local
    git -C "$d/ours" remote add origin "$d/up.git"
    echo "$d/ours"
}
up() { echo "${1%/ours}/up.git"; }

# Runs "$@" against the repository $2 and prints the exit code, the ref changes and Git's stderr.
probe() {
    local label=$1 repo=$2 before after rc
    shift 2
    before=$(refs "$repo")
    "$@" >"$W/out" 2>"$W/err"
    rc=$?
    after=$(refs "$repo")
    echo "$label | exit=$rc"
    if [ "$before" = "$after" ]; then
        echo "    refs/remotes unchanged"
    else
        diff <(echo "$before") <(echo "$after") | grep -E '^[<>] .+' | sed 's/^/    /'
    fi
    grep -v '^ \|^From \|^remote:' "$W/err" | sed 's/^/    stderr: /' | head -4
}

set_frh() { # repo value|unset
    if [ "$2" = unset ]; then git -C "$1" config --unset-all remote.origin.followRemoteHEAD 2>/dev/null || true
    else git -C "$1" config remote.origin.followRemoteHEAD "$2"; fi
}

echo "## 1. origin/HEAD absent, configured refspec passed explicitly (fetch_one), followRemoteHEAD values"
for frh in unset create warn always never; do
    for fix in 0 1; do
        r=$(fixture)
        set_frh "$r" "$frh"
        probe "absent frh=$frh fix=$fix" "$r" gm_fetch "$r" origin "$fix" $(configured "$r" origin)
    done
done

echo "## 2. origin/HEAD present, same target as the remote HEAD"
for frh in unset always; do
    for fix in 0 1; do
        r=$(fixture)
        gm_fetch "$r" origin 1 $(configured "$r" origin) 2>/dev/null
        git -C "$r" symbolic-ref refs/remotes/origin/HEAD refs/remotes/origin/main
        git -C "$(up "$r")" "${ID[@]}" update-ref refs/heads/main "$(git -C "$(up "$r")" "${ID[@]}" commit-tree -p main -m next 'main^{tree}')"
        set_frh "$r" "$frh"
        probe "present-same frh=$frh fix=$fix" "$r" gm_fetch "$r" origin "$fix" $(configured "$r" origin)
    done
done

echo "## 3. origin/HEAD present, remote HEAD different (local -> origin/keep, remote -> main)"
for frh in unset create warn always never; do
    for fix in 0 1; do
        r=$(fixture)
        gm_fetch "$r" origin 1 $(configured "$r" origin) 2>/dev/null
        git -C "$r" symbolic-ref refs/remotes/origin/HEAD refs/remotes/origin/keep
        set_frh "$r" "$frh"
        probe "different frh=$frh fix=$fix" "$r" gm_fetch "$r" origin "$fix" $(configured "$r" origin)
    done
done

echo "## 4. explicit configured refspecs that do or do not cover the remote HEAD branch (main)"
for spec in "+refs/heads/main:refs/remotes/origin/main" "+refs/heads/keep:refs/remotes/origin/keep"; do
    for fix in 0 1; do
        r=$(fixture)
        git -C "$r" config --replace-all remote.origin.fetch "$spec"
        probe "only $spec fix=$fix" "$r" gm_fetch "$r" origin "$fix" $(configured "$r" origin)
    done
done

negative_forced() {
    git -C "$1" config --add remote.origin.fetch '^refs/heads/tmp/*'
    git -C "$1" config --add remote.origin.fetch 'refs/heads/keep:refs/remotes/origin/pinned'
}

echo "## 5. negative and non-forced refspecs next to the forced default (fetch_tests honours_custom_...)"
for fix in 0 1; do
    r=$(fixture)
    negative_forced "$r"
    probe "negative+forced fix=$fix" "$r" gm_fetch "$r" origin "$fix" $(configured "$r" origin)
done

echo "## 6. atomicity: the refspec 'pinned' refuses a non fast-forward, so --atomic writes nothing"
for state in absent different; do
    for frh in unset always; do
        for fix in 0 1; do
            r=$(fixture)
            negative_forced "$r"
            gm_fetch "$r" origin 1 $(configured "$r" origin) 2>/dev/null
            if [ "$state" = absent ]; then git -C "$r" symbolic-ref --delete refs/remotes/origin/HEAD 2>/dev/null || true
            else git -C "$r" symbolic-ref refs/remotes/origin/HEAD refs/remotes/origin/keep; fi
            u=$(up "$r")
            git -C "$u" update-ref refs/heads/keep "$(git -C "$u" "${ID[@]}" commit-tree -m unrelated 'keep^{tree}')"
            git -C "$u" update-ref refs/heads/main "$(git -C "$u" "${ID[@]}" commit-tree -m rewritten 'main^{tree}')"
            set_frh "$r" "$frh"
            probe "refused origin/HEAD=$state frh=$frh fix=$fix" "$r" gm_fetch "$r" origin "$fix" $(configured "$r" origin)
        done
    done
done

echo "## 7. pull form (pull.rs): required refs/heads/main first, --write-fetch-head"
for fix in 0 1; do
    r=$(fixture)
    OPTS=(--write-fetch-head)
    probe "pull-fetch fix=$fix" "$r" gm_fetch "$r" origin "$fix" refs/heads/main $(configured "$r" origin)
    OPTS=()
done

echo "## 8. contrast, not GitMiro: plain 'git fetch origin' (configured refspecs, none on the command line)"
for frh in unset never; do
    r=$(fixture)
    set_frh "$r" "$frh"
    probe "plain-fetch frh=$frh" "$r" git -C "$r" fetch -q origin
done

echo "## 9. inherited command-scope config: the fix wins over followRemoteHEAD and keeps the other entries"
r=$(fixture)
gm_fetch "$r" origin 1 $(configured "$r" origin) 2>/dev/null
git -C "$r" symbolic-ref refs/remotes/origin/HEAD refs/remotes/origin/keep
git -C "$r" config remote.origin.followRemoteHEAD always
export GIT_CONFIG_COUNT=2 GIT_CONFIG_KEY_0=remote.origin.followRemoteHEAD GIT_CONFIG_VALUE_0=always
export GIT_CONFIG_KEY_1=gm105.count GIT_CONFIG_VALUE_1=kept
export GIT_CONFIG_PARAMETERS="'remote.origin.followremotehead'='always' 'gm105.parameters'='kept'"
echo "scopes seen by the fixed command (last value wins):"
GITMIRO_FOLLOW_REMOTE_HEAD=never git -C "$r" --config-env=remote.origin.followRemoteHEAD=GITMIRO_FOLLOW_REMOTE_HEAD \
    config --show-scope --get-all remote.origin.followRemoteHEAD | sed 's/^/    /'
GITMIRO_FOLLOW_REMOTE_HEAD=never git -C "$r" --config-env=remote.origin.followRemoteHEAD=GITMIRO_FOLLOW_REMOTE_HEAD \
    config --show-scope --get-regexp '^gm105\.' | sed 's/^/    /'
probe "inherited-always fix=0" "$r" gm_fetch "$r" origin 0 $(configured "$r" origin)
git -C "$r" symbolic-ref refs/remotes/origin/HEAD refs/remotes/origin/keep
probe "inherited-always fix=1" "$r" gm_fetch "$r" origin 1 $(configured "$r" origin)
unset GIT_CONFIG_COUNT GIT_CONFIG_KEY_0 GIT_CONFIG_VALUE_0 GIT_CONFIG_KEY_1 GIT_CONFIG_VALUE_1 GIT_CONFIG_PARAMETERS

echo "## 10. remote names with '.', '=' and '/' (valid for Git and GitMiro)"
for name in my.remote 'a=b' 'x.y=z' 'team/fork'; do
    for fix in 0 1; do
        r=$(fixture)
        git -C "$r" config "remote.$name.url" "$(up "$r")"
        git -C "$r" config "remote.$name.fetch" "+refs/heads/*:refs/remotes/$name/*"
        probe "name=$name fix=$fix" "$r" gm_fetch "$r" "$name" "$fix" $(configured "$r" "$name")
    done
done
echo "why not -c: it splits at the first '=', so remote 'a=b' becomes key 'remote.a':"
r=$(fixture)
git -C "$r" -c 'remote.a=b.followRemoteHEAD=never' config --show-scope --get-regexp '^remote\.a' 2>&1 | sed 's/^/    /'
echo "--config-env splits at the last '=':"
GITMIRO_FOLLOW_REMOTE_HEAD=never git -C "$r" --config-env='remote.a=b.followRemoteHEAD=GITMIRO_FOLLOW_REMOTE_HEAD' \
    config --show-scope --get-regexp '^remote\.a' 2>&1 | sed 's/^/    /'
echo "# end $V"
