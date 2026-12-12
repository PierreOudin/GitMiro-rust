# GM-87: branch listing, creation and checkout backend (T5.3.2)

Task GM-87 (US5.3 / GM-82), following the GM-86 parity audit (Notion, v1.0). Ports the Kotlin branch reading,
"create branch" (create and checkout), local checkout and remote checkout (create local + upstream) from
`data/git/branches/*GitAction.kt` on `Isipharm/GitMiro@17ebdde5`. Code: `src-tauri/src/branches.rs`, commands in
`src-tauri/src/lib.rs`, tests in `src-tauri/src/branches_tests.rs`. No UI (GM-89); no rename, delete or manual
upstream (GM-88); no fetch, push, pull or tags (US5.4).

## IPC

All commands take `path`, the open repository root, checked by `AppState::open_root` (`in_open_repository`): no other
directory can be read or changed. Mutations hold the mutation mutex (they wait for a stage, commit or resolution in
progress) and re-read everything under it. Every argument is untrusted. Git runs through `git_command()` with native
arguments, never a shell.

### `list_branches(path) -> Branches` (read only)

```ts
type Head =
  | { state: "attached"; refname: string; name: string; id: string }
  | { state: "detached"; id: string }
  | { state: "unborn"; refname: string; name: string }; // HEAD names a branch with no commit yet
type Upstream = {
  refname: string;        // refs/remotes/origin/x, or refs/heads/x for a local upstream
  name: string;           // origin/x
  gone: boolean;          // configured, but the ref no longer exists
  ahead: number | null;   // null = unknown (gone): never show 0/0 for it
  behind: number | null;
};
type Branch = {
  refname: string;        // full ref name: the identity sent back to Rust
  name: string;           // without refs/heads/ or refs/remotes/
  id: string;             // full object id (40 or 64 hex)
  symbolic_target: string | null; // origin/HEAD -> refs/remotes/origin/main: never an action target
  current: boolean;
  upstream: Upstream | null;     // null = no upstream (not "in sync")
  worktree: string | null;       // checked out in another worktree (path): cannot be checked out here
};
type Branches = { head: Head; local: Branch[]; remote: Branch[]; token: string };
```

Returned fields are snake_case, as in the other commands; command arguments are camelCase from the page (Tauri
default: `expectedId`, `startId`, `remoteRefname`). One `for-each-ref` (with `LC_ALL=C`, so
`ahead`/`behind`/`gone` are not translated), one `symbolic-ref`, one `rev-parse`, one
`--no-optional-locks status` and one `hash-object` (no write): listing writes nothing, not even the index stat cache
(tested). Names keep `/` and Unicode as Git stores them.

`token` = root + HEAD (attached refname and id, detached id, or unborn refname) + the object id of the full
`status --porcelain=v2 -z --untracked-files=all` output (index and working tree, untracked files included, ignored
files excluded). It is not a secret; it only detects change.

### Mutations (return `RepositorySummary`, as `commit_repository`)

| Command | Arguments | Effect |
| --- | --- | --- |
| `checkout_branch` | `refname`, `expectedId`, `token` | `git switch` to the local branch `refname` |
| `create_branch` | `name`, `startId`, `token` | creates `name` on commit `startId` and switches to it (Kotlin: create = create + checkout). From HEAD: pass `head.id` |
| `create_tracking_branch` | `remoteRefname`, `expectedId`, `name`, `token` | creates `name` on the remote-tracking branch, switches to it, sets it as upstream (Kotlin remote double-click). The page proposes `name` (e.g. `feature/x` for `origin/feature/x`); Rust validates it |

Flow for GM-89: call `list_branches` when the confirmation opens (not from a cached list), show what will happen
(target, carried local changes from the status), and send the shown `id`s and `token` back. After any result, success
or error, reload the summary and the branches: an error after a mutation may describe a switch that did happen.

## Protections (all refuse with "Nothing was changed" unless stated)

Checked under the mutex, in order:

1. Token: HEAD, index or working tree changed since the list (`STALE`: reload and retry). A token from another
   repository never matches (it holds the root).
2. Operation in progress (per-worktree `--git-path`): merge, cherry-pick, revert, rebase (`rebase-merge`,
   `rebase-apply`, also `git am`), sequencer, bisect. Then unmerged index entries, even without an operation
   (`stash pop` conflicts).
3. Target: must be a `refs/heads/` ref (checkout) or a `refs/remotes/` ref not ending in `/HEAD` (tracking); must
   still exist, must not be symbolic, must still hold `expectedId` ("moved since it was shown").
4. New name: refused when empty, over 1024 bytes, starting with `-`, `@` (Git accepts it, but it then reads as HEAD),
   control characters, or not printed back unchanged by `git check-ref-format --branch` (so `@{-1}` is refused, not
   expanded). Collisions with any local branch, and with the unborn HEAD's branch: same name ignoring case (one ref
   file on Windows/macOS; applied on Linux too, conservatively) and folder/file clashes (`feature` vs `feature/x`).
5. Start commit (`create_branch`): a full object id that `rev-parse --verify <id>^{commit}` returns unchanged (an
   abbreviated or SHA-1-sized prefix in a SHA-256 repository is refused).
6. Worktrees: a branch checked out in another worktree is refused (from `%(worktreepath)`, compared canonically).
7. Detached HEAD: leaving it is refused when its commits are on no branch, tag or remote-tracking ref (they would
   survive only in the reflog, which GitMiro does not show). Creating a branch on HEAD itself is allowed.

Then Git: `git switch --no-overwrite-ignore --no-guess <name>`. Never `--force`, `--discard-changes`, `--merge`,
`-C`, `-B`, `reset`, stash or fetch. Git itself carries local changes that do not collide (staged and unstaged, as
Kotlin/JGit did) and refuses changes or untracked files it would overwrite. `--no-overwrite-ignore` also refuses
overwriting an ignored file, which plain `git switch` replaces silently (verified on Git 2.51: an ignored
`secret.env` was overwritten without it).

## Partial failures and recovery

There is no transaction across Git commands; what can happen is reported, never hidden:

- Create: the branch ref is created first (`git branch --no-track <name> <id>`, no index or working tree change),
  then `git switch`. Reason: `git switch -c feature/x <id>` with an existing `feature` updates the index and working
  tree to `<id>`, then fails on the ref, leaving HEAD on the old branch with another commit's files staged (reproduced
  on Git 2.51). If the switch is refused or fails, the new ref is deleted with `update-ref -d <ref> <id>` (only while
  it still holds `<id>`). If that deletion fails, the error says the branch exists but is not checked out.
- After a failed switch, Rust re-reads the token: equal means "Nothing was changed"; different means "Git stopped
  part-way ... review the status" (Git checks before writing, so this needs an I/O failure mid-checkout, e.g. a file
  locked on Windows). Recovery: the status shows what changed; HEAD did not move.
- `post-checkout` hook failing: `git switch` exits with the hook's status after HEAD moved. Reported as "Switched to
  'x', but Git reported an error afterwards"; the branch is kept (tested).
- Tracking: the upstream is set after the switch (`git branch --set-upstream-to`). If that fails: "Switched to the new
  branch 'x', but its upstream could not be set" (tested by fault injection); the branch has no upstream, which GM-88
  can set.
- After success, HEAD must be on the branch at the expected id; otherwise an error names where it is (another program
  moved the ref in between).

Limits: the checks and Git are separate processes, so an external Git process (terminal, IDE) can still change the
repository between the check and the switch; Git's own refusals and the after-checks then apply. Hooks and filters run
as with the Git CLI (`git_command()` threat model). An unborn branch checked out in another worktree is not seen as a
name collision. A branch whose upstream config names a remote Git cannot map reads as "no upstream". Refnames that
are not UTF-8 are shown lossily and their actions are refused as "no longer exists".

## Kotlin compatibility

Kept: create = create + checkout; remote checkout = create local + upstream; local checkout carries non-conflicting
changes (JGit and `git switch` alike). Deliberate differences: no force anywhere, ignored files protected, name
checked by Git and collisions refused (JGit `RefAlreadyExistsException` only for exact names), `origin/HEAD` refused,
detached commits protected, stale confirmation refused, ahead/behind for every branch with upstream (Kotlin: current
branch ahead count only) and unknown instead of 0.

## Tests (`branches_tests.rs`, temporary repositories only)

Listing: several local and remote branches, `/` and Unicode, current branch, upstream in sync / ahead / behind /
diverged / gone / absent, symbolic `origin/HEAD`, detached, unborn and orphan, SHA-256 ids, linked worktree from both
sides, listing writes nothing. Mutations: create from HEAD (with untracked work kept) and from a chosen commit,
invalid names (including `@`, `@{-1}`, `--force`, `HEAD`), case and folder/file collisions, local checkout, refused
non-branch targets, tracking branch with its config, `origin/HEAD` and existing local refused, remote moved or deleted
since shown, target moved, stale token (HEAD, working tree, index, other repository), carried changes, staged and
unstaged collisions, untracked and ignored collisions, merge, unmerged entries, cherry-pick and rebase in progress,
linked worktree, detached commits, injected failure after the ref creation, failing `post-checkout` hook, upstream
failure. Each refusal compares HEAD, all refs, `.git/config`, the index bytes and stages, the object count, every
working tree file (ignored ones included) and the status before and after.
