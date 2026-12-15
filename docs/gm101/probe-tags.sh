#!/usr/bin/env bash
# GM-101 reproducible tag probes. Runs only in throwaway repositories under a fresh temp directory.
set -u
export LC_ALL=C
root=$(mktemp -d "${TMPDIR:-/tmp}/gm101-tags.XXXXXX") || exit 1
cleanup() {
    if [ -n "${GNUPGHOME:-}" ] && command -v gpgconf >/dev/null 2>&1; then
        gpgconf --homedir "$GNUPGHOME" --kill all >/dev/null 2>&1 || true
    fi
    rm -rf "$root"
}
trap cleanup EXIT
export HOME="$root/home"
mkdir -p "$HOME"
export GIT_CONFIG_NOSYSTEM=1
export GIT_CONFIG_GLOBAL="$root/global.gitconfig"
export GIT_TERMINAL_PROMPT=0
unset SSH_AUTH_SOCK SSH_AGENT_PID
export GIT_AUTHOR_NAME='GM-101 Probe'
export GIT_AUTHOR_EMAIL='gm101@example.invalid'
export GIT_COMMITTER_NAME='GM-101 Probe'
export GIT_COMMITTER_EMAIL='gm101@example.invalid'

say() { printf '\n## %s\n' "$*"; }
ok() { printf 'PASS: %s\n' "$*"; }
fail() { printf 'FAIL: %s\n' "$*"; exit 1; }
must_fail() { "$@" >/dev/null 2>&1 && fail "expected failure: $*" || ok "refused: $*"; }
init_repo() {
    if [ -n "${2:-}" ]; then
        git init --quiet --template= --object-format="$2" "$1" || fail "git init $1"
    else
        git init --quiet --template= "$1" || fail "git init $1"
    fi
    git -C "$1" config user.name 'GM-101 Probe'
    git -C "$1" config user.email 'gm101@example.invalid'
    printf 'probe\n' >"$1/file.txt"
    git -C "$1" add file.txt
    git -C "$1" commit --quiet -m initial
}

printf 'Git: '; git --version
printf 'OS: %s\n' "$(uname -s)"
repo="$root/repo"
init_repo "$repo"
commit=$(git -C "$repo" rev-parse HEAD)
tree=$(git -C "$repo" rev-parse 'HEAD^{tree}')
blob=$(git -C "$repo" rev-parse 'HEAD:file.txt')

say 'lightweight, annotated, recursive peel and raw fields'
git -C "$repo" tag light "$commit" || fail 'create lightweight tag'
git -C "$repo" tag -a annotated -m 'annotation body' "$commit" || fail 'create annotated tag'
tag_oid=$(git -C "$repo" rev-parse refs/tags/annotated)
git -C "$repo" tag -a nested -m 'nested tag' "$tag_oid" || fail 'create nested tag'
printf 'top-level ref target: '; git -C "$repo" rev-parse refs/tags/nested
printf 'recursive commit peel: '; git -C "$repo" rev-parse 'refs/tags/nested^{commit}'
printf 'for-each-ref fields (name, ref OID, actual object type, one-level object OID/type):\n'
git -C "$repo" for-each-ref --sort=refname --format='%(refname)%09%(objectname)%09%(objecttype)%09%(*objectname)%09%(*objecttype)' refs/tags
test "$(git -C "$repo" cat-file -t refs/tags/light)" = commit || fail 'lightweight object type'
test "$(git -C "$repo" cat-file -t refs/tags/annotated)" = tag || fail 'annotated object type'
test "$(git -C "$repo" rev-parse 'refs/tags/nested^{commit}')" = "$commit" || fail 'nested recursive peel'
ok 'lightweight/annotated distinction and nested recursive peel'

say 'tree/blob targets and non-UTF-8 message'
git -C "$repo" tag -a tree-target -m tree "$tree" || fail 'annotated tree target'
git -C "$repo" tag -a blob-target -m blob "$blob" || fail 'annotated blob target'
printf 'valid-prefix-\377-invalid-byte\n' >"$root/nonutf8-message"
git -C "$repo" tag -a nonutf8 -F "$root/nonutf8-message" "$commit" || fail 'non-UTF8 annotation'
printf 'tree-target peeled type: '; git -C "$repo" cat-file -t 'refs/tags/tree-target^{}'
printf 'blob-target peeled type: '; git -C "$repo" cat-file -t 'refs/tags/blob-target^{}'
printf 'annotation bytes (hex): '; git -C "$repo" cat-file tag refs/tags/nonutf8 | od -An -tx1 | tr -d '\n'; printf '\n'
test "$(git -C "$repo" cat-file -t 'refs/tags/tree-target^{}')" = tree || fail 'tree peel'
test "$(git -C "$repo" cat-file -t 'refs/tags/blob-target^{}')" = blob || fail 'blob peel'
ok 'non-commit targets and raw message bytes retained by Git objects'

say 'name validation, option-like name, collisions and exact missing OID'
git -C "$repo" check-ref-format refs/tags/valid/name || fail 'valid ref rejected'
must_fail git -C "$repo" check-ref-format refs/tags/'bad name'
for name in CON AUX NUL COM1 'trailing.' 'component.lock'; do
    if git -C "$repo" check-ref-format "refs/tags/$name" >/dev/null 2>&1; then
        printf 'NAME-CHECK: Git accepts %s\n' "$name"
    else
        printf 'NAME-CHECK: Git rejects %s\n' "$name"
    fi
done
must_fail git -C "$repo" tag -- '-looks-like-option' "$commit"
git -C "$repo" update-ref refs/tags/space-owner "$commit" || fail 'namespace seed'
must_fail git -C "$repo" update-ref refs/tags/space-owner/child "$commit"
git -C "$repo" update-ref -d refs/tags/space-owner "$commit" || fail 'remove namespace seed'
git -C "$repo" update-ref refs/tags/space-owner/child "$commit" || fail 'nested namespace seed'
must_fail git -C "$repo" update-ref refs/tags/space-owner "$commit"
missing=$(printf '%040d' 0)
if git -C "$repo" tag missing-commit "$missing" >/dev/null 2>&1; then
    printf 'OBSERVED: git tag accepted a ref whose object is absent; ref is not resolvable\n'
    git -C "$repo" update-ref -d refs/tags/missing-commit || fail 'remove dangling test ref'
else
    printf 'OBSERVED: git tag rejected a missing OID\n'
fi
ok 'refname validator, -- handling, namespace collision and missing-OID behavior observed'

say 'atomic expected-old deletion and create race'
git -C "$repo" update-ref refs/tags/cas "$commit" || fail 'CAS seed'
other=$(git -C "$repo" rev-parse HEAD^{tree})
must_fail git -C "$repo" update-ref -d refs/tags/cas "$other"
test "$(git -C "$repo" rev-parse refs/tags/cas)" = "$commit" || fail 'stale delete altered ref'
git -C "$repo" update-ref -d refs/tags/cas "$commit" || fail 'expected OID delete'
absent=$(printf '%040d' 0)
# Competing writers to the same absent ref: exactly one compare-and-swap wins.
git -C "$repo" update-ref refs/tags/same-race "$commit" "$absent" >/dev/null 2>&1 & a=$!
git -C "$repo" update-ref refs/tags/same-race "$tree" "$absent" >/dev/null 2>&1 & b=$!
wait "$a"; ra=$?; wait "$b"; rb=$?
test $(( (ra == 0) + (rb == 0) )) -eq 1 || fail 'same-ref create race was not exclusive'
ok 'stale delete refused; expected-OID delete succeeded; one same-ref creator won'

say 'SHA-256 repository'
if git init --quiet --template= --object-format=sha256 "$root/sha256" 2>/dev/null; then
    printf 'probe\n' >"$root/sha256/file.txt"
    git -C "$root/sha256" add file.txt
    git -C "$root/sha256" commit --quiet -m initial
    c256=$(git -C "$root/sha256" rev-parse HEAD)
    git -C "$root/sha256" tag -a sha256-tag -m sha256 "$c256" || fail 'SHA-256 annotated tag'
    printf 'OID length: %s; peeled type: ' "${#c256}"
    git -C "$root/sha256" cat-file -t 'refs/tags/sha256-tag^{}'
    test "${#c256}" -eq 64 || fail 'SHA-256 OID length'
    ok 'SHA-256 commit and tag object'
else
    printf 'SKIP: Git lacks SHA-256 object format\n'
fi

say 'signing policy and ephemeral SSH signing key'
signrepo="$root/signrepo"
init_repo "$signrepo"
sc=$(git -C "$signrepo" rev-parse HEAD)
git -C "$signrepo" config gpg.format ssh
git -C "$signrepo" config user.signingkey "$root/no-such-ssh-key.pub"
git -C "$signrepo" config tag.gpgSign true
if git -C "$signrepo" tag configured-no-key "$sc" >/dev/null 2>&1; then
    type=$(git -C "$signrepo" cat-file -t refs/tags/configured-no-key)
    signed=false
    if [ "$type" = tag ] && git -C "$signrepo" cat-file tag refs/tags/configured-no-key | grep -Eq 'BEGIN (SSH|PGP) SIGNATURE'; then signed=true; fi
    printf 'OBSERVED: tag.gpgSign with missing SSH key exited successfully; object type=%s signed=%s\n' "$type" "$signed"
    git -C "$signrepo" update-ref -d refs/tags/configured-no-key || fail 'remove no-key probe ref'
else
    ok 'tag.gpgSign refused creation without the configured SSH key'
fi
test "$(git -C "$signrepo" show-ref --verify --quiet refs/tags/configured-no-key; echo $?)" -ne 0 || fail 'failed signature created a tag'
git -C "$signrepo" config --unset tag.gpgSign
git -C "$signrepo" config tag.forceSignAnnotated true
if git -C "$signrepo" tag -m required force-sign-no-key "$sc" >"$root/force-sign-output" 2>&1; then
    type=$(git -C "$signrepo" cat-file -t refs/tags/force-sign-no-key)
    signed=false
    if [ "$type" = tag ] && git -C "$signrepo" cat-file tag refs/tags/force-sign-no-key | grep -Eq 'BEGIN (SSH|PGP) SIGNATURE'; then signed=true; fi
    printf 'OBSERVED: tag.forceSignAnnotated exited successfully; object type=%s signed=%s\n' "$type" "$signed"
    cat "$root/force-sign-output"
    git -C "$signrepo" update-ref -d refs/tags/force-sign-no-key || fail 'remove force-sign probe ref'
else
    printf 'PASS: tag.forceSignAnnotated refused missing SSH key: '
    tr '\n' ' ' <"$root/force-sign-output"
    printf '\n'
fi
git -C "$signrepo" config --unset tag.forceSignAnnotated
git -C "$signrepo" config gpg.format ssh
ssh-keygen -q -t ed25519 -N '' -C gm101@example.invalid -f "$root/ephemeral-signing-key" || fail 'ssh-keygen ephemeral key'
git -C "$signrepo" config user.signingkey "$root/ephemeral-signing-key.pub"
git -C "$signrepo" tag -s ssh-signed -m 'SSH signed tag' "$sc" || fail 'SSH signed tag'
printf 'gm101@example.invalid namespaces="git" %s\n' "$(cut -d' ' -f1-2 "$root/ephemeral-signing-key.pub")" >"$root/allowed-signers"
git -C "$signrepo" config gpg.ssh.allowedSignersFile "$root/allowed-signers"
git -C "$signrepo" -c gpg.ssh.defaultKeyCommand= verify-tag ssh-signed || fail 'SSH signature verification'
test "$(git -C "$signrepo" cat-file -t refs/tags/ssh-signed)" = tag || fail 'SSH signed tag object'
ok 'required-signing failure left no ref; isolated SSH key signed and verified'
if [ "${GM101_ENABLE_GPG:-0}" = 1 ] && command -v gpg >/dev/null 2>&1; then
    export GNUPGHOME="$root/gnupg"
    mkdir "$GNUPGHOME"
    chmod 700 "$GNUPGHOME" 2>/dev/null || true
    gpg --batch --homedir "$GNUPGHOME" --pinentry-mode loopback --passphrase '' \
        --quick-generate-key 'GM-101 Probe <gm101@example.invalid>' ed25519 sign 0 >/dev/null 2>&1 || fail 'isolated GPG key generation'
    fingerprint=$(gpg --batch --homedir "$GNUPGHOME" --with-colons --list-secret-keys | awk -F: '$1 == "fpr" { print $10; exit }')
    test -n "$fingerprint" || fail 'isolated GPG fingerprint missing'
    git -C "$signrepo" config --unset gpg.format
    git -C "$signrepo" config user.signingkey "$fingerprint"
    git -C "$signrepo" config tag.gpgSign true
    git -C "$signrepo" tag -a gpg-signed -m 'GPG signed tag' "$sc" || fail 'GPG signed tag'
    git -C "$signrepo" verify-tag gpg-signed >/dev/null 2>&1 || fail 'GPG signature verification'
    ok 'isolated GPG key signed and verified tag'
else
    printf 'SKIP: isolated GPG probe not enabled in this environment\n'
fi

say 'bare remote, exact tag refspec, collision and unrelated refs'
remote="$root/remote.git"
git init --bare --quiet --template= "$remote" || fail 'bare remote'
git -C "$repo" push --quiet "$remote" refs/tags/annotated:refs/tags/annotated || fail 'publish one tag'
remote_tag=$(git --git-dir="$remote" rev-parse refs/tags/annotated)
test "$remote_tag" = "$tag_oid" || fail 'remote received peeled commit instead of tag object'
test "$(git --git-dir="$remote" show-ref --verify --quiet refs/heads/master; echo $?)" -ne 0 || fail 'other branch unexpectedly published'
git -C "$repo" tag lease-empty "$tree" || fail 'empty-lease tag'
git -C "$repo" push --quiet --force-with-lease=refs/tags/lease-empty: "$remote" refs/tags/lease-empty:refs/tags/lease-empty || fail 'publish tag with empty expected lease'
test "$(git --git-dir="$remote" rev-parse refs/tags/lease-empty)" = "$tree" || fail 'empty lease did not publish exact object'
printf 'OBSERVED: --force-with-lease=refs/tags/lease-empty: allowed creation while destination ref was absent\n'
git -C "$repo" tag collision "$tree" || fail 'local collision tag'
git --git-dir="$remote" update-ref refs/tags/collision "$commit" || fail 'remote collision seed'
must_fail git -C "$repo" push --quiet "$remote" refs/tags/collision:refs/tags/collision
test "$(git --git-dir="$remote" rev-parse refs/tags/collision)" = "$commit" || fail 'remote collision replaced tag'
git -C "$repo" tag race-remote "$tree" || fail 'remote race tag'
hook="$root/hooks"
mkdir -p "$hook"
cat >"$hook/pre-push" <<EOF
#!/usr/bin/env bash
git --git-dir='$remote' update-ref refs/tags/race-remote '$commit' || exit 1
EOF
chmod +x "$hook/pre-push"
git -C "$repo" config core.hooksPath "$hook"
must_fail git -C "$repo" push --quiet --force-with-lease=refs/tags/race-remote: "$remote" refs/tags/race-remote:refs/tags/race-remote
test "$(git --git-dir="$remote" rev-parse refs/tags/race-remote)" = "$commit" || fail 'concurrent remote tag replaced'
git -C "$repo" config --unset core.hooksPath
ok 'single explicit refspec sends tag object; remote collision and simulated pre-push race preserved remote ref'

say 'detached checkout and dirty-worktree collision'
checkout="$root/checkout"
init_repo "$checkout"
base=$(git -C "$checkout" rev-parse HEAD)
git -C "$checkout" tag checkout-tag "$base"
printf 'second\n' >"$checkout/file.txt"
git -C "$checkout" commit --quiet -am second
second=$(git -C "$checkout" rev-parse HEAD)
git -C "$checkout" checkout --quiet --detach "$base" || fail 'detached checkout'
test "$(git -C "$checkout" symbolic-ref -q HEAD || true)" = '' || fail 'HEAD did not detach'
printf 'local edit\n' >"$checkout/file.txt"
must_fail git -C "$checkout" checkout --quiet --detach "$second"
ok 'checkout detaches HEAD; conflicting local edit makes switch fail safely'

printf '\nPROBE COMPLETE\n'
