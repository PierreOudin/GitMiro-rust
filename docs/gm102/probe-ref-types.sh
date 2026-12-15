#!/usr/bin/env bash
set -uo pipefail
git --version
root=$(mktemp -d "${TMPDIR:-/tmp}/gm102-ref-types.XXXXXX")
trap 'rm -rf -- "$root"' EXIT
run() { label=$1; shift; if out=$(git -C "$root" "$@" 2>&1); then printf 'PASS %s: exit=0 %s\n' "$label" "$out"; else rc=$?; printf 'OBSERVED %s: exit=%s %s\n' "$label" "$rc" "$out"; fi; }
git -C "$root" init -q --template=
git -C "$root" config user.name probe
git -C "$root" config user.email probe@example.invalid
printf 'fixture\n' > "$root/file"
git -C "$root" add file
git -C "$root" commit -qm initial
headref=$(git -C "$root" symbolic-ref HEAD)
head=$(git -C "$root" rev-parse HEAD)
tree=$(git -C "$root" rev-parse HEAD^{tree})
zero=$(printf '%0*d' "${#head}" 0)
printf 'headref=%s\nhead=%s\n' "$headref" "$head"
git -C "$root" update-ref refs/tags/direct "$head" "$zero"
run 'concurrent direct create with --no-deref' update-ref --no-deref refs/tags/direct "$tree" "$zero"
printf 'direct_after=%s\n' "$(git -C "$root" rev-parse refs/tags/direct)"
git -C "$root" symbolic-ref refs/tags/symbolic "$headref"
run 'zero-OID create at valid symbolic ref with --no-deref' update-ref --no-deref refs/tags/symbolic "$tree" "$zero"
printf 'symbolic_after_create='; git -C "$root" symbolic-ref -q refs/tags/symbolic || echo '(direct)'
printf 'branch_after_create=%s\n' "$(git -C "$root" rev-parse "$headref")"
git -C "$root" symbolic-ref refs/tags/symbolic "$headref"
run 'expected-target delete at symbolic ref with --no-deref' update-ref --no-deref -d refs/tags/symbolic "$head"
printf 'symbolic_after_delete='; git -C "$root" symbolic-ref -q refs/tags/symbolic || echo '(absent/direct)'
printf 'branch_after_delete=%s\n' "$(git -C "$root" rev-parse "$headref")"
git -C "$root" symbolic-ref refs/tags/symbolic "$headref"
transaction=$(printf 'start\noption no-deref\nsymref-verify refs/tags/symbolic %s\ndelete refs/tags/symbolic %s\nprepare\ncommit\n' "$headref" "$head" | git -C "$root" update-ref --stdin 2>&1)
transaction_status=$?
printf 'same-ref symref-verify plus delete exit=%s: %s\n' "$transaction_status" "$transaction"
printf 'symbolic_after_transaction='; git -C "$root" symbolic-ref -q refs/tags/symbolic || echo '(absent/direct)'
git -C "$root" symbolic-ref refs/tags/dangling refs/heads/missing
run 'zero-OID create at dangling symbolic ref with --no-deref' update-ref --no-deref refs/tags/dangling "$head" "$zero"
printf 'dangling_after_create='; git -C "$root" symbolic-ref -q refs/tags/dangling || echo '(direct/absent)'
git -C "$root" symbolic-ref refs/tags/dangling refs/heads/missing
run 'zero-OID delete at dangling symbolic ref with --no-deref' update-ref --no-deref -d refs/tags/dangling "$zero"
printf 'dangling_after_delete='; git -C "$root" symbolic-ref -q refs/tags/dangling || echo '(absent/direct)'
