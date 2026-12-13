# GM-97: pull fast-forward only backend (T5.5.2)

Task GM-97 (US5.5 / GM-84). Rust backend only: no frontend change, no push. Contract: `docs/gm96-branch-sync-audit.md`
sections 5 and 14 (owner decisions D1 to D13, validated on 13 December 2026). Code: `src-tauri/src/pull.rs`, tests
`src-tauri/src/pull_tests.rs`; small extensions in `fetch.rs`, `branches.rs`, `remotes.rs` and `lib.rs`.

## 1. Architecture

No `git pull`. The pull is a GM-93 fetch of the upstream's remote, then `git merge --ff-only` to the exact id that fetch
proved, with every check repeated in between. No new sync infrastructure: the code reuses

| Need | Reused |
| --- | --- |
| Fetch, refspec and URL checks, redaction, stall limit, cancel, ref diff | `fetch::fetch_one`, `check_fetch_url`, `snapshot`, `diff`, `remotes::redact_text`/`secrets` |
| One network operation at a time, cancel by id | `fetch::Fetches` (new `start_pull`, `pull_running`), the existing `cancel_fetch` |
| HEAD, index and working tree token, operations in progress, conflicts | `branches::read`/`checked` (now `pub(crate)`), split into `checked` + `refusal` |
| Remotes token, refspecs, `fetch_blocked`, effective URL | `remotes::checked`/`read`/`find`/`effective_urls`, new `tracking_ref` |
| Read back what Git reached, never claim a rollback | the `branches::switch` pattern |

Additions to existing modules:

- `fetch_one(.., required: Option<&str>, ..)`: the pull passes `refs/heads/<upstream>` as an extra refspec without
  destination, first on the command line, with `--write-fetch-head`. It writes nothing but `FETCH_HEAD`, and when the
  remote no longer has that branch Git fails before writing any ref (`couldn't find remote ref`). This is how the pull
  proves the upstream still exists without pruning (section 4). `fetch_remotes` passes `None`: GM-93 is unchanged.
- `remotes::tracking_ref(refspecs, source)`: the remote-tracking ref the refspecs map a remote branch to, `None` when a
  negative refspec excludes it, an error when two refspecs map it to different refs. Git's `%(upstream)` ignores
  negative refspecs (measured on 2.51, 2.43, 2.39.5), so GitMiro computes the mapping itself and requires Git to
  agree.
- `branches::State` keeps the counts of tracked changes and untracked files read from the same status.

## 2. IPC contracts

DTOs serialize snake_case; arguments are camelCase from the page (Tauri default).

```ts
pull_preview(path) -> PullPreview            // reads local refs only, writes nothing
type PullPreview = {
  head: Head;                                // as list_branches: attached | detached | unborn
  remote: string | null; url: string | null; // url: effective fetch URL (after insteadOf), redacted
  merge: string | null;                      // branch.<b>.merge (refs/heads/x on the remote)
  upstream: string | null;                   // refs/remotes/<remote>/x
  tracking_id: string | null;                // "as of the last fetch": local ref, not the remote's state
  ahead: number | null; behind: number | null;
  incoming: { id: string; subject: string }[]; incoming_count: number | null;  // first 50, exact count
  untracked: number;
  blocked: string | null;                    // why GitMiro will not pull now (redacted)
  branches_token: string; remotes_token: string;
};

pull_branch(path, branchesToken, remotesToken, operationId, refname, expectedId, upstreamId | null) -> PullReport
confirm_pull(path, operationId, upstreamId) -> PullReport   // only after needs_confirmation, no fetch
cancel_fetch(operationId) -> bool                           // existing command; network phase only
event "pull-progress": { operation_id, phase: "fetching" | "verifying" | "fast_forwarding", cancellable }

type PullReport = {
  operation_id: string; refname: string;
  outcome: "up_to_date" | "ahead" | "fast_forwarded" | "needs_confirmation" | "diverged" | "unrelated"
         | "upstream_gone" | "refused" | "fetch_failed" | "fetch_cancelled" | "cancelled"
         | "merge_failed" | "unknown";
  remote: string | null; upstream: string | null;
  fetch: RemoteFetch | null;     // GM-93 result of this call's fetch: outcome, changes, other_changes, message
  old_id: string;                // the branch's id the user confirmed
  new_id: string | null;         // read at the end; null when unknown
  tracking_before: string | null;// remote-tracking ref before the fetch
  fetched_id: string | null;     // the upstream's id proven by this fetch (or being confirmed)
  ahead: number | null; behind: number | null;   // against fetched_id
  incoming: CommitLine[]; incoming_count: number | null;
  head: Head | null;             // read after the fast-forward ran
  orig_head: string | null;      // after the fast-forward ran
  ref_changes: RefChange[] | null; // refs changed during the fast-forward phase
  clean: boolean | null;         // after it ran: no staged/unstaged change, no conflict
  message: string | null;        // redacted
};
```

Errors (`Err`) only when nothing ran: another fetch or pull running, the repository is not the open one, nothing waits
for this confirmation. Everything else is a report.

## 3. Phases and states

| # | Phase | Lock | Cancellable | On failure |
| --- | --- | --- | --- | --- |
| 1 | `pull_preview`: read only | none | - | `blocked` reason |
| 2 | User confirms the preview (GM-99) | none | - | - |
| 3 | Check the page's remotes and branches tokens, branch at `expectedId`, upstream (`resolve`) | mutation | before the fetch: `fetch_cancelled`, nothing ran | `refused`, nothing changed |
| 4 | Fetch with `fetch_one` (`required` = upstream) | network slot | yes (process tree stopped) | `fetch_failed` / `fetch_cancelled` / `upstream_gone` / `refused` (URL, transport) |
| 5 | Read `FETCH_HEAD`'s first line: the fetched id | network slot | yes | `refused` |
| 6 | Under the mutation lock: cancel check, remote settings unchanged (`fetch_settings`), branches token, branch id, same upstream, tracking ref == fetched id, no hidden files | mutation | yes: `cancelled` | `refused` ("Fetched, but not fast-forwarded") |
| 7 | Ancestry: `merge-base --is-ancestor` both ways, then `merge-base` | mutation | yes | `refused` when it cannot be determined |
| 8 | Fetched id differs from the confirmed one and the branch is behind: `needs_confirmation`, a pending record, no lock kept | none | - | - |
| 9 | `git merge --ff-only` to the exact id | mutation | **no** | `refused` (Git refused, nothing local changed) or `merge_failed` |
| 10 | Read back HEAD, branch, refs, ORIG_HEAD, status | mutation | - | `unknown` |

Relation of the branch `L` to the fetched id `O`: `L == O` -> `up_to_date`; `O` ancestor of `L` -> `ahead`; `L`
ancestor of `O` -> fast-forward candidate; a merge base -> `diverged` (US5.2); none -> `unrelated`. Git merge runs only
for a candidate, so `up_to_date` and `ahead` write nothing, not even `ORIG_HEAD`.

## 4. Refusals

Before the fetch (`refused`, nothing changed, no fetch): stale remotes or branches token; detached HEAD; unborn branch;
no upstream; several `branch.<b>.remote` or `.merge` values; local upstream (`remote = .`); upstream remote not
configured (or a URL); `branch.<b>.merge` not a plain `refs/heads/<x>` (no `*`, `:`, `^`, `+`, `?`, `[`, `\`, blank,
and `git check-ref-format`); refspecs not mapping it, a negative refspec excluding it, two refspecs mapping it to
different refs, or Git's `%(upstream)` disagreeing; remote `fetch_blocked` (refspec outside its namespace, collision,
`fetch.bundleURI`, no URL, `vcs` helper, unportable name); effective URL refused by `check_fetch_url` (remote helper,
other scheme, option-like host); staged or unstaged changes to tracked files (D2); merge, cherry-pick, revert, rebase,
am, sequencer or bisect in progress; unresolved conflicts; unverifiable working tree; branch also checked out in
another worktree; sparse checkout (`core.sparseCheckout`); index entries marked skip-worktree or assume-unchanged.

The upstream deleted on the remote: the `required` refspec makes the fetch fail before it writes anything, so the
stale `refs/remotes/<remote>/<x>` is neither used nor removed (`upstream_gone`). Prune stays off: GitMiro never prunes
implicitly to detect it.

After the fetch, refusals say "Fetched, but not fast-forwarded: <reason>. GitMiro did not change the branch, the index
or the working tree": the fetch may have moved remote-tracking refs (reported in `fetch.changes`), so no message says
the repository is unchanged.

Untracked and ignored files: allowed. Git refuses a fast-forward that would overwrite one (`--no-overwrite-ignore` for
ignored files); the pull reports `refused` and the file keeps its bytes.

## 5. Reconfirmation (D4)

`pull_branch` receives `upstreamId`, the `tracking_id` the dialog showed. When the branch is behind the fetched id and
that id is not `upstreamId` (including `null`: never fetched), nothing is merged: the report is `needs_confirmation`
with the new id, counts and incoming commits, and the backend keeps one pending record (`AppState.pending_pull`:
repository root, operation id, branches token, remotes token read after the fetch, branch, upstream, fetched id). No
lock is held while the user reads it.

`confirm_pull(operationId, upstreamId)` takes that record (once), requires `upstreamId` to be the fetched id, then
under the mutation lock checks the remotes token (any later fetch, remote or `branch.*` change refuses), the branches
token, the branch id and the upstream, the tracking ref still at the fetched id, and fast-forwards to exactly that id
without fetching again. The remote may have moved again meanwhile: the confirmed id is what is merged, never a newer
one. A refused confirmation means "pull again", which fetches once more; there is no automatic fetch/confirm loop.
Typical flow: when the remote moved since the last fetch, a pull takes two confirmations.

## 6. Fast-forward command and settings

```
git -c submodule.recurse=false merge --ff-only --no-squash --no-autostash --no-overwrite-ignore --no-edit --quiet <id>
env LC_ALL=C; timeout GIT_COMMIT_TIMEOUT (600 s, as commit: hooks run); never stopped by a cancel
```

| Setting | Measured effect | Handling |
| --- | --- | --- |
| `pull.rebase`, `pull.ff`, `pull.autostash`, `branch.<b>.rebase`, `rebase.autostash` | Read by `git pull` only | Not used (no `git pull`); test sets them all |
| `merge.ff=false`, `branch.<b>.mergeOptions=--no-ff` | Would make a merge commit | `--ff-only` on the command line wins |
| `branch.<b>.mergeOptions=--squash` | **Beats `--ff-only`**: "Squash commit -- not updating HEAD", staged changes, exit 0 (2.51, 2.43, 2.39.5) | `--no-squash` |
| `merge.autostash`, `pull.autostash` | Stash + conflict (probe 11) | `--no-autostash` |
| `merge.verifySignatures`, `mergeOptions=--verify-signatures` | Unsigned tip refused, nothing written | **Kept**: no `--no-verify-signatures`; Git's refusal reported (`refused`) |
| `submodule.recurse=true` | `git merge` did not update the submodule with or without the override (2.51, 2.43, 2.39.5); merge has no submodule option | `-c submodule.recurse=false` kept as a guard; test proves the submodule worktree is untouched |
| Ignored file in the way | Plain merge overwrites it (probe 15) | `--no-overwrite-ignore` |
| Hooks `post-merge`, `reference-transaction` | `post-merge` cannot change the outcome; `reference-transaction` can abort the ref update | Run (D11); result read back |

## 7. Concurrency

- The pull takes the network slot of `Fetches` for its whole run (`start_pull`): a second fetch or pull is refused,
  remote add/edit/remove are refused (`no_fetch_running`).
- While a pull runs, every index, branch or remote writer that goes through `in_open_repository` with `mutates`
  (stage, unstage, partial staging, conflict resolution, commit, checkout, create, rename, delete, set upstream) is
  refused under the mutation lock (`no_pull_running`). Reads stay allowed; the commit message draft save stays allowed
  (it touches neither the index nor a ref).
- The mutation lock itself is held only for the checks (phase 3), the re-checks and the fast-forward (phases 6 to 10).
- Nothing is held while a confirmation waits; the pending record is checked again on confirm.
- External programs (terminal, IDE) are not locked out. The tokens and read-backs detect their changes before the
  fast-forward; in the last instant, Git's own checks (`--ff-only`, overwrite protections) and the read-back cover the
  window. GitMiro does not claim its lock protects against them.

## 8. Cancellation

`cancel_fetch(operationId)` sets the slot's flag. Before the fetch: `fetch_cancelled`, nothing ran. During the fetch:
the Git process tree is stopped (GM-93), `fetch_cancelled`, the fetch's ref changes reported. After the fetch, before
the fast-forward (checked under the lock): `cancelled`. Once `pull-progress` says `fast_forwarding` (`cancellable:
false`) a cancel is not applied: GitMiro waits for Git and reports its real result, with "A cancel arrived after the
fast-forward had started; it was not applied". Only the 600 s timeout (a hook that never ends) can stop Git then, and
the read-back reports the state reached.

## 9. Normal effects of a successful fast-forward

HEAD unchanged (still on the branch); the branch ref moves to the fetched id; index and working tree updated to it;
reflogs of HEAD and the branch get `merge <id>: Fast-forward`; `ORIG_HEAD` = old id; hooks `post-merge` and
`reference-transaction` run; `FETCH_HEAD` and remote-tracking refs updated by the fetch; new objects. Nothing else:
other branches, tags, stash and config are unchanged (tested). Submodule worktrees are not updated (`clean: false`
when a gitlink moved). Git LFS and other smudge filters run as for any checkout (trust boundary of GM-91 8.7).

**Measured:** when Git refuses because an untracked or ignored file is in the way, it has already written `ORIG_HEAD`
(old id) on 2.51, 2.43 and 2.39.5: the report says so ("Git set ORIG_HEAD to ...") and returns it in `orig_head`.

## 10. Differences with Kotlin

As GM-96 section 4: Kotlin pulls with merge or rebase (setting), auto-stashes, needs no confirmation and refreshes
only on success. GitMiro fetches with checked refspecs, fast-forwards only, never stashes, refuses local changes and
divergence (US5.2), asks again when the remote moved, and reports fetch and local results apart.

## 11. Tests

`src-tauri/src/pull_tests.rs` (21 tests): bare remote + `ours` + `other`, `local_server` for 401 and a silent server
for cancel, never the network or a credential helper. Before/after comparisons: `everything` (HEAD, every ref, config,
index, stages, objects, every file, status) for refusals before the fetch; `Local` (HEAD, local refs, tags, stash,
config, index, files, status, reflogs, ORIG_HEAD) after the fetch.

| Test | Covers |
| --- | --- |
| `fast_forwards_exactly_to_the_fetched_id_and_touches_nothing_else` | preview fields; phases and `cancellable`; exact id; ORIG_HEAD; `Fast-forward` reflog; only `main` in `ref_changes`; other branch, local tag, stash, config, untracked file kept; remote tag not fetched |
| `reports_up_to_date_and_ahead_without_running_git_merge` | up to date and ahead write nothing (no ORIG_HEAD, no reflog entry) |
| `refuses_diverged_and_unrelated_histories_but_reports_the_fetch` | divergence, no common ancestor; tracking ref moved and reported |
| `refuses_before_the_fetch_what_it_cannot_pull_safely` | 21 cases: detached, unborn, no upstream, local upstream, ambiguous merge, unknown remote, merge not a branch, negative refspec, two destinations, refspec into `refs/heads`, `ext::` URL, `insteadOf` to `ext::`, staged, unstaged, merge / cherry-pick in progress, rebase stopped, unresolved conflict, branch checked out twice, assume-unchanged, sparse checkout; each: preview `blocked`, `refused`, no fetch, `everything` unchanged |
| `refuses_a_page_whose_tokens_or_upstream_changed_since_shown` | upstream setting changed, branch moved |
| `refuses_an_upstream_deleted_on_the_remote_even_with_its_tracking_ref_left` | `upstream_gone`; nothing fetched (not even another branch), stale ref kept and unused |
| `keeps_untracked_and_ignored_files_git_would_overwrite` | Git refuses, bytes kept, ORIG_HEAD reported |
| `asks_for_a_new_confirmation_when_the_remote_moved_since_shown` | `needs_confirmation`, nothing merged; confirm goes to the confirmed id though the remote moved again; no second fetch |
| `refuses_a_confirmation_of_another_id_or_after_the_repository_changed` | another id, staged change, fetched again, upstream changed |
| `overrides_pull_and_merge_settings_that_would_widen_the_fast_forward` | `pull.rebase`, `pull.ff`, `pull.autostash`, `rebase.autostash`, `merge.ff`, `merge.autostash`, `branch.main.rebase`, `mergeOptions=--no-ff --squash --no-commit`, `submodule.recurse`: exact fast-forward, nothing staged, no stash |
| `honours_the_signature_policy_and_reports_git_refusing` | `merge.verifySignatures`, `mergeOptions=--verify-signatures`: refused, nothing local changed |
| `never_updates_submodules_even_when_configured_to` | `submodule.recurse=true`: gitlink moved, submodule worktree untouched, `clean: false` |
| `keeps_configured_prune_off_and_other_branches_and_tags_untouched` | `fetch.prune`, `remote.origin.prune`, `tagOpt=--tags` neutralized |
| `pulls_the_branch_of_a_linked_worktree` / `pulls_through_a_custom_single_refspec` | linked worktree; single non-glob refspec |
| `runs_hooks_and_reports_what_git_reached` | failing `post-merge` (fast-forwarded); `reference-transaction` abort (reported, HEAD unchanged, no rollback claimed) |
| `cancels_only_before_the_fast_forward_starts` | cancel before the fetch, after it, and during the fast-forward (not applied) |
| `cancels_a_hanging_fetch_and_leaves_the_branch` | silent HTTP server, cancel within seconds |
| `reports_an_authentication_failure_without_any_secret` | HTTP 401 with user-info and query token: `fetch_failed`, no secret in preview or report |
| `refuses_after_the_fetch_when_the_repository_changed_meanwhile` | concurrent commit, upstream change, remote URL change between fetch and fast-forward; "Fetched, but not fast-forwarded", never "Nothing was changed" |
| `blocks_index_and_branch_writers_only_while_a_pull_runs` | `no_pull_running`, shared slot, cancel by id, slot released |

Every run asserts the mutation lock is free afterwards (also after failures).

Executed on 13 December 2026 at `e957ba4e`:

| Platform | Git | Checks | Result |
| --- | --- | --- | --- |
| Windows 11 | 2.51.0.windows.1 | `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test` | clean, clean, 273 passed / 0 failed / 1 ignored |
| WSL Ubuntu (Linux FS clone `~/gm97`, rustc 1.100) | 2.43.0 | same | clean, clean, 274 passed / 0 failed / 1 ignored (one Unix-only test) |
| Container `rust:1.94-bookworm` (`docs/gm95/git-2.39/run-in-container.sh`) | 2.39.5 | `cargo test --locked` | 274 passed / 0 failed / 1 ignored; 21/21 pull tests; all 16 003 Git calls were 2.39.5 (`docs/gm97/git-2.39/`) |

No frontend change: `npm test` and `npm run build` were not run for this task.

Probes `docs/gm97/probe-pull.sh` (bare + two clones, no global or system config), outputs
`docs/gm97/probe-result-windows.txt`, `probe-result-wsl.txt`, `probe-result-git-2.39.txt`, identical on 2.51, 2.43 and
2.39.5 apart from ids: (P1) the destination-less refspec is `FETCH_HEAD`'s first line, for-merge, and a deleted
branch fails the fetch with exit 128 and no ref written; (P2) `%(upstream)` ignores a negative refspec; (P3)
`mergeOptions=--squash` beats `--ff-only` without `--no-squash`; (P4) an untracked file in the way: exit 1, HEAD
unchanged, ORIG_HEAD written; (P5) `merge --ff-only` does not update a submodule worktree with
`submodule.recurse=true`, with or without the `-c` override.

## 12. Limits

1. A remote that moved since the last fetch needs a second confirmation (D4), by design.
2. External programs can change the repository between the last check and Git's run; Git's checks and the read-back
   cover it, GitMiro does not lock them out.
3. The fast-forward is not cancellable; a hung hook is stopped only by the 600 s timeout, after which the state reached
   is reported.
4. `ORIG_HEAD` may be written by a refused fast-forward (Git's own behaviour), reported.
5. Not supported, refused: sparse checkout, skip-worktree or assume-unchanged entries, a branch checked out in two
   worktrees, local upstreams, pulls of other branches than the current one.
6. SSH remotes, a real hosting service and macOS are not tested (as US5.4); signed-commit success (gpg/ssh key) is not
   tested, only the refusal of an unsigned tip.
7. Frontend (GM-99), push and force-with-lease (GM-98) not started.
