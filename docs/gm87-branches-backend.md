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
`--no-optional-locks status`, one `hash-object --no-filters --stdin-paths` (only when there are changed or untracked
files) and one `hash-object --stdin` (none writes): listing writes nothing, not even the index stat cache (tested).
Names keep `/` and Unicode as Git stores them.

`token` (`gm87-v2`) = root + HEAD (attached refname and id, detached id, or unborn refname) + the object id of the
full `status --porcelain=v2 -z --untracked-files=all` output followed by a fingerprint of the working tree. It is not
a secret; it only detects change.

The status alone was not enough (GM-87 v1, found by the independent validation): it holds the HEAD and index object
ids, the modes and the paths, but not the current bytes of a file that is already `.M` or untracked (`?`), so editing
it again left the token unchanged. The fingerprint adds, for every untracked file and every tracked file whose
working tree copy differs from the index (`.M`, `.T`, `.A` intent-to-add), in status order:

- the raw path bytes and the type: regular file, symbolic link (the raw bytes of its target, from `read_link` and
  `as_encoded_bytes`, never followed nor made UTF-8: `display()` showed `x\xfd` and `x\xfe` alike) or folder (a submodule or nested repository, whose content Git does not look into and a switch does not touch);
- for a regular file, the executable bit (Unix; Windows has none) and the object id of its bytes, from
  `git hash-object --no-filters --stdin-paths`: raw bytes (no clean filter, no CRLF conversion, no command run),
  nothing written, no index refresh. Every path is C-quoted on the way in, so a name with a newline, a trailing CR or
  a leading `"` cannot be misread (tested on Unix). Paths are bytes on Unix, UTF-8 on Windows (as Git for Windows
  writes them).

Tracked files Git reads as unchanged are not hashed: any edit makes them `.M` (Git's own stat and racy-timestamp
checks), which changes the status. Ignored files are in neither the status nor the fingerprint, so editing one does not
invalidate a confirmation; they are protected otherwise: `git switch --no-overwrite-ignore` refuses any switch that
would overwrite one, and leaves the others as they are.

When the fingerprint cannot be made safely, no token is computed (`gm87-v2 unverifiable`): the list still works, and
every mutation is refused with "The local changes could not be checked (...), so the action cannot be confirmed
safely. Nothing was changed" (wording generalized by GM-88, which shares the check). This covers a file that cannot be read (locked by another program on Windows, no read
permission on Unix), a file that vanished between the status and the hash, a path that is not valid here, another
file type (FIFO, socket), and changed plus untracked files over 256 MiB in total (`MAX_FINGERPRINT_BYTES`: hashing
them on every list would be slow). A `hash-object` that fails or exceeds the usual Git time limit is refused too.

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

1. Token: refused when the working tree cannot be fingerprinted now (see above), then when HEAD, the index or the
   working tree (status or fingerprint) changed since the list (`STALE`: reload and retry). A token from another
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
   Settings already present under the new name (`branch.<name>.*`, any key, any config file: left by an earlier
   branch) are refused too, as for a rename (GM-88): the new branch would take them over (GM-90).
5. Start commit (`create_branch`): a full object id that `rev-parse --verify <id>^{commit}` returns unchanged (an
   abbreviated or SHA-1-sized prefix in a SHA-256 repository is refused).
6. Worktrees: a branch checked out in another worktree is refused (from `%(worktreepath)`, compared canonically).
7. Detached HEAD: leaving it is refused when its commits are on no branch, tag or remote-tracking ref (they would
   survive only in the reflog, which GitMiro does not show). Creating a branch on HEAD itself is allowed.

Then Git: `git switch --no-overwrite-ignore --no-guess -- <name>` (`--`: a listed ref such as `refs/heads/--orphan=x`
is valid and would otherwise be read as an option; GM-90). Never `--force`, `--discard-changes`, `--merge`,
`-C`, `-B`, `reset`, stash or fetch. Git itself carries local changes that do not collide (staged and unstaged, as
Kotlin/JGit did) and refuses changes or untracked files it would overwrite. `--no-overwrite-ignore` also refuses
overwriting an ignored file, which plain `git switch` replaces silently (verified on Git 2.51: an ignored
`secret.env` was overwritten without it).

## Partial failures and recovery

There is no transaction across Git commands; what can happen is reported, never hidden:

- Create: the branch ref is created first (`git branch --no-track <name> <id>`, no index or working tree change),
  then `git switch`. Reason: `git switch -c feature/x <id>` with an existing `feature` updates the index and working
  tree to `<id>`, then fails on the ref, leaving HEAD on the old branch with another commit's files staged (reproduced
  on Git 2.51).
- Every outcome of `git switch` goes through one path: a non-zero exit, but also Git that could not be started, was
  stopped at the time limit, or whose output could not be read. HEAD is then read again before anything else:
  - HEAD is on the branch: the switch happened; the branch is kept and the error says "Switched to 'x', but Git
    reported an error afterwards" (a failing `post-checkout` hook, or an outcome lost after Git switched).
  - HEAD is elsewhere: the switch did not happen; a branch this action created is deleted with
    `update-ref -d <ref> <id>` (only while it still holds `<id>`). If that deletion fails, the error says the branch
    exists but is not checked out.
  - HEAD cannot be read: nothing is deleted (the branch may be the one checked out) and nothing is claimed unchanged:
    "Could not tell whether the switch to 'x' happened (...): HEAD could not be read ... The new branch 'x' was kept,
    as it may be checked out. Reload the repository and review the status before going on".
- After a switch that did not happen, Rust re-reads the token: equal (and fingerprinted) means "Nothing was changed";
  different means "Git stopped part-way ... review the status" (Git checks before writing, so this needs an I/O
  failure mid-checkout, e.g. a file locked on Windows); unreadable or not fingerprinted means "The working tree could
  not be read again to check it; review the status". Recovery: the status shows what changed; HEAD did not move.
- `post-checkout` hook failing: `git switch` exits with the hook's status after HEAD moved. Reported as "Switched to
  'x', but Git reported an error afterwards"; the branch is kept (tested).
- Tracking: the upstream is set after the switch (`git branch --set-upstream-to`). If that fails: "Switched to the new
  branch 'x', but its upstream could not be set" (tested by fault injection); the branch has no upstream, which GM-88
  can set. A switch that happened but reported an error (failing `post-checkout` hook) still gets its upstream, and the
  error says so ("Its upstream was set to 'origin/x'"; GM-90).
- After success, HEAD must be on the branch at the expected id; otherwise an error names where it is (another program
  moved the ref in between).

Limits: the checks and Git are separate processes, so an external Git process (terminal, IDE) can still change the
repository between the check and the switch; Git's own refusals and the after-checks then apply. Hooks and filters run
as with the Git CLI (`git_command()` threat model). The fingerprint is a read, not a lock: a file edited after the
check, while `git switch` runs, is handled by Git alone (it refuses to overwrite local changes). It does not cover
ignored files (above), the content of submodules and nested repositories (a switch without `--recurse-submodules`
does not touch it), or an edit Git itself cannot see on a file it reads as unchanged (same size and timestamps restored
by a tool, outside Git's racy-timestamp window). An unborn branch checked out in another worktree is not seen as a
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

Added by the validation fixes:

- Stale token when only bytes change (`refuses_a_stale_snapshot_when_only_file_bytes_changed`): a tracked `.M` file
  (`unsaved A` -> `unsaved B`), an untracked file (`private A` -> `private B`) and an intent-to-add file, each with the
  same length and the modification time restored; the test first asserts that the porcelain status is byte for byte
  the same, then that the old confirmation is refused with nothing changed, then that a fresh one switches and
  carries the latest bytes. With the token made of the status only, this test fails (the checkout goes through).
- Unix only (`..._when_a_link_a_mode_or_an_odd_name_changed`): untracked dangling symbolic link retargeted, executable
  bit set on an untracked file, file named `"quoted<LF>name<CR>` edited; same assertions.
- Unix only (`..._when_a_non_utf8_link_target_changed`, from the second validation of `2e9419bc`): a tracked link
  already `.M` and an untracked link retargeted from `x\xfd` to `x\xfe` (same lossy text); same status, new token,
  old confirmation refused. It failed on `2e9419bc` (same token). Every `stale_after` case now also asserts that the
  token changed, and the shared test oracle compares link targets as raw bytes (it used `to_string_lossy`).
- Unverifiable (`refuses_when_the_local_changes_cannot_be_read`): an untracked file locked with no sharing (Windows)
  or with mode 000 (Unix, run as a regular user): listing works, both the old and the new token are refused with
  "could not be checked", nothing changed once the file is released.
- After the ref creation (fault points distinct from `switch`, which fails before Git runs): `switch-output` (Git ran,
  its outcome is lost) keeps the branch when Git switched, and removes it with "Nothing was changed" when Git refused;
  `switch-head` (HEAD unreadable after Git) keeps the branch in both cases, never says "Nothing was changed", and
  changes nothing else.

Added by the US5.3 Code Review (GM-90): `checks_out_a_branch_whose_name_reads_as_an_option` (`--orphan=x`,
`--detach`, `-cfoo`: switched to, no branch created, files unchanged),
`sets_the_upstream_when_the_switch_happened_before_git_failed` and
`refuses_creating_a_branch_onto_settings_left_for_its_name` (create and create from a remote branch). Each fails with
its fix removed (checked on Windows).

Count: `branches_tests.rs` held 26 `#[test]` at `c627d1ef` (the first report said 27 by mistake); it now holds 33,
of which 31 run on Windows (two are Unix only).

Run on Windows 11 (Git 2.51.0.windows.1) and WSL Ubuntu (Git 2.43.0, clone `~/gm87`): `cargo fmt --check`,
`cargo clippy --all-targets -- -D warnings`, `cargo test` = 183 passed on Windows, 184 on WSL, 1 ignored
(pre-existing) on both.
