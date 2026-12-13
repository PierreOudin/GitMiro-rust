# GM-96: safe branch sync contract, Kotlin vs Rust, fixtures (T5.5.1)

Task GM-96 (US5.5 / GM-84). Audit only: no product code. It compares the Kotlin pull and push code with what the Rust
backend already has, records Git CLI behaviour measured on throwaway repositories, and fixes the contracts that T5.5.2
(GM-97, pull fast-forward only), T5.5.3 (GM-98, push and force-with-lease), T5.5.4 (GM-99, UX) and T5.5.5 (GM-100,
validation) implement. Section 14 records the owner's decisions (validated on 13 December 2026, before GM-97 started);
where they differ from the proposals of sections 5 to 8, section 14 wins.

References, read only:

- Kotlin/JGit: `Isipharm/GitMiro:main@17ebdde538bb8d6be39b881e62b91949c72df804` (still the tip of its `main` on
  13 December 2026; same SHA as the GM-86 and GM-91 audits).
- Rust: `PierreOudin/GitMiro-rust:main@92a1dbe8943d5ec10238f5973139147a1aa7aaaa` (US5.4 merged).
- Git probes: `docs/gm96/probe-sync.sh` (helper `docs/gm96/http401.py`), run on Git 2.51.0.windows.1 (Windows 11),
  Git 2.43.0 (WSL Ubuntu, Linux file system) and Git 2.39.5 (Debian 12 container `rust:1.94-bookworm`, `--network
  none`; the Git of macOS's Apple toolchain is also 2.39). Outputs: `docs/gm96/probe-result-windows.txt`,
  `probe-result-wsl.txt`, `probe-result-git-2.39.txt`. Each probe uses a bare "remote" `r.git` and two clones `a`
  (ours) and `b` (another user), `GIT_CONFIG_GLOBAL=/dev/null`, `GIT_CONFIG_NOSYSTEM=1`, `credential.helper=` (no
  credential manager), `GIT_ALLOW_PROTOCOL=https:http:ssh:file`; the only network address is `127.0.0.1` (probe 38).
  Probe numbers below are those of the script (there is no probe 19). The three versions agree except where noted.
  In the recorded outputs the work directory reads `<work>` and the push porcelain flag " " (fast-forward) reads
  `[ ]`.

## 1. What Kotlin does

| Area | Kotlin/JGit source | Behaviour |
| --- | --- | --- |
| Toolbar Pull | `ui/Menu.kt`, `RepositoryOpenViewModel.pull`, `domain/usecases/PullBranchUseCase.kt`, `data/git/remote_operations/PullBranchGitAction.kt` | JGit `pull()` of the current branch from its configured upstream. `PullType.DEFAULT` becomes merge, or rebase when the app setting "Pull with rebase as default" is on (default off). Shortcut Ctrl+U. Disabled only when the repository has no remote. No confirmation. |
| Pull with merge / with rebase | `ui/context_menu/PullContextMenu.kt` | The toolbar's extended menu offers the other mode ("Pull with rebase" or "Pull with merge"). |
| Auto-stash | `PullBranchGitAction`, `AppSettingsService.DEFAULT_AUTO_STASH_ON_MERGE = true` | For a merge pull with local changes, a JGit `SnapshotStashCreateCommand` (untracked files included) is created first; it is deleted when the pull has no conflict and kept otherwise ("Automatic snapshot stash before pull of ..."). Not done for a rebase pull. |
| Pull from a chosen remote branch | `ui/context_menu/BranchContextMenu.kt` "Pull "origin/x" to "main"", `pullFromRemoteBranch` | Merges (or rebases, per setting) any remote-tracking branch into the current branch: `setRemote(remoteName).setRemoteBranchName(simpleName)`; `remoteName` is the first path segment, wrong for a remote named `a/b`. |
| Pull result | `HasPullResultConflictsGitAction.kt` | Conflicts: warning "Pull produced conflicts, fix them to continue"; rebase stopped by local changes: error; otherwise "Pull completed". No upstream or a detached HEAD end in the JGit exception (not executed here). |
| Toolbar Push | `Menu.kt`, `PushBranchUseCase.kt`, `PushBranchGitAction.kt` | No confirmation. With an upstream: refspec `refs/heads/<current>:refs/heads/<upstream branch>` to the upstream's remote. Without one: refspec `refs/heads/<current>` to JGit's default remote `origin`, then the upstream is set automatically from the tracking ref JGit updated. Shortcut Ctrl+P. |
| Push "x" to "origin/y" | `BranchContextMenu.kt`, `pushToRemoteBranch` | No confirmation. `specificBranch.name` is the full ref (`refs/remotes/origin/y`, `JGitBranchMapper`) and only `refs/heads/` is stripped from it, so by reading the destination becomes `refs/heads/refs/remotes/origin/y` (a new remote branch with that name). Not executed (no JVM run in this task). |
| Push including tags | `PushContextMenu.kt` | Same push plus JGit `setPushTags()` (every tag). |
| Force push | `PushContextMenu.kt` (`isDanger`, no dialog), setting "Force push with lease" (default **on**) | `setForce(true)`. With the setting on, a lease is added only when an upstream exists **and** its local `refs/remotes/<remote>/<branch>` exists; its expected id is that local ref. Otherwise (setting off, no upstream, tracking ref missing) it is a raw force. Rejections are concatenated; "old object id in remote has changed" adds "Force push can't be completed without fetching first the remote changes". |
| Detached HEAD | `Menu.kt` | Push stays enabled; the refspec is then the commit id (outcome not checked here). The branch menu hides push/pull to a remote branch when `currentBranch.name == "HEAD"`. |
| Hooks, progress, cancel | `PushBranchGitAction` | JGit runs `pre-push` (output to stdout/stderr). Progress printed to stdout only; cancel through `isCancelled() = !isActive` of the coroutine (processing screen). No lock beyond the foreground-task overlay (`InMemoryRepositoryStateRepository.runOperation`). |
| Refresh | `UseCaseExecutor.executeTask` | Pull refreshes everything, push refreshes log, remotes and branches, **only on success** (`refreshEvenIfFailed = false`): a failed pull that fetched leaves stale views. |
| Credentials | `HandleTransportGitAction.kt` and `credentials/*` | As audited in GM-91 section 1: JGit transports, helpers run by the app, in-app dialogs, in-memory cache. |
| LFS | `useBuiltinLfs` in `PullBranchGitAction.kt` | Writes `filter.lfs.useJGitBuiltin=true` to the repository config around the pull, then restores it. |
| Unused | `IPullFromSpecificBranchGitAction`, `IPushToSpecificBranchGitAction` | Interfaces without implementation. |

## 2. What Rust already has (reuse)

| Need | Existing code | Use in US5.5 |
| --- | --- | --- |
| Spawn Git: no console, no prompt, no stdin, `--` before names | `git_command()`, `git_in()` (`lib.rs`) | All calls. |
| Fetch one remote safely, report ref changes | `fetch::fetch_one` (refspecs checked and passed with `--refmap=`, `--no-tags`, `--no-recurse-submodules`, `--upload-pack=git-upload-pack`, `--atomic`, allow-list, stall limit, cancel, before/after `snapshot`/`diff`) | The pull's fetch step, unchanged. |
| One network operation at a time, cancel by id | `fetch::Fetches` (`start`, `cancel`, `is_running`), `cancel_fetch`, `no_fetch_running` | Same slot for pull and push (section 8). |
| Cancel a process tree, stall timeout | `Collect { stop: Stop::WhenSet }`, `kill_process_tree`, own process group on Unix, `GIT_HTTP_LOW_SPEED_*`, `GIT_CLONE_STALL_TIMEOUT` | Push and the pull's fetch. |
| Branch snapshot and preconditions | `branches::read`/`checked` (token = HEAD + status + bytes of changed and untracked files; refuses merge, cherry-pick, revert, rebase, am, sequencer, bisect, unresolved conflicts, unverifiable tree), `Head` (`Attached`, `Detached`, `Unborn`), `Upstream` (`gone`, `ahead`/`behind` from `%(upstream:track)`, `None` when unknown), `UpstreamConfig`, `find(.., expected_id)` | Pull and push preconditions; `ahead`/`behind` are **local** values (last fetch), shown as such. |
| Remote snapshot | `remotes::read`/`checked` (token over `remote.*`, `branch.*`, `url.*`, `fetch.prune`, `refs/remotes/*`), `find`, `Remote.fetch_blocked`, collisions, scopes | Remote and push URL preconditions. |
| URL rules | `check_fetch_url` (`fetch.rs`), `validate_clone_source`, `CLONE_PROTOCOLS` | The same checks for the push destination (`check_fetch_url` as is; merging the two parsers stays the GM-95 Ponytail deferral). |
| Secrets | `remotes::redact`, `redact_text`, `secrets` (stored URLs, rewrites, `url.<base>` settings), `redact_url_credentials`, `network_error` (auth mapping) | Every push/pull message, including Git's `To <url>` porcelain line and `remote:` lines. |
| Exact state after Git ran | `branches::switch`/`undo`/`read_after` pattern: read HEAD and refs again, report what was reached, never claim a rollback | Pull's local step, push's after-read. |
| Upstream setting | `branches::set_upstream` / `upstream_changed` (US5.3) | Opt-in upstream after a push. |
| Fixtures | `TempDir`, `TempRepo`, `git_without_credential_helpers`, `local_server(None | Some(response))`, `branches_tests::everything`, `fetch_tests` bare remotes (`advance`, `kept`) | Bare + two clones, 401, stall, cancel. |
| UI | `BranchDialog` (Cancel focused, Escape, busy, `role="alert"`, reload when stale), `createRequestGuard`, `remotes.ts` `runFetch` (listener before the call), deferred refresh after a running action (GM-95) | Pull/push dialogs (GM-99). |

Missing: no pull, no push, no `git merge`, no read of the push destination (`git remote get-url --push --all` after
`pushInsteadOf`), no outgoing/lost commit list, no push result parsing. No new infrastructure is needed beyond these.

## 3. Measured Git behaviour (probes)

| # | Fact | Consequence |
| --- | --- | --- |
| 1, 2 | `git pull --ff-only` with `pull.rebase=true` or `branch.main.rebase=true` on diverged branches refuses (exit 128, HEAD unchanged) on 2.39, 2.43, 2.51. | `--ff-only` wins over rebase settings today. |
| 3 | `pull.ff=false` + `git pull --ff-only` fast-forwards. | Same. |
| 4 | The fetch inside `git pull` uses the configured refspecs (moved a local branch through `+refs/heads/main:refs/heads/victim`), auto-follows tags (created `t1`) and writes `FETCH_HEAD`. | Approach 1 bypasses every GM-93 protection. |
| 5 | `pull.autostash=true` + `git pull --ff-only`, unstaged change to a file the upstream changes: **2.51** stashes, fast-forwards and leaves a conflict (`UU f.txt`, stash kept, exit 0); **2.39 and 2.43** refuse (`would be overwritten`, exit 1). | Approach 1 depends on Git version and user settings. |
| 6 | Fetch with the GM-93 options, then `git merge --ff-only --no-autostash --no-overwrite-ignore --no-verify-signatures --no-edit --quiet <id>`: HEAD and the branch move to `<id>`; reflog `merge <id>: Fast-forward`; **`ORIG_HEAD` = old HEAD**; worktree and index updated; nothing else changed. | Approach 2 works; ORIG_HEAD is a reported side effect. |
| 7 | Ahead only: merge of the upstream id: exit 0, "Already up to date", nothing written. | Detect before (`merge-base --is-ancestor`), report "nothing to pull". |
| 8 | Diverged: `fatal: Not possible to fast-forward, aborting.` exit 128, everything byte-identical. | Diverged = refusal, directed to US5.2. |
| 9 | The upstream moved and was fetched again after the id was captured: merge of the captured id stops at that id. | The fast-forward targets the exact id validated, never a moving ref. |
| 10 | `merge.ff=false`, `branch.main.mergeOptions=--no-ff`, `merge.autostash=true`, `merge.verifySignatures=true`, `pull.rebase=true`: plain `git merge --ff-only` fails on `merge.verifySignatures` (`does not have a GPG signature`); with GitMiro's options it fast-forwards. | The command-line options above override them all. |
| 11 | Unstaged change to a file the upstream changes, `merge.autostash=true`: with `--no-autostash` refused, nothing changed; without it Git stashes, moves HEAD and leaves a conflict + a stash. | `--no-autostash` is required. |
| 12, 13 | Unstaged or staged change to a file the upstream does not touch: Git fast-forwards and keeps it. | Git alone would allow it; the contract refuses it anyway (decision D2). |
| 14 | Untracked file the upstream adds: refused (`untracked working tree files would be overwritten`), nothing changed; an unrelated untracked file is kept. | Git protects untracked files. |
| 15 | Ignored file the upstream adds: plain merge **overwrites it silently**; `--no-overwrite-ignore` refuses. | `--no-overwrite-ignore` is required. |
| 16 | A fast-forward merge runs `post-merge` once and `reference-transaction` (7 calls on 2.51, 4 on 2.43/2.39); not `post-checkout`. | Hooks run (trust boundary, section 9). |
| 17 | Detached HEAD: merge moves the detached HEAD, not `main`. | Refused by contract. |
| 18 | Unborn branch with a fetched upstream: merge "fast-forwards" onto it (exit 0). | Refused by contract (decision D3). |
| 20 | `git push <remote> <id>:refs/heads/main` ignores `remote.origin.push`, `push.default=matching`, `remote.pushDefault`, `branch.main.pushRemote`; a plain `git push` with the same config went to the **other** remote. | Always name the remote and one refspec. |
| 21 | `push.followTags=true` pushes the annotated tag of the pushed commit, even with an explicit refspec; `--no-follow-tags` stops it. | `--no-follow-tags` always. |
| 22 | `remote.origin.mirror=true` + refspec: `fatal: --mirror can't be combined with refspecs`, nothing pushed. | Refuse such a remote with a clear reason before running Git. |
| 23 | Two `url` values (no `pushurl`): the push goes to **both** repositories (two `To` blocks). Two `pushurl` values: to both of them, not to `url`. `git remote get-url --push --all` lists the real destinations. | A push to several destinations is refused (decision D5). |
| 24 | `url.<x>.pushInsteadOf` sends the push to `<x>` (only `get-url --push` shows it); it does not rewrite an explicit `pushurl`; `insteadOf` alone also rewrites the push URL. | Show and check `get-url --push --all`, not the stored URLs. |
| 25 | `remote.origin.receivepack` set to a shell command runs it; `--receive-pack=git-receive-pack` overrides it. | `--receive-pack=git-receive-pack` always. |
| 26 | `ext::` push URL with the allow-list: `fatal: transport 'ext' not allowed`, no command ran. | Same allow-list as fetch. |
| 27 | `push.autoSetupRemote=true` with an explicit refspec sets no upstream; `-u` with an **id** as source sets nothing, silently; `-u refs/heads/feat:refs/heads/feat` sets it. | Upstream set by GitMiro after the push, only when asked. |
| 28 | `git push origin <id>:refs/heads/main` after the local branch moved pushes `<id>`, and Git updates `refs/remotes/origin/main` to `<id>`. Porcelain: `To <url>`, `<flag>\t<src>:<dst>\t<summary>`, `Done`. | The exact id is what is sent; the porcelain line is the server's verdict. |
| 29 | Non-fast-forward: `!\t...\t[rejected] (fetch first)` (or `(non-fast-forward)`), exit 1; remote and tracking ref unchanged. | Confirmed refusal. |
| 30 | `--force-with-lease=refs/heads/main:<expected>` with the remote at `<expected>`: `+ ... (forced update)`, exit 0. | Force-with-lease works with an explicit id. |
| 31 | The other clone pushed after `<expected>` was read: `[rejected] (stale info)`; still refused after a fetch moved the tracking ref (the lease keeps the id passed). `--force-with-lease` **without** a value after that fetch overwrote the other user's commit. | Always an explicit id, never the bare option. |
| 32 | Lease on a branch the other clone deleted: `[rejected] (stale info)`, nothing created. | A vanished branch is refused, not recreated. |
| 33 | `--force-with-lease=refs/heads/new:` (empty): creates an absent branch, refuses (`stale info`) when it exists. | "Must not exist" lease for a new branch. |
| 34 | Lease = id shown, remote moved to a commit our id contains: with the lease `stale info`; without it the push succeeds. | A normal push with the lease is a compare-and-swap (decision D6). |
| 35 | Server `pre-receive` refusal: `remote: main is protected`, `!\t...\t[remote rejected] (pre-receive hook declined)`, exit 1, tracking ref unchanged. | Confirmed refusal; `remote:` lines redacted and shown. |
| 36 | Server `receive.denyNonFastForwards=true` with a valid lease: `[remote rejected] (non-fast-forward)`. | Server protections stay in force. |
| 37 | `pre-push` runs with `origin <url>` and stdin `<local ref> <local id> <remote ref> <remote id>` (local ref field = the id given); exit 1 blocks the push, remote unchanged. | Hooks run (as Kotlin); a hook refusal is a client refusal. |
| 38 | HTTP 401 on 127.0.0.1: `could not read Username ... terminal prompts disabled` (URL with `?token=` and `#`), `Authentication failed for 'http://127.0.0.1:<port>/r.git/'` (user-info URL); the secret appears in no line. | `network_error` mapping; redaction stays mandatory (`To <url>` line, rewrites). |
| 39 | Client stopped 1 s into a push while a server hook sleeps 3 s. **pre-receive**: Windows (2.51), remote never updated (client-only or tree kill); WSL 2.43 and 2.39 with only the client killed, the remote **was updated 4 s later**; tree kill (same machine) not updated. **post-receive**: the remote was already updated in every case, the local tracking ref was not. | After a cancel, the remote state is **unknown**: it may change after the client stopped. |
| 40 | `push.recurseSubmodules=check` with an unpushed submodule commit refuses the push; `--recurse-submodules=no` pushes. | `--recurse-submodules=no` always. |
| 41 | `push.gpgSign=true` against a server without push certificates: `the receiving end does not support --signed push`; `--no-signed` pushes. | `--no-signed` always (signed pushes not supported). |
| - | `git push ... -- -x <id>:refs/heads/main` and `git ls-remote --upload-pack=git-upload-pack --refs -- <url> refs/heads/main` work (manual check on 2.51, not in the script). | Names after `--`, read-only check of the remote possible. |

## 4. Parity matrix

Categories: **R** reproduce, **S** deliberate safety difference, **52** deferred to US5.2 (merge/rebase integration),
**56** deferred to US5.6 (tags), **N** not ported.

| Kotlin behaviour | US5.5 contract | Cat. |
| --- | --- | --- |
| Toolbar Pull of the current branch from its upstream | Pull = fetch of the upstream's remote (GM-93 engine) then fast-forward only to the exact fetched id, after a confirmation | R + S |
| Pull merge (default) / rebase (setting), "Pull with merge/rebase" menu | Not offered; a diverged branch is refused with "integrate with merge or rebase (US5.2)" | 52 |
| Auto-stash before a merge pull (default on), snapshot incl. untracked | No stash of any kind; staged or unstaged changes refuse the pull (D2) | S (auto-stash out of scope of the Story) |
| Pull from any remote branch into the current one | Not offered (it is a merge of a non-upstream branch) | 52 |
| Conflicts after pull | Cannot happen (fast-forward only) | 52 |
| Pull without upstream / detached HEAD: JGit exception | Refused before anything runs, with the action that fixes it (set an upstream, US5.3; switch to a branch) | R (clearer) |
| Push current branch to its upstream, no confirmation | Push with confirmation: local branch and id, remote, masked push URL, destination, exact refspec, outgoing commits | R + S |
| Push without upstream: same name to `origin`, upstream set automatically | "Publish": remote chosen explicitly (no implicit `origin`), destination name shown (default same name), upstream only if the opt-in box is checked | S |
| Push "x" to "origin/y" (destination bug by reading) | Destination chosen in the push dialog (default: upstream branch, else same name), validated `refs/heads/<name>` | R (fixed) |
| Push including tags | Not offered; `--no-follow-tags` always | 56 |
| Force push: lease from the local tracking ref, raw force when no upstream, no tracking ref or setting off | Separate "Force push with lease" action, explicit id shown to the user, refused when no reliable id; never raw force, never `+`, no setting | S |
| Force push without a dialog (danger style only) | Reinforced confirmation listing the remote commits that will be lost | S |
| Rejection messages concatenated | One outcome per push (pushed, up to date, rejected with Git's reason, failed, cancelled, unknown) | R (better) |
| `pre-push` hook runs | `pre-push` runs (Git) | R |
| Progress printed to stdout, coroutine cancel | Busy state with Cancel; cancel stops the Git process tree; honest "remote state unknown" with a read-only check | S |
| Refresh only on success | Refresh after every outcome (a refused pull may have fetched) | S |
| JGit credentials, in-app dialogs, cache | Git's helpers and SSH; no GitMiro credential UI (as US5.4) | S |
| `filter.lfs.useJGitBuiltin` toggled in config | Nothing written to config; Git LFS behaves as the user installed it | N |
| Ctrl+U pull, Ctrl+P push | Proposed: shortcuts open the confirmation dialogs (D9) | R (open) |
| Disabled without remotes | Same; also disabled with a reason for detached, unborn, no upstream, blocked remote | R |

## 5. Pull contract (fast-forward only)

### 5.1 Approach

| | 1. `git pull --ff-only` with options | 2. GM-93 fetch, then `git merge --ff-only <exact id>` |
| --- | --- | --- |
| What is fetched | Configured refspecs: can move local branches (probe 4), tags auto-followed (probe 4); every other GM-93 protection would have to be re-added as a pull option (not measured) | GM-93's checked refspecs with `--refmap=`, `--no-tags`, `--no-recurse-submodules`, `--upload-pack`, allow-list, atomic, before/after diff |
| Target | Whatever `FETCH_HEAD` says at that moment | The id read after the fetch, checked with `merge-base --is-ancestor`, passed literally |
| Settings | `pull.*`, `branch.<b>.rebase`, `pull.autostash` differ across versions (probe 5) | Overridden on the command line (probes 10, 11, 15) |
| Reporting | One Git exit code for two phases | Fetch result (GM-93 `RemoteFetch`) and local result reported separately |
| Code | Less | Reuses `fetch_one`; adds one merge call and checks |

**Chosen: approach 2.** Approach 1 would need its own refspec, tag, submodule and settings defences that GM-93
already has, and still merges a ref Git picks.

### 5.2 Steps

1. **Check** (mutation lock, then released): branches token and remotes token as shown; HEAD `Attached` on the
   requested `refname` at `expected_id`; no operation in progress, no conflict (`branches::checked`); no staged or
   unstaged change (D2; untracked files allowed); upstream configured, `branch.<b>.remote` names an existing remote
   (not `.`, not a URL), `branch.<b>.merge` maps to a ref `%(upstream)` resolves under `refs/remotes/<remote>/`
   (refused otherwise: "upstream is a local branch / not fetched by this remote's refspecs"); the remote is fetchable
   (`fetch_blocked` is `None`). Unborn and detached HEAD refused (D3).
2. **Fetch** (network slot, no mutation lock): `fetch::fetch_one` for that remote, unchanged. Cancelled, failed,
   refused or timed out: stop here, report the fetch result (what it changed under `refs/remotes/<remote>/`), local
   branch untouched.
3. **Decide**: read the upstream ref again. Gone (pruned or missing): refused. `O` = its id.
   `merge-base --is-ancestor HEAD O`: no -> diverged, refused with ahead/behind counts now (`rev-list --count`),
   "integrate with merge or rebase (US5.2)"; `HEAD == O` -> up to date, nothing written.
4. **Fast-forward** (mutation lock): branches token again (a stage, commit, checkout or file change since step 1
   refuses: "fetched, not fast-forwarded: the repository changed"), HEAD still `refname@expected_id`, then
   `git -c submodule.recurse=false merge --ff-only --no-autostash --no-overwrite-ignore --no-verify-signatures --no-edit
   --quiet <O>` with `LC_ALL=C`. Not cancellable (local, like `switch`); timeout as commit (`GIT_COMMIT_TIMEOUT`,
   since `post-merge` hooks run).
5. **Read after** (as `branches::switch`): HEAD attached on `refname` at `O` -> fast-forwarded (`old_id`, `new_id`,
   commit count, `ORIG_HEAD` written); anything else -> exact state reached, never a claimed rollback.

`submodule.recurse=false`: not measured here (no submodule fixture for merge); it stops a configured recursion from
updating submodule worktrees during the fast-forward. To cover in GM-97 tests.

### 5.3 Cases

| Case | Result |
| --- | --- |
| Up to date (`HEAD == O`) or only ahead | "Nothing to pull" (fetch result still reported) |
| Behind | Fast-forward to `O` |
| Diverged | Refused, nothing local written; fetch kept (tracking ref moved, reported) |
| Upstream absent, gone after the fetch, changed in config since shown | Refused before or after the fetch; config change -> stale token |
| Remote URL changed since shown | Remotes token stale -> refused before fetch (`fetch_one` also refuses changed settings) |
| Detached HEAD, unborn branch | Refused (D3) |
| Staged / unstaged change | Refused (D2) |
| Untracked file colliding with incoming path | Git refuses (probe 14); nothing changed |
| Ignored file colliding | Refused through `--no-overwrite-ignore` (probe 15) |
| Merge, rebase, cherry-pick, revert, am, bisect in progress; conflicts | Refused (`branches::checked`) |
| Upstream moved again during or after the fetch | `O` is the id read once; the merge never goes past it (probe 9) |
| Local branch or worktree changed between check and fast-forward | Token re-checked under the lock; a change by an external program in the last instant is caught by Git (`--ff-only`, overwrite checks) and by the after-read |
| Other branches and refs | Not touched by the merge; the fetch writes only the remote's namespace (GM-93); other ref changes reported as `other_changes` |

Messages never say "nothing changed" after step 2 ran: "Fetched origin (N refs updated); main was not
fast-forwarded: <reason>".

## 6. Push contract (normal push and publication)

### 6.1 Request

The page sends what the user confirmed: `refname` (`refs/heads/<b>`) and `local_id`; `remote`; `destination`
(`refs/heads/<name>`, one ref, no wildcard, no `+`, no empty source, validated with `git check-ref-format`);
`expected_remote_id` (the id of `refs/remotes/<remote>/<name>` shown, or `null` = "branch absent as far as we know");
`set_upstream` (bool, default false); the branches and remotes tokens.

### 6.2 Checks (mutation lock, then released)

- Tokens as shown; `refname` still at `local_id` (US5.3 `find`): a branch that moved since confirmation is refused
  ("review the new commits"), so the confirmed id and the branch agree; the push itself then uses the id (probe 28),
  so a commit made during the transfer does not change what is sent.
- The remote is listed, not colliding, defined in readable config; `remote.<r>.mirror` not true (probe 22).
- Destinations = `git remote get-url --push --all -- <r>` (after `pushInsteadOf`/`insteadOf`, probe 24): exactly
  one, accepted by `check_fetch_url` (allow-list, no option-like host, no remote helper). Several -> refused with the
  list, redacted (D5).
- `expected_remote_id` equals the tracking ref read now (else stale). Normal push: `expected_remote_id` is `null`
  or an ancestor of `local_id` (`merge-base --is-ancestor`), else refused "the remote branch has commits you do not
  have: fetch and integrate (US5.2), or use Force push with lease".
- Up to date (`expected == local_id`): nothing to push (no network).

### 6.3 Command

```
git push --porcelain --no-follow-tags --no-signed --recurse-submodules=no --receive-pack=git-receive-pack
         --force-with-lease=<destination>:<expected_remote_id or empty>
         -- <remote> <local_id>:<destination>
env LC_ALL=C, GIT_ALLOW_PROTOCOL=https:http:ssh:file, GIT_HTTP_LOW_SPEED_LIMIT=1, GIT_HTTP_LOW_SPEED_TIME=<stall>,
    own process group (Unix), Stop::WhenSet(cancel)
```

The lease on a normal push makes it a compare-and-swap (probe 34): it lands only if the remote still holds what the
user saw, and since `expected` is an ancestor of `local_id` it is a fast-forward. A new branch uses the empty lease
(probe 33): an existing branch nobody fetched is refused, not overwritten. Alternative without lease in D6.

### 6.4 Settings neutralized or refused

| Setting | Effect without care | Handling (probe) |
| --- | --- | --- |
| `push.default`, `remote.<r>.push`, `remote.pushDefault`, `branch.<b>.pushRemote` | Choose remote and refs | Ignored: remote and refspec always explicit (20) |
| `push.followTags` | Pushes annotated tags | `--no-follow-tags` (21) |
| `remote.<r>.mirror` | Mirror push | Refused before Git (22) |
| several `url` / `pushurl` | Push to each | Refused unless exactly one destination (23) |
| `remote.<r>.pushurl`, `url.*.pushInsteadOf`, `url.*.insteadOf` | Other destination than shown | Destination read with `get-url --push --all`, shown, checked (24) |
| `remote.<r>.receivepack` | Runs a command | `--receive-pack=git-receive-pack` (25) |
| Remote helpers, `ext::`, other schemes | Run programs | `GIT_ALLOW_PROTOCOL` + `check_fetch_url` (26) |
| `push.autoSetupRemote` | Sets upstream | No effect with explicit refspec (27); upstream only by opt-in |
| `push.recurseSubmodules` | Pushes or blocks on submodules | `--recurse-submodules=no` (40) |
| `push.gpgSign` | Signs or fails | `--no-signed` (41) |
| `push.negotiate` | Runs a fetch negotiation on push | `-c push.negotiate=false` proposed (exists in `git-config` docs; not measured) |
| `core.sshCommand`, `credential.helper`, `http.*`, hooks | Run programs | Not neutralized: trust boundary of GM-91 8.7 (section 9) |

No tag push, no deletion (`:<dst>` impossible: source is always an id), no implicit push, no `--all`/`--mirror`/
`--tags`, never `--force` or `+`.

### 6.5 Upstream (opt-in)

After a successful push only, and only when `set_upstream` is true: the US5.3 upstream setting step (`git branch
--set-upstream-to=<remote>/<name> -- <b>`, which needs the tracking ref Git just updated, probe 28) under the mutation
lock, with its own result ("pushed; upstream set" / "pushed; upstream not set: <reason>"). `-u` on the push is not used
(probe 27: silently ignored with an id source).

### 6.6 Result

Parsed from the porcelain line of `<local_id>:<destination>`: ` ` fast-forward, `*` new branch, `+` forced (lease
action only), `=` up to date -> **pushed**/**up_to_date** (confirmed); `!` with `[rejected] (non-fast-forward |
fetch first | stale info | ...)` or `[remote rejected] (<server reason>)` -> **rejected** (confirmed, remote unchanged
for that ref), with the `remote:` lines (redacted). No porcelain line for the ref (auth, network, transport refused,
hook `pre-push` refusal, timeout) -> **failed**: a `pre-push` refusal or an error before connection means nothing was
sent; otherwise the remote state is reported **unknown** unless verified (8.3). Then: tracking ref and local refs read
again and reported (`tracking_change`).

## 7. Force-with-lease contract

- Separate action ("Force push with lease..."), danger style, never offered as the automatic follow-up of a refused
  push, never chosen by GitMiro.
- Same request and checks as 6.2, except: `expected_remote_id` must be a real id (the tracking ref the user saw, not
  `null`) and must **not** be an ancestor of `local_id` (else it is a normal push).
- Provenance and freshness: the id is the local `refs/remotes/<remote>/<name>` shown in the dialog, from the last
  fetch. It is passed literally, so a fetch in between (manual or by a pull) cannot widen the lease (probe 31); the
  server refuses when the branch moved or was deleted (probes 31, 32). GitMiro never claims this id is the server's
  current state; the dialog says "as of the last fetch" and offers "Fetch first".
- Refused by default when no reliable id exists: no tracking ref, upstream `gone`, tracking ref outside the remote's
  namespace, remote's refspecs not mapping the destination, `expected_remote_id` stale.
- What the user sees: local branch and id, remote, masked destination URL, destination, refspec
  `+`-free with the lease (`--force-with-lease=refs/heads/x:<id>` and `<id>:refs/heads/x`), and the **commits that
  will no longer be on the remote branch** (`rev-list <local_id>..<expected>`, count + first 50 subjects; they stay
  in other clones and in the reflogs of whoever had them). Confirmation reinforced (D7).
- Server protections are respected and reported as refusals (probes 35, 36). A rejected lease is final for that
  attempt: "the remote branch changed since you fetched; fetch and review" (no retry, no raw force).

## 8. Concurrency and cancellation

### 8.1 Locks

| Operation | Mutation lock | Network slot (`Fetches`) | Coexists with |
| --- | --- | --- | --- |
| Fetch (GM-93) | Check only | Held | Stage, commit, branch actions |
| Pull | Check (step 1) and fast-forward (step 4) | Held from fetch to end | Stage/commit/checkout allowed during the fetch, but they make step 4 refuse (token) |
| Push | Check (6.2) and opt-in upstream step | Held during Git | Stage, commit, checkout, branch create; branch rename/delete of the pushed branch only affects the opt-in upstream step |
| Remote add/edit/remove | Held | Refused while the slot is held (`no_fetch_running`) | - |
| Second fetch, pull or push | - | Refused: one network operation at a time | - |

The slot is the existing `Fetches` (one slot, cancel by `operation_id`): pull and push take it, so a remote change can
never interleave. A repository switch while a pull or push runs: the operation finishes on its root, the page ignores
its result for the new repository (`createRequestGuard`) and refreshes when returning.

External programs (terminal, IDE) are not locked out: the tokens and the after-reads detect their changes; the push
lease protects the remote; `merge --ff-only` and its overwrite checks protect the worktree in the last instant.

### 8.2 Result states (pull and push)

| State | Meaning |
| --- | --- |
| `succeeded` | Confirmed by Git (porcelain line / HEAD read after) |
| `up_to_date` | Nothing to do (no network for push; after fetch for pull) |
| `refused` | Refused by GitMiro before Git ran, or by Git/server with a confirmed reason; nothing written for that ref |
| `failed` | Git failed; for a push without porcelain line, see `remote_state` |
| `not_started` | Cancelled before Git ran |
| `cancelled` | Stopped while Git ran (push: `remote_state = unknown`; pull: the fetch result says what it wrote) |
| `timed_out` | Stall limit reached (as GM-93) |

Push reports `remote_state`: `updated` / `unchanged` (confirmed by porcelain), `unknown` (cancel, timeout, transport
error after connection), `verified_updated` / `verified_unchanged` / `verified_other` after 8.3.

### 8.3 Checking the remote after an unknown outcome

Read-only, on the user's request from the result ("Check the remote"): `git ls-remote --upload-pack=git-upload-pack
--refs -- <the single push destination> <destination ref>` with the allow-list and stall limit. Compared with
`local_id` and `expected_remote_id`: "the remote has your commit" / "the remote is unchanged" / "the remote holds
another commit". It writes no ref (GM-93 fetch remains the way to update tracking refs). No rollback is claimed and
nothing is pushed again automatically. Probe 39 shows why: the remote can change after the client was stopped.

## 9. Network and authentication policy

As GM-91 sections 5.5 to 5.7 and 8.5 to 8.7, applied to push: Git's credential helpers (GCM on Windows) and SSH, no
GitMiro credential UI or cache; `GIT_TERMINAL_PROMPT=0`, no stdin; `network_error` mapping ("Authentication failed:
set up access with your Git credential manager or SSH key"); every message, the porcelain `To <url>` line and the
`remote:` lines through `remotes::redact_text` with the remote's `secrets` plus the push destinations; no logging.
Push is a write: a wrong destination publishes code, hence the single-destination rule, the masked URL in the
confirmation and the allow-list. Hooks (`pre-push`, `post-merge`, `reference-transaction`) and config-driven programs
run with the user's rights, as for commit and fetch (GM-91 8.7); no new isolation claimed. No background, automatic
or timed pull/push. No new Tauri capability: the existing `core:event:allow-listen/unlisten` cover a progress event.

## 10. Provisional IPC contracts (for GM-97, GM-98, GM-99)

Rust DTOs serialize snake_case; command arguments are camelCase from the page (Tauri default, as `operationId`).

```ts
// GM-97
type PullReport = {
  operation_id: string;
  refname: string;
  fetch: RemoteFetch | null;            // GM-93 type; null when refused before the fetch
  outcome: "fast_forwarded" | "up_to_date" | "refused" | "failed" | "not_started" | "cancelled" | "timed_out";
  old_id: string | null; new_id: string | null; upstream_id: string | null;
  ahead: number | null; behind: number | null;   // after the fetch, when known
  orig_head: string | null;             // ORIG_HEAD written by the fast-forward
  other_changes: RefChange[] | null;
  message: string | null;               // redacted
};
pull_branch(path, branchesToken, remotesToken, operationId, refname, expectedId) -> PullReport

// GM-98
type PushRequest = { refname: string; localId: string; remote: string; destination: string;
                     expectedRemoteId: string | null; setUpstream: boolean; force: boolean };
type PushReport = {
  operation_id: string; remote: string; destination_url: string /* redacted */; refspec: string; lease: string;
  outcome: "pushed" | "up_to_date" | "rejected" | "refused" | "failed" | "not_started" | "cancelled" | "timed_out";
  rejection: string | null;             // Git's reason: "fetch first", "stale info", "pre-receive hook declined"...
  remote_state: "updated" | "unchanged" | "unknown";
  tracking_change: RefChange | null;
  upstream: { set: boolean; message: string | null } | null;
  message: string | null;               // redacted, remote: lines included
};
push_branch(path, branchesToken, remotesToken, operationId, request: PushRequest) -> PushReport
check_remote_branch(path, remotesToken, remote, destination) -> { id: string | null } // 8.3, read-only

// Reads for the dialogs (no network)
type SyncPreview = {
  local_id: string; upstream: string | null; expected_remote_id: string | null;
  destination_urls: string[];           // redacted, after pushInsteadOf; push allowed only with exactly one
  push_blocked: string | null; pull_blocked: string | null;
  incoming: CommitLine[]; incoming_count: number;   // tracking..local, from the last fetch
  outgoing: CommitLine[]; outgoing_count: number;
  lost_on_force: CommitLine[]; lost_on_force_count: number;
};
sync_preview(path, branchesToken, remotesToken, refname, remote, destination) -> SyncPreview
// cancel: the existing cancel_fetch(operationId) (one network slot); progress: the existing fetch-progress event for
// the pull's fetch; push shows an indeterminate busy state (Git's percentages are not parsed, as GM-91 5.9).
```

`branches.ts`/`remotes.ts` types stay as they are; `Remote` gains `push_destinations` and `push_blocked` if the
preview is not enough (decided in GM-98).

## 11. UX needs (GM-99, not implemented here)

Toolbar Pull and Push for the current branch, and in the branch panel for the current branch only (other branches:
not in US5.5). Each opens a dialog following `BranchDialog` (Cancel focused first, Escape closes, busy with Cancel
while Git runs, `role="alert"` errors, "reload" when a token is stale):

- **Pull**: branch, upstream, remote with masked URL, incoming commits as of the last fetch (with that caveat),
  "GitMiro fetches <remote> first, then fast-forwards only"; result: fetch changes + fast-forward or refusal reason.
- **Push / Publish**: local branch and short id, remote (choice when no upstream; no implicit `origin`), masked
  destination URL, destination branch (editable for a new branch, default same name), exact refspec text, new or
  existing, outgoing commits, "Set upstream" checkbox unchecked by default, ahead/behind labelled "as of last fetch".
- **Force push with lease**: separate menu entry with danger style; the commits that will leave the remote branch,
  the expected id, the reinforced confirmation (D7), the default button is Cancel.
- After every outcome: refresh history, branches, remotes and status, deferred while another action runs (GM-95
  pattern). Disabled states with their reason: no remote, detached, unborn, no upstream, upstream gone, remote
  blocked, several push destinations, operation running.

## 12. Test strategy

Fixtures (Rust, `#[cfg(test)]`): one bare remote and two clones built with `TempRepo` and `git_without_credential_helpers`
(GM-93 `fetch_tests` pattern), `local_server(Some("401"))` for auth, `local_server(None)` for stall/cancel, server
hooks written into the bare repository (`pre-receive` refusal, `pre-receive`/`post-receive` sleep for cancel),
`receive.denyNonFastForwards`, a second and third bare for multiple push URLs, `branches_tests::everything` before/after.
SHA-256 repositories for the id-handling paths (lease, porcelain parsing). No Internet, no user repository.

| Task | Scenarios | Oracle |
| --- | --- | --- |
| GM-97 pull | behind, up to date, ahead, diverged; upstream missing, gone after fetch, local (`.`), unmapped; detached, unborn; staged, unstaged, untracked colliding and not, ignored colliding; merge/rebase in progress, conflicts; settings of probes 1-5, 10, 11, 15 set in the fixture; upstream moved after capture; token stale between fetch and fast-forward; fetch failed/cancelled (local untouched); `post-merge` hook failing; `submodule.recurse=true` | everything snapshot, HEAD/branch = exact id, ORIG_HEAD reported, fetch changes reported, no stash, other refs unchanged |
| GM-98 push | fast-forward, new branch, up to date, non-FF refused, CAS stale (probe 34), lease ok/stale/deleted/absent-id refused, local branch moved after confirmation (refused) and during the push (id sent), settings of probes 20-27, 40, 41, mirror refused, several destinations refused, `pushInsteadOf` shown, `ext::` refused, `pre-push` refusal, `pre-receive` refusal, `denyNonFastForwards`, 401 without secret in any string, stall timeout, cancel during `pre-receive` and `post-receive` (`remote_state` unknown, then 8.3 check), opt-in upstream set / not set, tags never pushed | bare repository refs before/after, tracking ref, local refs/config unchanged except the opt-in upstream, porcelain outcome |
| GM-99 UI | node tests for pure helpers (labels, outcome texts, disabled reasons); Windows release app over CDP with bare repositories: pull ok/refused, push, publish with and without upstream, force-with-lease confirm/cancel, cancel a hanging push, keyboard and focus | DOM text and focus, Git state after each step |
| GM-100 | `npm test`, `npm run build`, `cargo fmt --check`, `cargo clippy -- -D warnings`, `cargo test` on Windows and WSL (and the Git 2.39 container if the owner agrees), Story E2E, one Code Review and one Ponytail Review, CI | as US5.4 |

## 13. Risks and limits

1. After a cancel, timeout or transport error the remote state can be unknown (probe 39); the result says so and
   offers a read-only check; GitMiro never claims a rollback.
2. The lease protects only the destination ref against concurrent pushes; server-side rules (protected branches,
   hooks) stay the server's, reported as refusals.
3. `ORIG_HEAD` and the reflog are written by the fast-forward (normal Git traces, reported).
4. Hooks and config-driven programs (`pre-push`, `post-merge`, `core.sshCommand`, credential helpers) run; same
   accepted trust boundary as commit and fetch.
5. External programs can change the repository between GitMiro's last check and Git's run; Git's own checks
   (`--ff-only`, overwrite protections, lease) cover the remaining window, and the after-reads report what happened.
6. SSH remotes not covered by automated tests (no SSH server in the fixtures), as in US5.4; check by hand in GM-100
   if an SSH remote is available.
7. `push.negotiate` and `submodule.recurse` overrides are proposed without a probe (section 6.4, 5.2); covered by
   GM-97/GM-98 tests.
8. Not executed in this task: the Kotlin app (behaviour from code reading only, including the "push to origin/y"
   destination bug), SSH, a real hosting service, macOS (the Linux container's Git 2.39.5 stands for Apple Git 2.39).

## 14. Owner decisions (validated on 13 December 2026)

The 40 probes on Git 2.51, 2.43 and 2.39.5 are accepted. Decisions:

| # | Decision | Owner's ruling |
| --- | --- | --- |
| D1 | Pull approach | **Validated**: GM-93 fetch, then `merge --ff-only` to the exact id |
| D2 | Local changes and pull | **Validated**: staged and unstaged changes refuse the pull; untracked files allowed only without collision (Git refuses colliding ones, probe 14); ignored files protected too (`--no-overwrite-ignore`, probe 15) |
| D3 | Unborn branch, detached HEAD, local upstream (`branch.<b>.remote=.`) | **Validated**: refused in US5.5 |
| D4 | Upstream id after the fetch differs from the id shown when the user confirmed | **Adjusted**: no fast-forward to the new id. GitMiro returns a new preview (new id, incoming commits) and asks for an explicit confirmation of that exact id; that confirmation fast-forwards without fetching again (no fetch/confirm loop). A confirmed id is never silently replaced |
| D5 | Remotes with several push destinations (several `url` or `pushurl`) | **Validated**: push refused, destinations listed |
| D6 | Normal push with the lease on the shown remote id (compare-and-swap) | **Validated only with a prior proof that the expected remote id is an ancestor of the source id**: a lease alone does not make a push a fast-forward. The expected remote id must come from the real push destination (not the fetch URL's tracking ref when they differ). When the ancestry cannot be proven, the push is refused |
| D7 | Force-with-lease confirmation | **Adjusted**: the user types the exact remote branch name; the commits that will no longer be reachable from that branch are listed; initial focus on Cancel |
| D8 | Local branch moved after the dialog opened | **Validated**: push refused (stale) |
| D9 | Keyboard shortcuts Ctrl+U / Ctrl+P | **Validated**: open the dialogs, never act directly |
| D10 | Upstream after publish | **Validated**: opt-in checkbox, unchecked; set after a confirmed push |
| D11 | Hooks | **Validated**: `pre-push`, `post-merge`, `reference-transaction` run; no `--no-verify` |
| D12 | Unknown remote state | **Validated**: read-only "Check the remote", no automatic re-push |
| D13 | Scope of the UI | **Validated**: current branch only |

Further rulings:

- **`merge.verifySignatures`** is never turned off silently: the fast-forward does not pass `--no-verify-signatures`
  (section 5.2 and probe 10 are superseded on this point). When the policy is on (config or
  `branch.<b>.mergeOptions`), Git checks the signature of the incoming tip and its refusal is reported as such.
- **`submodule.recurse=false`** is integrated only after a test proves its effect (GM-97).
- **`push.negotiate=false`**: its study moves to GM-98.
- **Cancellation** concerns the network phase. The local fast-forward is never stopped on a cancel request: GitMiro
  waits for Git's real result and the IPC contract shows that phase as not cancellable.

No blocker found. Nothing in this task changed product code, Git state outside throwaway directories, the Kotlin
repositories, Gitnuro, or `~/gm76`.
