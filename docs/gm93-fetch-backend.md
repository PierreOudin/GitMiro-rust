# GM-93: fetch, explicit prune, progress and cancel (T5.4.3)

Task GM-93 (US5.4 / GM-83), Rust backend only: `src-tauri/src/fetch.rs`, tests in `fetch_tests.rs`, two IPC commands in
`lib.rs`. It implements sections 5.5 to 5.10 of `docs/gm91-remotes-fetch-audit.md` with the owner decisions of its
sections 8 and 9. Git behaviour was measured with `docs/gm93/probe-fetch.sh` on Git 2.51.0.windows.1 and Git 2.43.0
(WSL), on throwaway repositories only; outputs in `docs/gm93/probe-result-*.txt`, identical apart from curl wording.

## IPC contract (for GM-94)

```ts
type Outcome = "running" | "fetched" | "refused" | "failed" | "timed_out" | "cancelled" | "not_started";
type RefChange = { refname: string; old_id: string | null; new_id: string | null }; // null old: created, null new: pruned
type RemoteFetch = {
  remote: string;
  outcome: Outcome;                  // never "running" in a report
  changes: RefChange[] | null;       // under refs/remotes/<name>/; null: Git did not run, or refs unreadable after
  other_changes: RefChange[] | null; // other refs that changed meanwhile (another program), never the refspecs
  message: string | null;            // why refused, failed, timed out or cancelled; redacted
};
type FetchReport = { operation_id: string; prune: boolean; remotes: RemoteFetch[] };
type FetchProgress = { operation_id: string; remote: string; index: number; total: number; outcome: Outcome };

fetch_remotes(path, token, operationId, remote: string | null, prune: boolean) -> FetchReport // null: every remote
cancel_fetch(operationId) -> boolean   // true: that fetch was running
// event "fetch-progress": FetchProgress, once with "running" when a remote starts, once with its outcome
```

- `operationId` is drawn by the page (1 to 64 characters, `A-Z a-z 0-9 - _`, unique per click), so it can filter the
  events and cancel before the command returns. Events are listened to with the existing `core:event:allow-listen`
  permission: no new capability.
- `Err` (no report) only when nothing ran: stale token, unknown remote, another fetch running, unreadable remotes,
  repository not open. A repository without remotes returns an empty report.
- After any fetch the page reloads the remotes (the token covers `refs/remotes/`), branches and history, even after a
  failure or a cancel.

## Decisions

| Topic | Decision | Evidence |
| --- | --- | --- |
| Trigger | Only `fetch_remotes`, called by the page on a user action. No fetch on open, focus, timer or after another action. | code |
| Fetch all | Orchestrated in Rust, one remote after the other, with the single-remote engine; `git fetch --all` is never used (it would skip GitMiro's checks). A refused or failed remote does not stop the next. | test `fetches_every_remote_and_goes_on_after_a_failing_one` |
| `remote.<name>.skipFetchAll` / `skipDefaultUpdate` | **Not honoured**, as in Kotlin (JGit `remoteList()` fetches every remote). Every remote is fetched or reported. | Kotlin `FetchAllRemotesGitAction.kt` |
| Request check | The page's `token` (all `remote.*`, `branch.*`, `url.*`, `fetch.prune`, `fetch.bundleURI` settings of every config file and every `refs/remotes/` ref) is checked under the **mutation lock**; before each remote, the settings except `branch.*` (and their `insteadOf` rewrites) are read again and must equal those checked, else `refused`. An upstream set meanwhile does not change what Git fetches or writes (refspecs are explicit), so it does not stop the next remotes. | `refuses_remotes_changed_since_they_were_shown`, `an_upstream_set_during_a_fetch_all_does_not_stop_the_next_remotes` |
| Locks | A fetch slot (one fetch at a time) is taken first, then the mutation lock only while the request is checked: a long fetch does not block staging or committing (audit 5.10). Remote add, edit and remove check the slot under the mutation lock and are refused while a fetch runs. Both are RAII guards: freed on success, error, panic or cancel. | `waits_for_the_mutation_lock_and_blocks_remote_changes_while_it_runs`, `runs_one_fetch_at_a_time_and_cancels_only_the_one_named` |
| Refused before Git runs | `fetch.bundleURI` set to a non-empty value in any config file Git reads (repository, included, worktree, global, system, command): Git would first download bundles from that address, write `refs/bundles/*` and set `fetch.bundleCreationToken` (probed on Git 2.51: `refs/bundles/heads/main` created). The remote's `fetch_blocked` names the setting and its scope, never the address; the config is not changed to work around it; an empty value turns it off, as in Git. No URL (Git would read the name as a path, probe 8); `remote.<name>.vcs` (remote helper); no refspec; a refspec writing outside `refs/remotes/<name>/` (`refs/heads`, `refs/tags`, mirror `refs/*`); a namespace colliding with another remote's (nested, other remote's destination, same name ignoring case); a name Windows cannot store; an effective URL (first URL after `insteadOf`) that is a remote helper (`x::`), another scheme than `https`, `http`, `ssh`, `file`, starts with `-`, has an option-like host or user, or a one-letter scp host (`C:path`). A password or a relative path in an existing remote's URL is kept (owner decision, audit 7.5). | `refuses_refspecs_and_remotes_that_write_outside_their_namespace`, `refuses_urls_transports_and_names_it_cannot_bound`, `checks_fetch_urls` |
| Git command | `git fetch --atomic --refmap= --upload-pack=git-upload-pack --no-recurse-submodules --no-tags --no-prune-tags --no-auto-maintenance --no-write-commit-graph (--prune \| --no-prune) -- <name> <refspecs>`, separate arguments, no shell; env `LC_ALL=C`, `GIT_ALLOW_PROTOCOL=https:http:ssh:file`, `GIT_HTTP_LOW_SPEED_LIMIT=1`, `GIT_HTTP_LOW_SPEED_TIME=600`, plus `git_command()` (`GIT_TERMINAL_PROMPT=0`, stdin null, no console). No global `--force`. | probes 1 to 11 |
| Refspecs | The configured values, all checked, are passed explicitly with `--refmap=`: Git ignores `remote.<name>.fetch` then (probe 4), so a config change cannot redirect the fetch. Negative refspecs keep excluding (probe 5, test); `+` keeps allowing a non-fast-forward update inside the namespace; without `+` Git rejects it and `--atomic` writes nothing for that remote (probe 7, test). | `honours_custom_negative_and_forced_refspecs_atomically` |
| Prune | Opt-in per call (`prune: true`), never stored. `--no-prune` otherwise, which beats `fetch.prune` and `remote.<name>.prune` (probe 2). Git prunes only refs its refspecs map, so only inside the namespace; refs excluded by a negative refspec stay; other remotes' refs, local branches and tags stay. GitMiro deletes nothing itself. Each pruned ref is reported with its old id. | `prunes_only_when_asked_whatever_the_config_and_never_tags` |
| Tags | `--no-tags --no-prune-tags` beat `remote.<name>.tagOpt=--tags`, `fetch.pruneTags` and `remote.<name>.pruneTags` (probe 3): a fetch never creates, moves or deletes a tag. | same test |
| Config-driven programs | `--upload-pack=git-upload-pack` overrides `remote.<name>.uploadpack` (probe 11, test: no marker); `GIT_ALLOW_PROTOCOL` refuses `ext::`, `git://` and `vcs` helpers inside Git too; `--no-recurse-submodules` overrides `fetch.recurseSubmodules` and `submodule.recurse` (Git documentation; not probed). Still run, as for every Git command (audit 8.7): `credential.helper`, `core.sshCommand`, hooks (`reference-transaction`), `http.*` settings. | tests |
| Automatic maintenance | Off (`--no-auto-maintenance`, `--no-write-commit-graph`): after a fetch Git would otherwise run `git maintenance run --auto` / `gc --auto`, which can repack, expire objects, take long and detach into the background beyond the cancel's process tree. Other Git commands still run it. | design |
| Credentials, SSH | Git's credential helpers and SSH as configured (GCM on Windows); GitMiro shows, stores and caches none. Prompts off: a missing credential fails. Errors mapped as for clone (`network_error`, shared with `run_clone`). | `reports_an_authentication_failure_without_any_secret` |
| Result | Every ref is read before and after each remote (`for-each-ref`); `changes` are the differences under `refs/remotes/<name>/`, `other_changes` the others. Computed after a failure or a cancel too; when the refs cannot be read again, `changes` is `null` and the message says the outcome is unknown: no "nothing changed" and no rollback is ever claimed. | all tests |
| Guarantees | Never changed by a fetch (tested before/after each one): HEAD, `refs/heads`, `refs/tags`, `refs/stash`, `.git/config`, the index bytes, every working tree file, `status`. Normally changed: `refs/remotes/<name>/*`, the object store (received objects, kept even when a fetch is cancelled or rejected, unreferenced until gc), `FETCH_HEAD` (rewritten by each remote of a fetch all). | `Kept` in every test |
| Progress | Per remote: `fetch-progress` events (`running`, then the outcome) with `index` of `total`. Git gives no reliable overall percentage for a fetch (its stderr counters cover phases of unknown count and are only printed to a terminal), so each remote is indeterminate while it runs. | design |
| Cancel | `cancel_fetch(id)` sets the flag of that operation only; `Stop::WhenSet` kills the Git process tree (own process group on Unix, `taskkill /T` on Windows: transport, index-pack, helpers, hooks). The running remote is `cancelled` (with what Git had written, read again), the others `not_started`. Idempotent. A cancel that arrives before its fetch started (IPC calls may cross) is kept for that id and applies when it starts; a cancel for a finished operation is never applied to another one. | `cancels_the_running_fetch_and_starts_no_other`, `reports_the_refs_git_wrote_before_it_was_cancelled`, `a_cancel_sent_before_the_fetch_starts_still_applies` |
| Timeouts | No overall limit, as for clone (a large fetch over a slow link takes what it takes; Cancel is always there). An HTTP transfer receiving nothing for 10 minutes (`GIT_CLONE_STALL_TIMEOUT`) fails as `timed_out`, as does a connection Git reports timed out; SSH uses ssh's own timeouts. The reads before and after (config, refs) keep the 120 s `GIT_TIMEOUT`. | `stops_a_stalled_transfer_as_timed_out` (2 s limit) |
| Secrets | Messages pass `redact_text` (GM-92 closing check): known URLs and their rewrites replaced, then user-info, query and fragment of every `scheme://` URL masked. Events carry no message. Nothing is logged. | `reports_an_authentication_failure_without_any_secret` (report, JSON and events searched) |

## Concurrency (closing check)

Guarantees, all on one process (the app); `AppState` holds one fetch slot and one mutation lock:

- **Two fetches**: the slot admits one; the second gets `Err` ("A fetch is already running") and runs no Git.
- **Fetch vs remote add, edit, remove**: the fetch takes its slot first, then the mutation lock to check its token; a
  remote change takes the mutation lock first, then checks the slot. Two IPC calls started at the same moment
  therefore never both go through: either the change sees the slot and is refused ("A fetch is running ... Nothing
  was changed"), or it ran first and the fetch finds its token stale and runs nothing. Tested over repeated rounds of
  two threads released by a barrier (`a_fetch_and_a_remote_change_started_together_never_both_go_through`).
- **Fetch vs branch actions** (checkout, create, create tracking, rename, delete, upstream): not blocked. They write
  `refs/heads`, `HEAD`, the index, the working tree and `branch.*`; a fetch writes only `refs/remotes/<name>/`, objects
  and `FETCH_HEAD`. Creating a tracking branch names its remote-tracking ref with the id the page showed: if the fetch
  moved or pruned it meanwhile, the action is refused ("moved since it was shown", "no longer exists"); otherwise the
  branch is created on that id (`git branch --no-track <name> <id>`), never on whatever the ref holds by then. An
  upstream set during a fetch all does not stop the next remotes (above).
- **Fetch vs staging, commit, drafts, conflict resolution**: not blocked; the mutation lock is held only while the fetch
  checks its request (milliseconds). A commit made meanwhile shows in `other_changes`.
- **Reads** (`list_remotes`, `list_branches`, status, history) never wait for a fetch.

Limits: a branch delete and a `--prune` fetch may both rewrite `packed-refs`; Git's lock then fails one of them, which
is reported (the fetch as `failed` with nothing written for that remote, `--atomic`). Programs other than GitMiro are
not serialized (see Limits).

## Differences from the audit

- 5.8 / 5.11: fetch all runs in Rust (asked for GM-93), not by the page calling one remote at a time; hence
  `fetch_remotes(.., operationId, remote | null, prune)` instead of `fetch_remote(.., name, prune)`, per-operation
  `cancel_fetch(operationId)`, and `fetch-progress` events (the audit planned none). Fields are snake_case.
- 5.8 result: an `outcome` per remote replaces `error`/`cancelled`, `changes` can be `null`, `other_changes` added; no
  "new tags" (owner decision 8.1, `--no-tags`).
- 5.5: `--no-tags`, `--no-auto-maintenance`, `--no-write-commit-graph` added.
- 5.3: fetch also refused without URL, with `vcs`, for a non-portable name, and on the effective URL check.
- 5.10: the mutation lock is held while the request is checked (not for the transfer).
- `skipFetchAll` not honoured (Kotlin parity), recorded here.

## Limits

- A program other than GitMiro can still change the config between the last check and Git's start (milliseconds);
  `--refmap=` and the checked refspecs still bound the refs Git writes, and the result is read from the refs.
- `other_changes` lists any ref that changed while Git ran (a commit made meanwhile in GitMiro is allowed); it does not
  say who changed it.
- No real SSH server tested, no macOS run, Git 2.39 not executed (no isolated 2.39 environment on the machine;
  required check of GM-95). In Git 2.39's `fetch-options.txt` every option used
  is documented except the negated forms `--no-prune` and `--no-prune-tags` (`--prune` and `--prune-tags` are), which
  Git 2.43 and 2.51 accept (probes); `--porcelain` (2.41) is not used.
- An invalid refspec in another remote makes every fetch fail (probe 10): reported as Git's error.
- Remotes from `.git/remotes/` and `.git/branches/` files are not listed, so not fetched (GM-92 limit).
- `fetch.bundleURI`: refused, not supported (no bundle download, no `refs/bundles/`). Remove the setting with Git to
  fetch from GitMiro.
- Clone messages (`run_clone`) still only hide user-info: masking their query strings and fragments with
  `remotes::redact_text` is a required check of GM-95.
