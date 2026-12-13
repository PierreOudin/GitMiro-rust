# GM-91: remotes and fetch audit, network policy (T5.4.1)

Task GM-91 (US5.4 / GM-83). Audit only: no product code. It compares the Kotlin remotes and fetch code with what the
Rust backend already has, records Git CLI behaviour measured on throwaway repositories, and fixes the contracts that
T5.4.2 (remote CRUD), T5.4.3 (fetch and prune), T5.4.4 (UI) and T5.4.5 (validation) implement.

References, read only:

- Kotlin/JGit: `Isipharm/GitMiro:main@17ebdde538bb8d6be39b881e62b91949c72df804` (same SHA as the GM-86 audit).
- Rust: `PierreOudin/GitMiro-rust:main@70b72912d1f2f32f7be46abc5e1587f016eb2fdf` (US5.3 merged).
- Git probes: `docs/gm91/probe-git.sh` and `probe-git-2.sh`, run on Git 2.51.0.windows.1 and on Git 2.43.0 (WSL
  Ubuntu); outputs in `docs/gm91/probe-result-windows.txt` and `probe-result-wsl.txt`. Local bare repositories only,
  `GIT_CONFIG_GLOBAL` empty and `GIT_CONFIG_NOSYSTEM=1` (no credential manager), the only "network" address is
  `127.0.0.1:9` (nothing listens). Both versions behave the same; the outputs differ only in the version line, curl's
  wording, and exit codes 141 caused by `| head` in the script.

## 1. What Kotlin does

| Area | Kotlin/JGit source | Behaviour |
| --- | --- | --- |
| List | `data/git/remotes/GetRemotesGitAction.kt`, `data/mappers/RemoteConfigToRemoteMapper.kt`, `domain/usecases/GetRemotesUseCase.kt` | `remoteList()`; keeps the **first** URL and the first push URL only (push falls back to fetch). Remote branches grouped by `startsWith("refs/remotes/<name>")`, so a remote `a` also lists the branches of a remote `a-b` or `a/b`. Refspecs are not shown. |
| Add | `AddRemoteGitAction.kt`, `AddRemoteUseCase.kt` | Refuses only a blank URL. `remoteAdd` then two `remoteSetUrl` calls (fetch, push): the push URL is always written, even when it equals the fetch URL. Name and URL are not validated beyond JGit's `URIish`. |
| Edit | `UpdateRemoteGitAction.kt`, `UpdateRemoteUseCase.kt`, `ui/dialogs/AddEditRemoteDialog.kt` | Name field shown only for a new remote: no rename. `remoteSetUrl` replaces the URL list with one value, so a remote with several URLs silently loses the others. The dialog closes on Save even when the save fails (`// TODO This should be only dimissed if save worked`). |
| Delete | `DeleteRemoteGitAction.kt`, `DeleteRemoteInfoUseCase.kt`, `ui/context_menu/RemoteContextMenu.kt` | Context menu entry, **no confirmation**. `remoteRemove` (its result is not checked), then `branchDelete().setForce(true)` on every `refs/remotes/<name>*` ref. |
| Fetch | `remote_operations/FetchAllRemotesGitAction.kt`, `FetchAllBranchUseCase.kt`, `FetchRemotesUseCase.kt`, `ui/Menu.kt` | Toolbar "Fetch" fetches every remote; the remote menu "Fetch branches" fetches one. Each remote in turn with its **configured** refspecs and `setRemoveDeletedRefs(true)`: **every fetch prunes**, there is no way not to. Errors are collected per remote and reported together; after "Fetch" (all) the history, remotes and tags are refreshed even after a failure. |
| Prune | `GetBranchesToPruneUseCase.kt`, `ui/dialogs/PruneBranchesDialog.kt` | Toolbar "Prune" = fetch all (which prunes) then offer to force-delete the local branches whose upstream is gone (except `main`, `master`, `develop`, `dev`). Already refused for Rust in US5.3 (`docs/gm88-branches-backend.md`, "Gone branches"). |
| Progress, cancel | `FetchAllRemotesGitAction.kt`, `ProcessingScreen.kt` | The JGit `ProgressMonitor` is a no-op except `isCancelled() = !isActive`: no progress shown; the processing screen has a cancel callback that cancels the coroutine. A cancellation and a "Cancelled authentication" are not reported as errors. |
| Credentials | `remote_operations/HandleTransportGitAction.kt`, `credentials/HttpCredentialsProvider.kt`, `SshCredentialsProvider.kt`, `GSessionManager.kt` | JGit's own transports. HTTP: runs the configured helper (`manager`, `manager-core` via a located GCM, or `gh auth git-credential`) as a process, else an in-app dialog; credentials cached in memory. SSH: libssh session, password/passphrase dialog, cached in memory. `printError` logs the raw exception message of a failed fetch, which can hold a URL. |
| Background | `RepositoryOpenViewModel.kt` | No timer or automatic fetch found: fetch, fetch one and prune are only called from user actions. |

## 2. What Rust already has (reuse)

| Need | Existing code (`src-tauri/src/lib.rs` unless noted) |
| --- | --- |
| Spawn Git without console, prompts or stdin | `git_command()`: `GIT_TERMINAL_PROMPT=0`, `stdin` null, `CREATE_NO_WINDOW`, `core.fsmonitor=false`. |
| Open repository only | `AppState::open_root`, `in_open_repository(.., mutates, ..)` and the `mutation` mutex. |
| Network transport policy | `CLONE_PROTOCOLS` (`https`, `http`, `ssh`, `file`) enforced through `GIT_ALLOW_PROTOCOL`, `validate_clone_source` (no `<transport>::`, no leading `-`, no option-like user or host, no password in the URL, scp-like and absolute paths). |
| Secret redaction | `redact_url_credentials` (hides the user-info of every `scheme://` URL in a message). |
| Auth error mapping | `CLONE_AUTH_ERRORS` and the GCM `GCM_INTERACTIVE` / `credential.interactive` message in `run_clone`. |
| Cancel, stall, kill | `Collect { stop: Stop::WhenSet(&AtomicBool) }`, `kill_process_tree` (own process group on Unix, `taskkill /T` on Windows), `GIT_HTTP_LOW_SPEED_LIMIT/TIME` with `GIT_CLONE_STALL_TIMEOUT`, `cancel_clone`. |
| Branch and upstream view | `branches.rs`: `list` reads `refs/remotes`, symbolic `origin/HEAD`, `upstream.gone`, `branch.<name>.*` with `--show-scope` (`parse_branch_config`), and every branch mutation re-checks the remote-tracking ref's id. |
| Test fixtures | `TempDir`, `TempRepo`, `bare_source`, `git_without_credential_helpers` (clears `credential.helper`, `core.askPass`, `GIT_ASKPASS`, `SSH_ASKPASS`), `local_server(None)` (an HTTP server that never answers: cancel and stall tests) and `local_server(Some(response))` (401 and the like). `branches_tests.rs`: `everything()` snapshot of HEAD, refs, index, status. |
| UI patterns | `src/BranchActions.tsx` `BranchDialog` (Cancel focused first, Escape, busy, `role="alert"`, reload on stale), `src/branches.ts` `createRequestGuard`, the clone dialog's Cancel calling `cancel_clone`. |

Missing: no IPC reads or writes `remote.*`, no fetch, no fetch cancel, no remote list in the UI. Remote names, URLs
and refspecs are only visible today through `refs/remotes/*` in the history and branch panel.

## 3. Measured Git behaviour (probes)

| # | Fact (Git 2.43 and 2.51) | Consequence |
| --- | --- | --- |
| 1 | `fetch.prune=true` or `remote.<name>.prune=true` makes a plain `git fetch` prune; `--no-prune` overrides both. | Always pass `--prune` or `--no-prune` explicitly; never rely on defaults. |
| 2 | `git fetch` (with or without `--prune`, `--atomic`) leaves `refs/heads`, `refs/tags` (existing), the index and `status --porcelain=v2` byte-identical, local changes staged, unstaged and untracked included. | Fetch itself needs no worktree check; tests still snapshot everything. |
| 4b | A configured refspec `+refs/heads/main:refs/heads/victim` **moves the local branch `victim`** (only the reflog keeps the old id). Into the checked-out branch Git refuses (`refusing to fetch into branch`). | A repository's own config can make a fetch rewrite local branches: refspecs must be checked. |
| 4c | Refspecs given on the command line do **not** disable the configured ones (Git's opportunistic remote-tracking update still wrote `refs/heads/victim2`). | Checking the config then passing refspecs is not enough... |
| 4d | `--refmap=` (empty) plus explicit refspecs ignores `remote.<name>.fetch` entirely. | ...pass `--refmap=` with the refspecs GitMiro validated: a config change between the check and the fetch cannot redirect it. |
| 5 | `GIT_ALLOW_PROTOCOL=https:http:ssh:file` refuses `ext::` (no command run), `git://`, and an `url.<base>.insteadOf` rewriting an allowed URL to `ext::` (`git remote get-url` shows the rewritten URL). It also wins over `protocol.file.allow=never` in config. | Same allow-list as clone, enforced inside Git: covers redirects, `insteadOf` and remote helpers. |
| 15 | `remote.<name>.uploadpack` set to a shell command **runs it** on a fetch over a local path; `--upload-pack=git-upload-pack` overrides it. `remote.<name>.vcs = foo` is refused by the allow-list (`transport 'foo' not allowed`). | Always pass `--upload-pack=git-upload-pack`. |
| 6 | `git remote -v` and `get-url` print `https://user:s3cr3t@host` raw. Git 2.43/2.51 already strip the user-info in `unable to access '...'`; `-c transfer.credentialsInUrl=die` refuses such a URL. | Redact every URL Rust returns (IPC values and messages). |
| 7 | `git remote add` accepts `ok/name`, `été` and `-x`; refuses `with space`, `a..b`, `x.lock`, an existing name. A remote named `-x` breaks `git fetch -x` (read as an option) unless `git fetch -- -x`. A URL `-oProxyCommand=...` is stored, then refused by Git at fetch time (`strange pathname`, `strange hostname`). | Rust refuses names and URLs starting with `-`, and always puts `--` before names. |
| 8 | `git remote remove x` deletes `refs/remotes/x/*` **and** `branch.<b>.remote/merge` of the branches tracking `x`; local branches stay. | One Git command does Kotlin's two steps without force-deleting anything local. |
| 9 | `git remote rename` moves the refs, the default refspec and `branch.<b>.remote`. | Available if a rename is ever wanted; not in Kotlin (see 5.4). |
| 10 | `set-url --add` keeps several `remote.<name>.url`; `--push` writes `pushurl`; `get-url --all` / `--push --all` list them. | A remote can hold several URLs: edit must not drop them. |
| 11 | A missing remote repository fails that fetch (`exit 128`); `git fetch --all` returns 1 for the whole run. | Fetch remotes one by one to report each result. |
| 12 | `--no-prune-tags --atomic --no-recurse-submodules --no-write-fetch-head --porcelain` are accepted together. `--porcelain` needs Git 2.41 (not on macOS's Apple Git 2.39). | Report changes from a ref snapshot before/after, not `--porcelain`. |

## 4. Parity matrix

| Kotlin behaviour | Rust US5.4 contract | Parity |
| --- | --- | --- |
| List remotes: first URL, first push URL | Every `url` and `pushurl` value (redacted), the effective URL when `insteadOf` rewrites it, the fetch refspecs, the scope of the definition, the prune settings found | Superset |
| Remote branches by name prefix | Remote-tracking refs from `list_branches` matched on `refs/remotes/<name>/` (trailing slash) | Fixed |
| Add with any name and URL | Validated name and URL (section 5.1, 5.2); no fetch on add | Stricter |
| Push URL always written | `pushurl` written only when it differs from the URL | Deliberate difference (same effect) |
| Edit replaces all URLs | Refused for a remote with several URLs, several push URLs, or defined outside the repository's own config; refspecs never touched | Stricter |
| No rename | No rename | Same |
| Delete without confirmation, force-deletes refs, ignores the config result | Confirmation naming the refs and upstream settings that go; `git remote remove`; local branches never touched | Deliberate difference |
| Every fetch prunes | Prune only when asked for that fetch; `--no-prune` otherwise, whatever the config | Deliberate difference (story requirement) |
| Fetch with configured refspecs as they are | Refuses a remote whose refspecs write outside `refs/remotes/<name>/`; fetches with `--refmap=` and the checked refspecs | Deliberate difference |
| Fetch all: one by one, errors gathered | Fetch all: one by one, one result per remote (updated, pruned, failed, cancelled, not started) | Same, more detail |
| No progress, cancel through the coroutine | Progress per remote (`k of n`, current remote), Cancel stops the running Git process tree and the remaining remotes | Better |
| Prune button: fetch + force-delete gone local branches | Not ported (US5.3 decision): after a prune the branch panel shows gone upstreams; deleting one stays the US5.3 safe delete | Deliberate difference |
| JGit credentials (helpers run by the app, in-app dialogs, in-memory cache) | Git's own credential helpers and SSH; no GitMiro credential dialog, storage or cache | Deliberate difference (no new auth, story scope) |
| Logs the raw fetch error | No logging; every message redacted | Fixed |

## 5. Contracts

### 5.1 Remote names

Accepted when Git accepts it (`git remote add` runs the ref-name check) **and** it does not start with `-`, contains no
`/`, no control character, and is not already a remote. Refusing `/` departs from Git and Kotlin on purpose: a remote
`a` with the default refspec owns `refs/remotes/a/*`, so `refs/remotes/a/b/x` of a remote `a/b` lies in its namespace
and a prune of `a` would delete it. Existing remotes with such names are listed, and prune is refused for a remote
whose namespace overlaps another's (5.8). Names are always passed after `--`.

### 5.2 URLs (fetch and push)

The clone rules (`validate_clone_source`), shared: `https`, `http`, `ssh`, `file` URLs, scp-like `[user@]host:path`,
absolute local paths; refused: `<transport>::`, `git://`, any other scheme, a leading `-`, an option-like user or host,
control characters (newline injection into config), a password or token after `user:` in the URL ("Git asks your
credential manager for it"). Unlike Git, a relative local path is refused (it would resolve against the repository and
read as an address on another machine). The push URL is optional: absent or equal to the URL means no `pushurl`.

Existing remotes are shown whatever their URL; Git itself refuses to fetch a transport outside the allow-list (probe 5),
and Rust turns `transport 'x' not allowed` into "GitMiro fetches over HTTPS, HTTP, SSH or a local path only".

### 5.3 Refspecs

Read from `remote.<name>.fetch` (all values, in order). Displayed raw. A remote can be fetched only when every value
is a negative refspec (`^refs/...`) or `[+]<src>:refs/remotes/<name>/<dst>`; otherwise fetch is refused for it with the
offending value ("this refspec would write outside refs/remotes/<name>/; change it with Git"). No refspec at all is
refused too (nothing to update). GitMiro never writes refspecs: `git remote add` creates the default one, edit leaves
them as they are. Fetch passes `--refmap=` and the checked values on the command line (probe 4d).

### 5.4 Reading and changing remotes

- Read: `git config -z --show-scope --get-regexp ^remote\.` (one spawn, parsed like `parse_branch_config`), `git remote
  get-url --all <name>` only to show an `insteadOf` rewrite, the prune settings (`fetch.prune`, `remote.<name>.prune`,
  `fetch.pruneTags`) shown as information. A `token` covers the `remote.*` and `url.*` config and `refs/remotes/*`.
- Add: `git remote add -- <name> <url>` (no `-f`, no `--mirror`), then `git remote set-url --push -- <name> <pushurl>`
  if different. Under the mutation mutex, refused while a fetch runs.
- Edit: fetch URL and push URL only, `git remote set-url -- <name> <url>`, `--push`, or `git config --local --unset-all
  remote.<name>.pushurl` to make push follow fetch. Refused when the config no longer reads as the token, for several
  URLs or push URLs, or for a remote defined outside the local config (`git remote` edits only that file).
- Remove: confirmation that lists the remote-tracking refs (with ids) and the `branch.<b>.remote/merge` settings that go;
  `git remote remove -- <name>`; the success message keeps the removed ref ids (the commits stay in the object store
  until Git's gc expires them). Local branches, HEAD, index and working tree are compared before/after in tests.
- No rename (Kotlin has none; `git remote rename` behaviour is recorded in probe 9 if one is ever asked for).
- Each mutation: precondition re-read under the lock, one Git command, re-read after, exact state reported if Git
  stopped half-way (for example the remote added but its push URL not set).

### 5.5 Protocols and config-driven commands

Fetch runs with `GIT_ALLOW_PROTOCOL=https:http:ssh:file`, `--upload-pack=git-upload-pack`, `LC_ALL=C`,
`--no-recurse-submodules` (a submodule fetch contacts URLs the remotes panel does not show). Not hardened, as for the
existing commands (`git_command` threat model): repository-local `core.sshCommand`, `credential.helper`, `http.proxy`,
`http.sslVerify`, the `reference-transaction` hook. They run with the user's rights when a fetch runs in an untrusted
repository; the planned "trust this repository" follow-up would cover them with the hooks.

### 5.6 Credentials and SSH

Git's credential helpers (GCM on Windows) and SSH (keys, agent, `~/.ssh/config`) as configured; GitMiro shows, stores
and caches no credential and adds no sign-in. `GIT_TERMINAL_PROMPT=0` and no stdin: a missing credential or an unknown
host key fails instead of waiting on an invisible terminal. GCM may open its own window (`GCM_INTERACTIVE` is left as
the user set it; the clone message naming it is reused). Auth failures use the clone mapping (`CLONE_AUTH_ERRORS`,
`Host key verification failed`, `Permission denied (publickey)`): "set up access with your credential manager or SSH key".
Tests clear every helper (`git_without_credential_helpers`) so GCM never writes to the developer's `~/.gitconfig`.

### 5.7 Secret masking

Every URL leaving Rust (list values, effective URL, error and success messages, removed-remote summary) goes through
`redact_url_credentials` (`https://***@host/...`, user names included). Nothing is logged. Known limit: a token in a URL
query string (`?token=`) is not masked; such URLs are refused on add/edit only if they contain a password in user-info,
so the limit concerns remotes configured outside GitMiro. Tests search every returned string for the fixture secret.

### 5.8 Fetch one remote, fetch all, prune

- `fetch_remote(path, token, name, prune)` fetches one remote: `git fetch --atomic --refmap= --upload-pack=git-upload-pack
  --no-recurse-submodules --no-prune-tags (--prune | --no-prune) -- <name> <checked refspecs>`.
- Fetch all = the page calling it for each fetchable remote in order, showing `k of n`; a failed remote does not stop
  the next; Cancel stops the current one and the rest are reported "not fetched". One fetch at a time (a second is
  refused).
- Prune is a checkbox of the fetch action, off by default, not remembered, named "Prune: delete remote-tracking
  branches that no longer exist on the remote". It never deletes local branches or tags (`--no-prune-tags`). Refused for
  a remote whose `refs/remotes/<name>/` namespace contains or is contained in another remote's.
- The result is computed from `for-each-ref refs/remotes/<name>/ refs/tags/` read before and after: created, updated
  (old and new id), pruned (old id: what is needed to recreate one), new tags. It is computed for failures and
  cancellations too, so a message never claims "nothing changed" without having checked.
- No fetch in the background, on open, on focus or on a timer.

### 5.9 Progress, cancel, timeouts, partial errors

- Progress: per remote (`Fetching origin (2 of 3)`), as Kotlin had none. Git's percentage lines (`--progress` on
  stderr) are not parsed: they need a streaming reader and an event channel the backend does not have; add them only if
  per-remote progress proves too coarse on real repositories.
- Cancel: `cancel_fetch` sets an `AtomicBool` of its own (`Stop::WhenSet`), which kills the Git process tree (transport,
  `index-pack`, GCM). `--atomic` keeps the ref updates of the interrupted remote all-or-nothing; the before/after diff
  says what actually changed. Received objects may remain unreferenced (no data at risk).
- Timeouts: no overall limit, as for clone (a large fetch over a slow link takes what it takes, Cancel is always
  offered); an HTTP transfer stalled for `GIT_CLONE_STALL_TIMEOUT` fails (`GIT_HTTP_LOW_SPEED_*`); SSH connection
  timeouts are ssh's own.
- Errors: per remote, redacted, mapped (auth, transport not allowed, refspec refused, repository not found, cancelled);
  "partial" means some remotes failed while others were fetched, each listed.

### 5.10 Preservation and locking

Fetch does not take the index/commit `mutation` mutex (a long fetch must not block staging or committing): it only
writes `refs/remotes/<name>/*`, new tags, objects and `FETCH_HEAD`. A separate network lock serializes fetches and
makes remote add/edit/remove wait or refuse while one runs. Branch actions that use a remote-tracking ref already
refuse one that moved since it was shown (US5.3 `find` on id). Tests compare HEAD, `refs/heads`, existing tags, index,
`status --porcelain=v2 -z`, stash and file bytes before/after every fetch and remote change.

### 5.11 IPC contract (draft for T5.4.2/T5.4.3) and React needs

```ts
type Remote = {
  name: string;
  urls: string[];                 // redacted, config order; usually one
  pushUrls: string[];             // redacted; [] = push uses urls
  effectiveUrl: string | null;    // redacted, only when url.<base>.insteadOf rewrites urls[0]
  refspecs: string[];             // remote.<name>.fetch, raw
  scope: string;                  // local, global, system, worktree: only local is editable
  pruneConfigured: boolean;       // fetch.prune / remote.<name>.prune: shown, never applied
  fetchBlocked: string | null;    // why fetch is refused (refspec, no refspec, name)
  editBlocked: string | null;     // why edit/remove is refused (several URLs, not local)
};
type Remotes = { remotes: Remote[]; token: string };
type RefChange = { refname: string; oldId: string | null; newId: string | null };
type FetchResult = { remote: string; changes: RefChange[]; error: string | null; cancelled: boolean };

list_remotes(path) -> Remotes
add_remote(path, token, name, url, pushUrl: string | null) -> Remotes
update_remote(path, token, name, url, pushUrl: string | null) -> Remotes
remove_remote(path, token, name) -> string            // summary with the removed ref ids
fetch_remote(path, token, name, prune: boolean) -> FetchResult
cancel_fetch()
```

React (T5.4.4): a Remotes section beside the branch panel (name, redacted URL, "push differs" mark, refspecs and
warnings on demand, remote-tracking branch count); add/edit/remove dialogs reusing `BranchDialog`'s behaviour (Cancel
focused, Escape, busy, `role="alert"` errors, reload when stale); toolbar Fetch (all) and a per-remote Fetch, both with
the Prune checkbox unchecked and a confirmation when it is checked; busy line `Fetching origin (2 of 3)` with Cancel;
a result list per remote; after any fetch or remote change, refresh history, branches (gone upstreams appear) and
status, even after a failure. No new Tauri capability is needed (plain commands, no events).

## 6. Test strategy

All fixtures are temporary repositories and local bare repositories (absolute paths, `file://`, a local HTTP server on
`127.0.0.1`); no Internet, no user repository, no credential helper (`git_without_credential_helpers`). SHA-1 and SHA-256
repositories where ids are compared.

| Task | Scenarios | Oracle |
| --- | --- | --- |
| T5.4.2 list | one remote; several URLs and push URLs; custom and negative refspecs; remote in global config; token URL; `insteadOf` rewrite; overlapping names `a`, `a/b` (created with Git) | exact values, secret absent from every string, `fetchBlocked`/`editBlocked` reasons |
| T5.4.2 add/edit | valid https, `ssh://`, scp-like, `file://`, absolute path with spaces/Unicode; refused names (empty, `-x`, `a/b`, space, `a..b`, `x.lock`, existing, control char) and URLs (`ext::`, `git://`, relative, password, leading `-`, `ssh://-oProxyCommand=...`, newline); push equal/different; several URLs refused; config changed after `list_remotes` (stale token) | refusals change nothing (config bytes, refs); refspecs byte-identical after edit |
| T5.4.2 remove | remote with tracking branches and upstream settings; global remote refused; stale token | refs and settings gone as listed, local branches, HEAD, index, status unchanged |
| T5.4.3 fetch | two bare remotes: new, updated, deleted branches, new tag, moved tag (not clobbered); `fetch.prune=true` and `remote.<name>.prune=true` without prune (kept) and with prune (removed, old ids reported); hostile refspec to `refs/heads` refused with the branch unchanged; `remote.<name>.uploadpack` marker never created; `ext::` and `insteadOf` to `ext::` refused with no marker; missing remote repository; 401 from `local_server` (auth message, no secret); hanging `local_server(None)` cancelled within seconds with refs unchanged; second fetch refused while one runs; remote edit refused during a fetch; overlap prune refused | snapshot before/after of HEAD, heads, tags, index, status, stash, file bytes; reported changes equal the ref diff |
| T5.4.4 UI | node tests for pure helpers (labels, k of n, result text); Windows release app over CDP with bare repositories: add, edit, remove (Cancel and confirm), fetch one, fetch all with one failing remote, prune unchecked/checked, cancel a hanging fetch, keyboard and focus | DOM text and focus, Git state read after each step, no staging change |
| T5.4.5 | `npm test`, `npm run build`, `cargo fmt --check`, `cargo clippy -- -D warnings`, `cargo test` on Windows and WSL, release E2E, CI on the PR | as US5.3 |

## 7. Risks and open points

1. SSH passphrase and unknown host keys cannot be answered without a terminal: they fail with an actionable message
   instead (use an agent, accept the host key once with `ssh`). Not testable without an SSH server; the fixtures cover
   HTTP and local paths only. To check by hand on Windows during T5.4.5 if an SSH remote is available.
2. Repository-local config can still run programs on fetch (5.5): same accepted risk as hooks and filters today.
3. Users with `fetch.prune=true` will see GitMiro not prune unless asked: the remotes panel shows the setting.
4. A cancellation can land while Git commits its ref transaction; `--atomic` narrows it and the before/after diff
   reports what happened instead of assuming.
5. Owner decisions taken by default here, to contest before T5.4.2 if needed: no `/` in new remote names; fetch refused
   for refspecs outside `refs/remotes/<name>/`; no rename; no forced cleanup of gone local branches; existing remotes
   with a token in their URL are shown redacted and still fetched.

No blocker found. Nothing in this task changed product code, Git state outside throwaway directories, the Kotlin
repositories, or `~/gm76`.

## 8. Owner decisions after the audit (13 December 2026, applied from GM-92)

The five default decisions of section 7.5 are approved. The owner added the following; they amend sections 5.1 to 5.8
for T5.4.2 to T5.4.5. GM-91 itself stays closed.

1. **No implicit tags (GM-93).** Fetch also passes `--no-tags`, with `--no-prune-tags`: `remote.<name>.tagOpt` and
   Git's tag auto-following are overridden, so a fetch never creates or moves a tag. The fetch result then reports no
   new tags (5.8 "new tags" no longer applies). A refspec writing to `refs/tags/` is already refused by 5.3.
2. **Names containing `/`.** Existing remotes with such names are read and listed. Any mutation, fetch or prune of a
   remote whose namespace isolation cannot be guaranteed (item 3) is refused; GitMiro never creates such a name (5.1).
3. **Namespace collisions**, whoever created the remotes (GitMiro, Git, another tool). A remote's namespace is
   `refs/remotes/<name>/`; it writes to the destinations of its positive refspecs. Two remotes collide when their
   namespaces nest (`a` and `a/b`), or when a destination of one (exact ref, or the prefix before `*`) falls into the
   namespace of the other, or a pattern destination's prefix contains it. Comparisons ignore case (one ref folder on
   Windows and macOS). A colliding remote is shown with the names it collides with; fetch, prune and remove are
   refused for it. Adding a remote is refused when its name equals an existing one ignoring case, when its namespace
   collides, when `refs/remotes/<name>/` already holds refs, or when settings already name it
   (`branch.*.remote`, `branch.*.pushremote`, `remote.pushDefault`): the new remote would silently adopt them.
4. **Several URLs and existing refspecs are preserved.** GitMiro never writes a refspec (add lets Git write the
   default one; edit and remove leave them). Edit is refused for a remote with several URLs or several push URLs
   instead of rewriting part of the list; its other settings and their order stay byte-identical (tested).
5. **No raw secret over IPC; a masked value is never a real URL.** Every URL leaving Rust is redacted: the user-info
   (`https://***@host`) and, beyond the audit's known limit, the query string and fragment of a `scheme://` URL
   (`?***`). Error and success messages replace every known raw URL by its redacted form, then apply
   `redact_url_credentials`. On edit, a field sent back equal to the redacted form of the stored value means "keep the
   stored value"; any other value containing `***` is refused ("type the full URL").
6. **Effects of `git remote remove <name>`** (Git 2.51 and 2.43, checked by the GM-92 tests on throwaway repositories):
   - it deletes the refs under `refs/remotes/` that a positive refspec of the remote maps to, `refs/remotes/<name>/HEAD`
     included, except those a negative refspec excludes (they stay, as leftovers) and those another remote's refspec
     also maps to; it never deletes a ref outside `refs/remotes/` (local branches and tags stay);
   - for every branch whose effective `branch.<b>.remote` is the remote, it unsets `branch.<b>.remote` and
     `branch.<b>.merge` in the repository's own config, each only when that file holds exactly one value (a key with
     several values is left whole, silently; the other key is still unset); same for `branch.<b>.pushremote`;
   - it removes every `[remote "<name>"]` section of the repository's own config, and unsets `remote.pushDefault` when
     its effective value is the remote and comes from the repository's config (a global or system value is only
     warned about);
   - settings in other files (global, system, included files) stay and keep naming a missing remote;
   - order: branch settings, then refs, then the section: a failure part-way leaves a partial state.
   GitMiro therefore refuses remove for a remote defined outside the repository's own config (included file,
   worktree, global, system, command line), with a refspec writing outside its namespace, or colliding with another
   remote; it shows the exact refs (with ids) and settings Git will remove, and those it will leave, in the
   confirmation; after Git ran it reads everything again and reports what was really removed (old ids kept), never a
   rollback.
7. **Config-driven programs are a documented trust boundary, not an isolation.** Even with the protections of 5.5
   (`GIT_ALLOW_PROTOCOL`, `--upload-pack=git-upload-pack`, `--no-recurse-submodules`), a repository's own config can
   still make Git run programs (`core.sshCommand`, `credential.helper`, hooks, filters, `core.fsmonitor` outside the
   commands that override it). GitMiro does not claim to isolate an untrusted repository: opening it and running a
   Git command in it runs what its config names, with the user's rights. Remote CRUD (GM-92) spawns only
   `git config`, `git for-each-ref`, `git check-ref-format`, `git hash-object` and `git remote add/set-url/remove/
   get-url`, none of which contacts a remote; `git remote remove` deletes refs, so it runs the repository's
   `reference-transaction` hook if one exists, as any ref change does.

## 9. GM-92 closing checks (13 December 2026)

Two targeted checks asked by the owner before GM-92 was closed; probes in `docs/gm93/probe-fetch.sh` (outputs
`probe-result-windows.txt`, Git 2.51.0.windows.1, and `probe-result-wsl.txt`, Git 2.43.0).

1. **URLs rewritten by `insteadOf` in messages.** Git prints the URL it contacted after the rewrite, without its
   user-info but **with its query string and fragment** (probe 9: `unable to access
   'http://127.0.0.1:9/r.git?k=s3cr3t#s3cr3t/'`). Such a string matches no stored value, so replacing known URLs
   could not hide it, and `redact_url_credentials` only hides user-info. Fixed: messages now mask the user-info, query
   string and fragment of **every** `scheme://` URL they contain (a URL ends at a blank or a quote), after replacing
   the known raw values, which now include the rewritten URLs and the `url.<base>` settings. The known limit of 5.7
   (query string not masked) no longer applies to remotes. Clone messages (`run_clone`, US4) still only hide user-info.
2. **Existing remote names Git accepts but GitMiro does not create.**
   - Leading `-`: harmless, every call puts `--` before the name; list, edit and remove work (tested).
   - `/`: kept usable when no namespace overlaps (5.1, 8.2, 8.3); overlap checks ignore case, so `o` and `O` collide.
   - Not a folder name on Windows (`"`, `<`, `>`, `|`, a part ending with `.` or a space, `nul`, `con.x`, `com1`):
     Git for Windows refuses to write their refs (`cannot lock ref ... unable to create directory`, and `Invalid
     argument` for a trailing dot); with `--atomic` nothing is written, and `git remote remove a.` did not touch the
     refs of `a`. GitMiro now refuses such names on add, and refuses fetch (and prune) for existing ones on every
     platform, as the same repository may be used on Windows; their URLs can still be edited and they can be removed.
   - A remote with a refspec but **no URL**: `git fetch -- <name>` reads the name as a local path relative to the
     working tree and fetches from it (probe 8). Fetch is refused for it (GM-93).
   - An invalid refspec in **another** remote (`refs/remotes/b d/*`) makes every `git fetch` fail (probe 10): reported
     as Git's error, nothing written.
