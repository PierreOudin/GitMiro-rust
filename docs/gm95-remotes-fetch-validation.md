# GM-95: US5.4 remotes and fetch validation (T5.4.5)

Task GM-95, last task of US5.4 / GM-83 ("manage remotes and fetch without loss"). It validates the Story on its final
version, closes the two checks carried over from GM-93 (Git 2.39, clone message masking), and records the single
global Code Review and Ponytail Review. Contracts: `docs/gm91-remotes-fetch-audit.md` (sections 5, 8, 9),
`docs/gm93-fetch-backend.md`, `docs/gm94-remotes-ui.md`.

- Base: `main@70b72912`. Reviews examined `d921f0ac`. Final SHA: see "SHAs" at the end.
- Story commits: GM-91 `376d723c`; GM-92 `cabf50f8`, `6268b91f`, `71f2ac44`; GM-93 `bad1098b`, `52acf619`,
  `a6ec8c16`, `92efacb2`; GM-94 `63ecc986`, `4c64e037`; GM-95 `cd0008c0` (clone masking), `d921f0ac` (Story driver),
  `a089adbc` (review fixes), then this report.

## 1. Git 2.39 compatibility

Done in a throwaway Docker container (Docker Desktop was installed with its daemon stopped. It was started for this
check and nothing was installed on the machine): image `rust:1.94-bookworm`. That image is Debian 12, whose `git` is
**2.39.5**, with rustc 1.94.1. The script is `docs/gm95/git-2.39/run-in-container.sh`; outputs are in `docs/gm95/git-2.39/`.

- Every `git` the tests start goes through a wrapper first in `PATH` that logs `/usr/bin/git --version` before running
  it. During `cargo test` the wrapper logged **11 911 calls, all `git version 2.39.5`** (`git-calls.txt`). `which -a
  git` lists only the wrapper and Debian's 2.39.5 (`env.txt`).
- `cargo test`: 253 passed, 1 ignored (pre-existing) on `a089adbc` (`cargo-test.txt`; the first run, on `cd0008c0`'s code, gave 252 passed). This is the whole suite, `fetch::` and `remotes::` included, run as a
  non-root user.
- Probes `docs/gm91/probe-git.sh`, `probe-git-2.sh` and `docs/gm93/probe-fetch.sh` on 2.39.5
  (`probe-gm91*.txt`, `probe-gm93.txt`): same results as on 2.43 (WSL) and 2.51 (Windows) for every option and
  behaviour GitMiro relies on:
  - Options: `--atomic`, `--refmap=`, `--no-prune`, `--no-prune-tags`, `--no-tags`, `--no-auto-maintenance`,
    `--no-write-commit-graph`, `--upload-pack=git-upload-pack` and `--no-recurse-submodules` are accepted together
    (GM-93 probe 1, exit 0).
  - Config overrides: `--no-prune` beats `fetch.prune` and `remote.<name>.prune`. `--no-tags --no-prune-tags` keep
    tags against `tagOpt=--tags` and `pruneTags`.
  - Refspecs: `--refmap=` with explicit refspecs ignores a configured refspec writing into `refs/heads`. A negative
    refspec keeps excluding under `--prune`. Under `--atomic`, a non-forced, non-fast-forward update writes nothing.
  - Protocols and helpers: `uploadpack` is overridden, `vcs` is refused by `GIT_ALLOW_PROTOCOL`, `ext::` and
    `git://` are refused, including through `insteadOf`.
  - Messages: Git prints the rewritten URL with its query string and fragment.
- The only difference is `git fetch --porcelain`, which is "unknown option" on 2.39. It needs Git 2.41, which the GM-91
  audit had already noted (probe 12), and GitMiro does not use it. Some exit codes and paths differ in the probes (141
  from `| head`, temp paths), and so does one ref count that depends on that `--porcelain` probe.

No incompatibility was found, so no code change and no raise of the minimum Git version. Still not run: Apple Git 2.39
on macOS itself (the container is Linux; Git's option parsing is the same code).

## 2. Clone message masking

`run_clone` (`src-tauri/src/lib.rs`) used to hide only the URL user-info. It now passes its error through
`remotes::redact_text(error, &[source])`, the masking that remote and fetch messages already use: the typed source is
replaced by its redacted form, then the user-info, query string and fragment of every `scheme://` URL are masked.
There is one implementation, not a second copy. Progress (the clone has none), cancel, the protocol checks
(`validate_clone_source`, `GIT_ALLOW_PROTOCOL`) and the auth error mapping (`network_error`) are unchanged. Commit
`cd0008c0`.

Regression test `masks_the_query_and_fragment_of_the_urls_a_failed_clone_names`: a closed port on 127.0.0.1, cloned
once with a typed `http://user@…/repo.git?token=…#…` URL and once through an `insteadOf` rewrite to
`…/r.git?k=…#…`. Neither error contains the user, the query or the fragment. The test fails without the fix (Git's
`unable to access '…?token=leaky-query#leaky-fragment/'` came through).

Where clone secrets can go: the clone command returns only `Result<(), String>`, emits no event and logs nothing.
`validate_clone_source` already refuses a password in user-info. The typed source stays in the page that typed it.

## Kotlin / Rust parity (final)

Kotlin reference: `Isipharm/GitMiro:main@17ebdde5` (read only). This is the audit's section 4, as built.

| Kotlin | Rust US5.4 (final) | Parity |
| --- | --- | --- |
| Lists remotes with first URL and first push URL | Every URL and push URL (redacted), `insteadOf` rewrite, refspecs, scopes, prune settings, collisions, refused actions with reasons | Superset |
| Remote branches grouped by name prefix (`a` also lists `a-b/…`) | Grouped by the refs Rust lists for the remote | Fixed |
| Add: any name and URL, push URL always written | Validated name and URL, push URL only when different, no fetch on add | Stricter |
| Edit: replaces all URLs with one; dialog closes even on failure | Refused for several URLs or config outside the repository; a masked value keeps the stored URL; the dialog keeps the error | Stricter |
| Delete: no confirmation, force-deletes refs | Confirmation listing refs (ids) and settings; `git remote remove`; partial state reported | Deliberate difference |
| Every fetch prunes; no progress | Prune opt-in per fetch; per-remote progress, Cancel | Deliberate difference / better |
| Fetch with configured refspecs as they are | Refused outside `refs/remotes/<name>/`; `--refmap=` with the checked refspecs; tags never touched | Deliberate difference |
| Fetch all: errors gathered | One result per remote (fetched, refused, failed, timed out, cancelled, not started) | Same, more detail |
| JGit credentials, in-app dialogs | Git's own helpers and SSH; no GitMiro credential storage | Deliberate difference |
| Prune button force-deletes gone local branches | Not ported (US5.3 decision) | Deliberate difference |
| No rename | No rename | Same |
| Logs the raw fetch error | Nothing logged; every message redacted (clone included since GM-95) | Fixed |

## Acceptance criteria

GM-83 (US5.4):
- **Remotes and URLs shown without leaking secrets.** Met: user-info, query and fragment are masked in values,
  messages and events, clone included. The removal settings were fixed after the review.
- **Git config written only in the open repository, and nothing changed when refused.** Met: a config or byte snapshot
  is taken around every refusal (R), and the E2E checks it.
- **Targeted fetch and fetch all work on local bare repositories, with progress and cancel.** Met.
- **Partial errors are clear.** Met.
- **No silent prune.** Met.
- **Fetch never changes the worktree or the index.** Met: `Kept` in every Rust test, `local()` in the E2E.
- **Auth failure, malicious URLs and a remote changed during an action are tested.** Met.
- **Windows UX.** Met: release E2E.
- **Story reviews.** Met: one Code Review and one Ponytail Review.
- **Final CI on 3 jobs, PR merged by the owner.** Not yet: they belong to the final CI and the owner's merge.

GM-95:
- **Every fetch, progress, auth-failure, prune and no-secret scenario.** Met (matrix below).
- **No real network operation in tests.** Met: local repositories and 127.0.0.1 only. The only network use was
  pulling the Docker image and the apt and crates.io downloads inside it, which are environment, not tests.
- **Limits documented.** Met (section 7).
- **One Code Review and one Ponytail Review.** Met.
- **CI on the exact SHA: Windows tests and installers, Unix builds.** Not run, by instruction. The local Windows
  installers are built.

## 3. Functional validation matrix (US5.4, GM-91 to GM-95)

Evidence legend:
- **R**: Rust tests (`cargo test`; Windows Git 2.51, WSL Git 2.43, Docker Git 2.39).
- **N**: `npm test` (`tests/remotes.test.mjs`).
- **E94**: `docs/gm94/e2e-remotes.mjs` on the release exe.
- **E95**: `docs/gm95/e2e-story.mjs` on the release exe.

Both drivers use local bare repositories, 127.0.0.1 servers (closed port, 401, silent), an empty global config and no
system config. They never touch the Internet, a credential helper or a user repository.

| Area | Scenario | Evidence |
| --- | --- | --- |
| Remotes | Repository without remote ("No remote", Fetch all disabled) | R, E95 |
| | Several remotes, config order | R, E94, E95 |
| | Distinct fetch and push URLs (edit sets a push URL; add writes none) | R, E94 |
| | Several URLs: listed, edit refused with reason, fetch uses the first | R, E94 |
| | Custom and negative refspecs shown, honoured by fetch | R, E95 |
| | URL rewritten by `insteadOf`: effective URL shown, fetched, masked in messages | R, E95 |
| | Inherited or included config: scope shown, edit/remove refused | R, E95 |
| | Add, edit, remove | R, E94, E95 |
| | Dangerous input refused with nothing changed (`ext::`, `-x`, `a/b`, password, relative path, control chars, `-oProxyCommand`) | R, E95 |
| | Namespace collisions (`a`, `a/b`, case): marked, fetch/prune/remove refused | R, E95 |
| | Destructive confirmation (refs with ids, settings removed and kept, "no local branch is deleted") | R, E94 |
| | Config changed between display and confirmation: edit and remove refused, Reload | R, E94, E95 |
| | Partial removal reported as it is | R |
| | Local branches and tags kept; upstream settings removed only as Git does | R, E94, E95 |
| | Upstreams and ahead/behind refreshed after fetch and remove | E94, E95 |
| Fetch | Targeted fetch | R, E94, E95 |
| | Fetch all, one after the other | R, E94, E95 |
| | Partial success (with a failing, refused or auth-failing remote) | R, E94, E95 |
| | Unreachable remote (closed port) | R, E94 |
| | Authentication failure (401, no helper): actionable message, no secret | R, E95 |
| | Timeout (stalled HTTP transfer, 2 s limit in test) | R |
| | Security refusals (refspec into `refs/heads`, collision, no URL, `vcs`, helper URL, non-portable name, `fetch.bundleURI`) | R, E95 |
| | Cancel before launch (dialog Cancel / Escape: nothing fetched) | E95 |
| | Cancel while transferring (process tree killed, refs re-read) | R, E94, E95 |
| | Cancel between remotes (later remotes `not_started`), cancel before start | R |
| | Prune when ticked (old ids reported) | R, E94, E95 |
| | No prune despite `fetch.prune` / `remote.<name>.prune` | R, E95 |
| | Tags never created, moved or deleted (`tagOpt=--tags`, `pruneTags`) | R, E95 |
| | `fetch.bundleURI` refused in every scope, address never shown | R, E95 |
| | No unauthorized change: HEAD, heads, tags, stash, config, index, files, status | R (every test), E94, E95 |
| UI | Dialogs, Cancel focused, Escape, focus restored to the opener | E94, E95 |
| | Keyboard: Fetch all by Enter, Tab and Shift+Tab inside the dialog | E95 |
| | Progress per remote, `k of n`, no percentage | N, E94, E95 |
| | Cancel shown until Rust confirms; focus then on the result (keyboard and mouse) | E94, E95 |
| | Late or foreign `fetch-progress` events dropped; listener installed before the call and removed on every end | N |
| | Partial and unknown outcomes; `changes: null` never shown as "no change" | N, E95 |
| | Retry opens a new confirmation with Prune unticked | N, E94 |
| | History, branches and tracking read again after every fetch | E94, E95 |
| | Commit draft, amend, history filter and open diff kept across a fetch | E95 |
| | Concurrency: stage and commit during a fetch, the commit listed as another ref changed while Git ran | R, E95 |
| | A fetch ending while a commit runs: commit keeps its status line and focus; refresh deferred until it ends | E95 |
| | Light, dark and custom themes (preview, nothing saved) | E94, E95 |

### GM-94 driver: the four corrected expectations

GM-94's first driver run gave 60/64. Its four failures were wrong expectations in the driver. Each was checked again
against the contracts here, and none hides a regression:

1. **Nested branches.** The expected list left out `origin/HEAD`, but the page already listed `origin/HEAD` with the
   remote branches before the Story (`main@70b72912`, `branches.ts` only drops it from upstream candidates). Nesting
   it under `origin` is correct.
2. **"multi refused".** A remote with two URLs blocks **edit** only (audit 8.4). Fetch uses the first URL, as Git
   does, and Rust refuses nothing for it. Expecting a refusal was wrong.
3. **Partial summary "2 of 4".** This follows from item 2: "3 of 4" is right.
4. **Dismiss focus.** A JavaScript `click()` does not move the focus. The app gives the focus back only when it was
   lost from the panel, which is what happens with a real click or Enter. The driver now focuses Dismiss and presses
   Enter. E95 also checks a real mouse click (CDP `Input.dispatchMouseEvent`), with the same result.

## 4. Tests and checks

| Where | Result |
| --- | --- |
| Windows 11, Git 2.51.0.windows.1, rustc 1.94 @ `a089adbc` | `cargo fmt --check` OK; `cargo clippy --all-targets -- -D warnings` clean; `cargo test` 252 passed, 1 ignored (pre-existing); `npm test` 64/64; `npm run build` OK; `git diff --check` OK |
| WSL Ubuntu, Git 2.43.0, rustc 1.100.1, Node 24 @ `a089adbc` | fmt OK; clippy (`--all-targets`) clean; `cargo test` 253 passed, 1 ignored; `npm test` 64/64; `npm run build` OK; `git diff --check` OK |
| Docker Debian 12, Git 2.39.5, rustc 1.94.1 @ `a089adbc` | `cargo test` 253 passed, 1 ignored; 11 933 Git calls, all 2.39.5; probes as above |
| Release exe (Windows) @ `a089adbc` (`npm run tauri build -- --no-bundle`) | `docs/gm94/e2e-remotes.mjs` 65/65 (`docs/gm94/e2e-result.txt`); `docs/gm95/e2e-story.mjs` 62/62 (`docs/gm95/e2e-result.txt`) |
| Installers @ `a089adbc` (`npm run tauri build`) | `GitMiro_0.1.0_x64_en-US.msi` (2.89 MiB) and `GitMiro_0.1.0_x64-setup.exe` (NSIS, 1.96 MiB) built; the build's rewrite of `src-tauri/Cargo.toml` (`features = []`) reverted, nothing else changed |

`git diff --check 70b72912..HEAD` failed only on trailing blanks in the raw probe outputs of GM-91 and GM-93: Git's
empty `%(symref)` field leaves a blank at the end of the line. Those blanks, and the same ones in the 2.39 outputs,
were removed (whitespace only, `git diff -w` is empty), so the check passes on the whole Story.

Not run, and not claimed:
- **macOS:** no Mac here. The CI macOS job only builds the package, without tests.
- **A real SSH server:** fetch over SSH relies on Git and ssh as configured, and the errors are mapped. No SSH server
  is available locally.
- **The final CI:** not started, by instruction. The PR stays a draft.

## 5. Code Review (global, one run) on `d921f0ac`

Scope: `git diff 70b72912..d921f0ac`, 25 files. The reviewer ran `cargo test -- remotes:: fetch::` (40 passed) and
`npm test` (64). **No blocking issue.** It found six minor issues.

| # | Severity | Finding | Decision |
| --- | --- | --- | --- |
| 1 | Minor (secret) | `remotes.rs` `show()`: a URL used as the value of `branch.<b>.remote` / `remote.pushDefault` (Git accepts one) reached the page raw in the removal preview (`settings`, `kept_settings`) and in the remove success message | **Fixed**: `show()` redacts the value. Test `never_shows_a_url_named_by_a_setting_the_removal_lists` (fails without the fix) |
| 2 | Minor | `App.tsx`: a fetch ending during stage/unstage skipped its repository reload (history refs stale) and nothing read it later | **Fixed**: the post-fetch refresh waits until the running action ends, then runs once |
| 3 | Minor | `App.tsx`: a fetch ending during a branch action could replace that action's newer branch list with an older read | **Fixed** by the same deferral (no branch read while the action runs) |
| 4 | Minor (a11y) | `RemoteActions.tsx`: "Cancel fetch" was `disabled` while cancelling, so the focus fell to the commit box and never reached the result | **Fixed**: kept focusable with `aria-disabled`, click ignored while cancelling; the focus moves to the result. Checked by E94 (keyboard) and E95 (mouse) |
| 5 | Minor | `App.tsx`: a fetch ending during a commit or branch action replaced that action's status line and focus target | **Fixed**: they are set only when no other action runs. E95 8b (slow pre-commit hook) |
| 6 | Minor (perf) | `fetch.rs`: with any `url.*` setting, fetch-all spawns `git remote get-url` for every remote before each remote: O(N²) spawns | **Deferred** (see 7) |

Checked and found sound by the reviewer:
- Git argv and `--`, and every config override on `git fetch`.
- URL and refspec checks, namespace collisions.
- Masking of IPC values, messages and events.
- Lock order (fetch slot then mutation lock), RAII guards, early cancel per id.
- Process-tree kill, `--atomic`, before/after ref diff, `null` when unknown.
- `git remote remove` semantics.
- Listener lifecycle, per-operation event filtering.
- camelCase args / snake_case DTOs; no new capability.

## 6. Ponytail Review (global, one run) on `d921f0ac`

**No blocking over-engineering.** Most of the size is security protections or owner decisions, which stay.

| # | Class | Finding | Decision |
| --- | --- | --- | --- |
| 1 | Useful | `check_fetch_url` (fetch.rs) and `validate_clone_source` (lib.rs) parse the same URL grammar | **Deferred**: merging security parsers at the end of the Story is a medium risk for about 30 lines. A later refactor can do it, covered by the existing tests |
| 2 | Useful | Two `://` scanners (`redact_url_credentials`, the query loop in `redact_text`) | **Deferred**: same reason. The masking was just extended to clone and must stay stable for this Story |
| 3 | Useful | Effective URL read twice per fetched remote | **Deferred** with Code Review 6: one change to `State.effective` (per remote) would remove both, measured on many remotes |
| 4 | Useful | `add_remote` / `update_remote` / `remove_remote` repeat the fetch-slot guard | **Done**: `change_remotes()` in lib.rs (a new remote command cannot forget `no_fetch_running`) |
| 5 | Useful | The "A fetch is running" text repeated 4 times in App.tsx | **Done**: `FETCH_RUNNING` exported from `RemoteActions.tsx` |
| 6 | Optional | CDP harness copied in the E2E drivers | Kept: every earlier driver (`gm79`, `gm80`, `gm81`, `gm89`) has its own copy; extract one when the next driver is written |
| 7 | Optional | Read-a-prompt pattern written three times in App.tsx | Kept (cosmetic) |
| 8 | Optional | Shared test fixtures (`token`, `repo_with_work`, `closed_port`) | Kept (no coverage gain) |
| 9 | Optional | Small TS duplicates (`shortId`, `retryable`, `operation_id`, an always-true path check) | Kept (stylistic) |
| 10 | Optional | Small Rust duplicates (scope label, "none or join", `diff` clones) | Kept (stylistic) |
| – | Test flake (sent to the Code Review side) | `a_fetch_and_a_remote_change_started_together_never_both_go_through` could fail when the fetch finished before the add thread took the lock | **Fixed**: the fetch targets a silent server and the add cancels it after its attempt, so the two calls always overlap. Passed 3 runs in a row and in the full suites |

No second review round was run. The fixes were re-checked by their tests, by the E2E drivers and by the global checks
on the final SHA.

## 7. Limits (Story)

- Fetch-all costs O(N²) Git spawns when a `url.*` setting exists (Code Review 6). This is noticeable on Windows only
  with many remotes, and it is deferred.
- Progress is per remote (Git gives no reliable overall percentage). The remote list is not refreshed on window focus.
- An action's status line can show "Cancelling the fetch…" until that action ends, when the user cancels a fetch
  while a commit runs. This is transient, and the commit then sets its own line.
- A history row with many ref badges crowds its subject and date (seen with 6+ remotes on one commit). The
  history-row layout is pre-existing and untouched by this Story.
- Config-driven programs (`core.sshCommand`, `credential.helper`, hooks) still run, as for every Git command (audit
  8.7).
- Not run: macOS, a real SSH server, the final CI. `skipFetchAll` is not honoured (Kotlin parity, approved).

## SHAs

- Examined by both reviews: `d921f0acc1d8634a16f63311d6bb2b96515e97c7`.
- Last code change: `a089adbc` (review fixes); every check above ran on it. The commit adding this report and the evidence files follows it (documentation only); its SHA is recorded in Notion GM-95 and in PR #12.
