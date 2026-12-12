# GM-88: branch rename, safe delete and upstream backend (T5.3.3)

Task GM-88 (US5.3 / GM-82), on top of the GM-87 backend (`docs/gm87-branches-backend.md`, whose IPC rules, token,
protections and limits all apply here). Code: `src-tauri/src/branches.rs`, commands in `src-tauri/src/lib.rs`, tests
in `src-tauri/src/branches_tests.rs`. No UI (GM-89); no forced delete, no automatic cleanup of gone branches, no
fetch, prune, push, pull, tags, merge, rebase or reset.

## IPC

Same rules as GM-87: `path` must be the open repository (`in_open_repository`), each mutation holds the mutation
mutex and re-reads everything under it, every argument is untrusted, Git runs through `git_command()` with native
arguments (branch names after `--`), never a shell. Each mutation returns `RepositorySummary`.

### Listing: new `Branch.config`

```ts
type UpstreamConfig = {
  remote: string | null; // branch.<name>.remote
  merge: string | null;  // branch.<name>.merge
};
type Branch = { /* GM-87 fields */ config: UpstreamConfig };
```

Read with one more `git config -z --show-scope --get-regexp '^branch\.'` per list: every `branch.<name>.<key>` of every
config file Git reads, with the scope of its file (`local`, `worktree`, `global`, `system`, `command`). The pattern is
fixed: branch names are split from the keys in Rust, never put in a regular expression; keys without a branch name
(`branch.autoSetupMerge`) are skipped. Writes nothing (still tested by `listing_writes_nothing`).

Two uses, kept apart:

- Shown (IPC, unchanged for GM-89): `config` holds only `remote` and `merge`, from every scope; a setting with several
  values holds them joined with newlines, as `git config --get-all` prints them. Empty (`null`, `null`) for
  remote-tracking branches.
- Safety (internal, `State.config`): the whole section of each name, every key with its scope and value (or none for
  a valueless entry), in Git's order, also for names no branch has. Rename and delete check it whole (below).

With `upstream`, `config` gives the states the page must tell apart:

| `upstream` | `config` | Meaning |
| --- | --- | --- |
| `null` | both `null` | no upstream |
| `{ gone: false }` | set | upstream present (ahead/behind known) |
| `{ gone: true }` | set | upstream configured, its ref no longer exists (deleted on the remote and pruned) |
| `null` | set | settings Git cannot map to a ref (no such remote, or no fetch refspec for it): show them raw |

### Mutations

| Command | Arguments | Effect |
| --- | --- | --- |
| `rename_branch` | `refname`, `expectedId`, `newName`, `token` | `git branch --move -- <old> <new>` |
| `delete_branch` | `refname`, `expectedId`, `token` | `git branch --delete -- <name>` (never `-D`), after the reachability guard |
| `set_branch_upstream` | `refname`, `expectedId`, `expectedConfig`, `expectedUpstream`, `upstreamRefname`, `upstreamId`, `token` | `git branch --set-upstream-to=<upstreamRefname> -- <name>`; both `upstream*` `null`: `git branch --unset-upstream -- <name>` |

- `refname`, `expectedId`: the local branch as listed (`branch.refname`, `branch.id`).
- `expectedConfig`: `branch.config` as shown; `expectedUpstream`: `branch.upstream?.refname ?? null` as shown.
- `upstreamRefname`, `upstreamId`: the chosen upstream as listed (`refname` and `id` of a remote-tracking branch, or of
  another local branch). One without the other is refused.

Flow for GM-89, as GM-87: call `list_branches` when the confirmation opens, show the exact change (old and new name;
the branch and its commits for a delete; current and new upstream with the raw `remote`/`merge` settings), and send
the shown values back. After any result, success or error, reload the summary and the branches: an error may describe
a change that partly happened (below).

## Common checks

Under the mutex, in order: the GM-87 `checked()` (token: HEAD, index, working tree; operations in progress: merge,
cherry-pick, revert, rebase, `git am`, sequencer, bisect; unmerged entries), then the branch: a `refs/heads/` ref that
still exists, is not symbolic (`git symbolic-ref refs/heads/alias ...`) and still holds `expectedId`. Refusals say
"Nothing was changed" and change nothing (tested on HEAD, every ref, `.git/config` bytes, index bytes and stages,
object count, every working tree file and the status).

The token does not cover refs or the config: the target ref is checked by `expectedId`, upstream settings by
`expectedConfig` and `expectedUpstream` (below).

## Rename

Refused when:

- the branch is checked out in another worktree (Git would update that worktree's HEAD behind its user's back);
- the new name fails the GM-87 name check: invalid (`check-ref-format --branch`, `@`, leading `-`, control
  characters, over 1024 bytes) or colliding with any local branch, including the branch itself: same name ignoring
  case (`main` -> `Main` is refused: one ref file on Windows/macOS) and folder/file (`old` -> `old/sub`);
- any setting already exists under the new name, whatever the key (`rebase`, `pushRemote`, `description`, `remote`,
  `merge`...) and whatever the file: Git's section rename succeeds (exit 0) but mixes the repository's own entries
  with the moved ones (`branch.new-side.rebase` then reads `false` and `true`; reproduced on Git 2.47 by the
  independent validation, 2.51 here), and entries of the global or system file would apply to the renamed branch. The
  message lists each key with its scope and gives `git config --remove-section branch.<new>` for the repository's own;
  those of other files are the user's to change (since GM-90 this check is shared with create and create from a
  remote branch, which a new branch would otherwise inherit);
- the branch is unborn (it has no ref, so it is "no longer exists").

Never `-M` (no overwrite). Git moves the ref, its reflog (old entries kept, a rename entry appended) and the
`branch.<name>` config section, and points every worktree HEAD that named the branch to the new ref. Index and working
tree are not touched (tested with staged, unstaged and untracked changes).

Afterwards Rust reads the repository again and requires: the old ref gone, the new one on `expectedId`, the settings
moved (the repository's own section of the old name, every key and value in order, now under the new name, and none
left under the old one), and HEAD on the new ref at the same commit when the branch was current, unchanged otherwise.
Anything else is reported (see partial failures). Settings of the old name in global or system files are not moved
(Git edits only the repository's config) and are not checked.

## Safe delete

A branch can be deleted when all of these hold:

1. It is not the current branch and not checked out in another worktree.
2. **No commit would be lost**: every commit it reaches is also reached by another local branch, a tag or a
   remote-tracking branch:
   `git rev-list --count <id> --not --exclude=<name> --branches --tags --remotes` must print `0` (`--exclude` takes a
   glob; branch names cannot hold `*?[\`). HEAD does not count (a detached HEAD is left at the next switch), nor does
   any reflog, the stash, notes or other refs.
3. **Git agrees**: `git branch --delete` (no force) then applies its own rule: merged into the branch's upstream when
   that ref exists, otherwise into HEAD. When Git refuses ("not fully merged"), nothing is changed and its message is
   returned.

Both rules must pass. Rule 2 alone would let a branch go whose commits are only on another branch that is not merged
anywhere; Git refuses that (tested: `copy` keeps `side`'s commit, `side` not merged into HEAD). Rule 3 alone would let
a branch go whose commits only a detached HEAD holds: `git branch -d tmp` with HEAD detached on `tmp` succeeds
(verified on Git 2.51) and the commit is then kept by the reflog only. Rule 2 refuses it (tested).

Cases:

- Merged into HEAD or into its upstream, or kept by another branch/tag: deleted.
- Squash merge: the target branch got the change, not the commits, so they are unique to the branch and it is
  refused ("holds N commit(s) ... only in the reflog"), unless a remote-tracking branch still holds them (the branch
  was pushed: `origin/topic` keeps them, and Git sees it merged into that upstream): then deleted, `origin/topic` is
  untouched.
- Upstream with commits the branch does not have, or a branch ahead of its upstream: Git's rule decides; ahead commits
  are covered by rule 2 when no other ref holds them.

What Git removes on success: the ref, its own reflog (`.git/logs/refs/heads/<name>`, a Git behavior; the commits stay
reachable by rule 2) and the `branch.<name>` section of the repository's config, every key. HEAD's reflog and every
other ref and reflog stay (tested byte for byte). A success is returned only when the whole local section is gone;
`branch.<name>.*` entries of global or system files are not the branch's: Git leaves them, GitMiro neither removes
nor reports them as a failure.

### Gone branches

A local branch whose upstream is gone (`upstream.gone`) is deleted under the same contract, one at a time: no
special case, no batch, no force. Its commits are usually only on it once the remote branch is pruned, so it is often
refused; the page should say why and that nothing was deleted. The Kotlin cleanup
(`GetGoneBranchesGitAction` + `DeleteLocallyRemoteBranchesGitAction`, `setForce(true)`) is not ported: a forced or
batch cleanup needs a separate owner decision. This is unrelated to `git fetch --prune` (removes remote-tracking refs,
US5.4).

## Upstream

- Target: a remote-tracking branch (`refs/remotes/...`, not ending in `/HEAD`, not symbolic) or another local branch
  (`refs/heads/...`, not the branch itself), existing and on `upstreamId`. `origin/HEAD`, tags, short names and the
  branch itself are refused.
- Git computes the settings: `branch.<name>.remote` = the remote whose fetch refspec maps to the target (`.` for a
  local branch), `branch.<name>.merge` = the ref on that remote. A remote-tracking ref of no configured remote (or one
  no refspec maps) is refused by Git, nothing changed (tested).
- Remove: refused when there are no settings ("has no upstream"); allowed for a gone or unmapped upstream.
- Never fetches, never creates a remote branch, never switches: index, working tree, HEAD and refs are compared before
  and after each set, replace and remove (tested); only `branch.<name>.remote`/`.merge` change in the config.

### Settings changed since they were shown

Refused ("The upstream of 'x' changed since it was shown. Nothing was changed; reload") when the branch's settings
read now differ from `expectedConfig`, or its upstream ref differs from `expectedUpstream`. The second catches a change
of the remote's fetch refspec, which moves the upstream without touching `branch.<name>.*` (tested), and a shown "no
upstream" that has one now. The token does not cover the config, so this is the check for it.

## Partial failures and recovery

Each Git call goes through one path: Git that failed, could not start, timed out or whose outcome was lost (fault
points `rename-output`, `delete-output`, `upstream-output`). Rust then reads the repository again (`read-after`) and
reports what it finds, never Git's exit status alone:

- Repository unreadable afterwards: "Could not tell whether ... (...): the branches could not be read again ...
  Reload the repository and review the branches before going on". Nothing is claimed unchanged (tested).
- Rename:
  - fully done but Git reported an error: "Renamed 'a' to 'b', but Git reported an error afterwards: ...";
  - nothing done (old ref on its id, no new ref, both sections and token as before): "Could not rename 'a': ...
    Nothing was changed";
  - otherwise "'a' was only partly renamed to 'b' (...). Now 'a' does not exist|is on <id>, 'b' ..., HEAD is ...",
    plus the fix: settings still under the old name -> their keys and `git config --rename-section branch.a
    branch.b`; settings split or changed otherwise -> what each name now holds; neither name exists ->
    `git branch b <id>`. Reproduced for real: with `.git/config.lock` held, Git renames the ref and HEAD then fails on
    the config ("branch is renamed, but update of config-file failed"); the message names the keys left
    (`branch.main.rebase (local config)` among them) and gives the `--rename-section` command, and running it
    completes the rename, `rebase` included (tested).
- Delete:
  - ref gone, settings still in the repository config, whatever the key: `git branch -d` only warns and exits 0 when
    it cannot remove the section (reproduced with `config.lock`, also with `branch.x.rebase` alone). Reported as
    "Deleted 'x' (it was on <id>), but its settings remain in the repository config (branch.x.rebase (local
    config)): a new branch named 'x' would inherit them. Remove them with `git config --remove-section branch.x`",
    never as a success (tested, command run);
  - ref gone but Git reported an error: "Deleted 'x' (it was on <id>), but Git reported an error afterwards";
  - ref still on its id: "Could not delete 'x': ... Nothing was changed" (or "the repository changed meanwhile" if the
    token or its section differ);
  - ref moved meanwhile: "'x' moved to <id> while it was being deleted ... and was kept".
- Upstream: Git writes `remote` then `merge` (and removes them in two writes). Done when the branch's upstream is now
  the target (not gone) or, for a removal, both settings are gone; then success, or "was set to '...' | removed, but Git
  reported an error afterwards". Nothing changed (whole section, upstream and token as before): "Could not change the
  upstream of 'x': ... Nothing was changed"
  (tested with a remote of no configured remote and with `config.lock`). Otherwise "The upstream settings of 'x' were
  only partly changed (...): branch.x.remote is ..., branch.x.merge is ... Set the upstream again, or remove it". The
  interleaving cannot be forced from a test, so the diagnosis is tested directly on a repository holding only
  `branch.x.remote` (`reports_a_partly_changed_upstream`).

## Limits

- The checks and Git are separate processes: another Git process can change a ref or the config between the check
  and the action. For a delete, Git's own merged check then runs on the ref's current value; for a rename, Git refuses
  an existing target name; the after-reads report what happened. A ref moved by another program after the check is
  not otherwise re-verified by `git branch -d` (it has no expected-old-value option).
- Settings in the user's global or system config (`branch.x.*` outside the repository) are read with their scope.
  A rename onto a name that has some is refused; a rename or delete leaves those of the old name as they are (Git
  does too) and does not count them as a failure. For an upstream removal, Git only removes the repository's own
  `remote`/`merge`: one left in another file reads as partly changed, which is what it is.
- "Local" means the scope Git reports as `local`: entries of a file included from `.git/config` (`include.path`) are
  `local` too, but `git branch` and `git config --remove-section` only edit `.git/config` itself; such entries would
  be reported as left, with a command that does not reach them. Not handled.
- The global and system scopes cannot be set by the real flow from a test without changing the whole test process's
  environment: the scope parsing is tested on real Git output (`GIT_CONFIG_GLOBAL`, `GIT_CONFIG_PARAMETERS` on that
  one command), and the delete decision on a read repository given a global entry.
- Upstream set and removal compare `remote`/`merge` with what the page showed (`expectedConfig`); the other keys of
  the section only take part in the "Nothing was changed" check.
- A rename to a name a tag already uses is allowed (Git allows it; refs are always passed in full by GitMiro).
- No rename of an unborn branch, no batch delete, no recovery of a deleted branch from the reflog.

## Kotlin compatibility

Kotlin (`Isipharm/GitMiro@17ebdde5`, GM-86 audit): `branchRename`, `branchDelete().setForce(true)`, gone cleanup with
force, `Get/SetTrackingBranch` writing `branch.<name>.remote`/`merge` (null = unset). Kept: rename keeps upstream and
commits; set and unset upstream to a remote or local branch. Deliberate differences: delete never forces and refuses
any branch whose commits no other branch, tag or remote-tracking branch keeps (Kotlin deletes unmerged branches); no
gone-branch batch cleanup; rename refuses case-only changes, folder/file clashes, branches checked out elsewhere and
left-over settings; every action refused when the ref, the upstream settings or the snapshot changed since shown;
partial outcomes reported with their recovery.

## Tests (`branches_tests.rs`, temporary repositories only)

24 GM-88 tests (all run on Windows and Unix: 20 at `1e7cdca2`, 4 after its validation), added to the 33 of GM-87:

- Rename: inactive branch with upstream, untracked and unstaged work (ref, reflog prefix kept, settings moved, every
  other ref, reflog and config line unchanged); current branch with staged, unstaged and untracked work (HEAD file,
  index, files); refusals: exact, case and folder/file collisions, invalid names, left-over settings, remote ref,
  symbolic local ref, missing ref, moved ref, stale token; linked worktree; config locked (partial, recovery command
  run); outcome lost.
- Delete: merged branch with upstream (only its ref, reflog and settings removed); unmerged, squash-merged and
  detached-HEAD-only commits refused with their count; current branch; tag, short name, moved, missing, deleted since
  shown, stale token, merge in progress; squash-merged but pushed (deleted, remote-tracking ref kept); gone merged
  (deleted) and gone unique (refused); Git's own refusal with nothing changed; settings left by a locked config;
  outcome lost; repository unreadable afterwards; linked worktree.
- Upstream: set to a remote-tracking branch, replace with a local branch (ahead/behind read back), remove, each with
  HEAD, refs, index and files unchanged and only the branch's settings changed; refusals: `origin/HEAD`, tag, short
  name, itself, missing, moved target, missing branch, shown without upstream, `merge` changed since shown, fetch
  refspec changed since shown, nothing to remove, stale token; gone and unmapped upstreams removed; Git refusals
  (unknown remote, locked config) with nothing changed; outcome lost; partial settings diagnosed.

Rule 2 was checked by mutation (Windows): with it disabled, `refuses_deletes_that_could_lose_commits` fails on its
first case because `git branch -d` deletes `tmp`, whose commit only a detached HEAD holds.

Added after the independent validation of `1e7cdca2` (B1: rename onto a name with other settings; B2: settings other
than `remote`/`merge` left after a delete), 4 tests:

- `refuses_renaming_onto_existing_settings_of_any_key`: `branch.new-side.rebase`, then `.pushRemote`, then
  `.description` alone under the new name; each rename refused before any change (HEAD, refs, config bytes, index,
  files, status and every reflog compared), message with the key, its scope and the `--remove-section` command; once
  removed as told, the rename moves `side`'s own `rebase false` only.
- `renames_a_branch_with_every_setting_of_its_section`: `remote`, `merge`, `rebase`, `pushRemote`, `description`
  all moved, in order, nothing left under the old name, the rest of the config unchanged.
- `reports_settings_left_after_deleting_a_branch_with_only_rebase`: `config.lock` held, `branch.side2.rebase` only:
  partial delete reported (never success), ref and its reflog gone, HEAD, index, files, config bytes and every other
  ref and reflog unchanged; the `--remove-section` command run, the rest of the config unchanged.
- `reads_settings_of_every_scope_and_leaves_other_files_alone`: real `git config -z --show-scope` output with
  `global`, `local`, `command` entries, a valueless key, a multi-line value, a name with a dot and
  `branch.autoSetupMerge`; then the delete decision: a global entry left is a success, a local one is not.

Also extended: the `config.lock` rename test holds `branch.main.rebase` (named in the message, moved by the recovery).
Mutation check (Windows): with the rename and delete checks limited to `remote`/`merge` again, the first test fails
(the rename goes through and changes the repository) and the third fails (the delete returns success).

Results: see the GM-88 Notion task (Windows 11 with Git 2.51.0.windows.1; WSL Ubuntu with Git 2.43.0).
