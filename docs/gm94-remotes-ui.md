# GM-94: remotes and fetch UI (T5.4.4)

Task GM-94 (US5.4 / GM-83): the React side of the GM-92 remote commands and the GM-93 fetch commands
(`docs/gm91-remotes-fetch-audit.md` section 5.11, `docs/gm93-fetch-backend.md` "IPC contract"). No backend change.
Code: `src/remotes.ts` (types, texts, IPC helpers, fetch state; tested with `node:test`), `src/RemoteActions.tsx`
(remote details, add/edit/remove dialog, fetch dialog, fetch panel), wiring in `src/App.tsx`, styles in `src/App.css`,
tests in `tests/remotes.test.mjs`, real-app driver in `docs/gm94/e2e-remotes.mjs`.

## Contract used

Results are read as Rust serializes them (snake_case: `push_urls`, `effective_urls`, `fetch_blocked`, `old_id`,
`operation_id`, ...); command arguments are camelCase, Tauri's default, as for the branch commands (`pushUrl`,
`operationId`). Commands: `list_remotes(path)`, `add_remote(path, token, name, url, pushUrl)`,
`update_remote(path, token, name, url, pushUrl)`, `remove_remote(path, token, name)`,
`fetch_remotes(path, token, operationId, remote | null, prune)`, `cancel_fetch(operationId)`, event `fetch-progress`
(existing `core:event:allow-listen`: no new capability). The same `invoke` and `createRequestGuard` as the branches.

## Where it lives

The sidebar's **Remotes** group, no new navigation. On top: **Add remote…**, **Fetch all…**, **Reload** (remotes and
branches). Then each remote (config order) as a toggle button (`aria-expanded`) with short marks (`2 URLs`,
`push URL`, `rewritten`, `overlaps`, `no fetch`), its remote-tracking branches nested under it (matched by the refs Rust
listed for it, never by a name prefix; they keep the branch marks, details and actions of GM-89), and the branches of
no listed remote after them. The selected remote shows: every URL and push URL (redacted by Rust), the URL Git
really contacts when `insteadOf` rewrites it, refspecs, where it is defined (`scopes`: repository, included file,
worktree, global, system, command line), the ref count, a configured prune (shown, never applied), overlaps, and the
reason Rust gives for each refused action, then **Fetch…**, **Edit…**, **Remove…**, each disabled with that reason.

States: reading, read error (alert and Reload), no remote ("Add one to fetch from it"), refused actions, several
URLs (edit refused by Rust, all URLs shown), included or inherited config, overlap, and stale (every dialog reads the
remotes again; a refusal for a changed snapshot shows Reload).

## Dialogs

One native `<dialog>` each, as the branch dialogs: opened on Cancel (`autoFocus`), Escape presses Cancel through the
document handler, focus back to the opener, `role="alert"` errors, busy state shared with stage/commit/branches
(`changingStatus`), a second confirm ignored.

- Opening reads `list_remotes` again and finds the remote by name; gone or now refused shows why, nothing to confirm.
  The dialog sends back that read's `token` only.
- **Add**: name, URL, optional push URL (empty: push uses the URL). Nothing is fetched. Rust validates names and
  URLs; its refusal shows in the dialog.
- **Edit**: the fields start with the redacted URL and push URL; a field left as shown is sent back as shown, which Rust
  reads as "keep the stored value", so the page never holds the secret. A typed value containing `***` is refused by
  Rust ("type the full URL"). Only URL and push URL change; refspecs and other settings are untouched by Rust.
- **Remove**: names the remote, lists the remote-tracking refs deleted (with ids), the settings removed (upstream and
  push settings), the settings Git leaves (they will name a missing remote), and says in bold that no local branch is
  deleted. A partial removal is Rust's message (what went, what stayed).
- After any attempt, success or error, the remotes are read again; after a remove also the branches and the
  repository (refs changed). An error keeps the dialog with Reload: nothing is retried, Reload needs a new
  confirmation.

## Fetch

- **Fetch…** (one remote) or **Fetch all…** opens a dialog that reads the remotes again, lists what will be fetched
  (and which remote Rust will refuse, with its reason), and has **Prune** unticked. Prune is a fresh `false` at every
  opening, reload and retry (`newFetchPrompt`): never remembered. Ticked, the dialog explains it (only refs under
  `refs/remotes/<name>/`, this fetch only, local branches and tags never deleted) and the button reads "Fetch and
  prune". No fetch ever starts without this confirmation (no fetch on open, focus or timer).
- On confirm the dialog closes and a **fetch panel** at the top of the Remotes group follows it, whatever view is
  shown (history or diff): `Fetching origin (2 of 3)…`, an indeterminate `<progress>` (no percentage: Git gives
  none), `aria-busy`, and **Cancel fetch** (focused). Cancel sends `cancel_fetch(operationId)` and shows
  "Cancelling…" until Rust returns the report.
- Each fetch draws a new `operationId`; the `fetch-progress` listener is installed before `fetch_remotes` is called
  and removed however it ends (`runFetch`); an event is applied only to the running fetch with that id
  (`applyProgress`), so a late event of an earlier fetch changes nothing. One fetch at a time: the buttons are
  disabled while it runs, and Rust refuses a second one anyway.
- While it runs, actions that conflict are disabled with the reason: Add/Edit/Remove remote (Rust refuses them too),
  another fetch, and Open another / Clone (the fetch keeps its repository so it can still be followed and cancelled).
  Staging, commits, branch actions and reading stay available (GM-93 concurrency section).
- Result: a summary (all fetched, partial, none, cancelled, no remote; failed and partial in the error color, the text
  also announced in the titlebar status) and one entry per remote: outcome (`fetched`, `refused`, `failed`,
  `timed out`, `cancelled while running`, `not started`, or "unknown outcome" for a value this page does not know,
  never counted as fetched), Rust's redacted message, and the refs created, moved and deleted (pruned) with ids.
  `changes: null` is never shown as "no change": "Git did not run for it" (refused, not started) or "unknown: the refs
  could not be read again". `other_changes` are listed as refs changed while Git ran, "not necessarily this fetch".
  **Fetch all again…** / **Fetch <name> again…** open a new confirmation (Prune unticked); nothing is retried by
  itself. **Dismiss** closes the result.
- After every fetch, success, failure or cancel, the remotes, branches (upstream, ahead/behind, gone) and the
  repository summary (history refs) are read again; the commit draft, amend, history filter, open diff and focus are
  kept (`showSummary(.., false)`). A fetch that ends while staging, a commit or a branch action runs leaves that
  action its status line and focus, and its refresh waits until that action ends (GM-95 review fix).

## Kotlin differences

- No context menu: the remote's actions sit under the selected remote, as the GM-89 branch actions (the Rust UI has
  no context menus). Kotlin's menu offered Edit, Delete, Fetch.
- Kotlin deletes without confirmation and force-deletes the refs; here a confirmation lists refs and settings first.
- Kotlin's dialog closes on Save even when saving failed; here the error stays in the dialog.
- Kotlin always prunes and shows no progress; here prune is opt-in per fetch, with per-remote progress and Cancel.
- No rename (as Kotlin). The toolbar "Fetch" of Kotlin is **Fetch all…** in the Remotes group.

## Tests

`tests/remotes.test.mjs` (10): marks and scopes, refs matched by listed refs not by prefix, fresh read and refusal
of a gone or refused remote, add/edit/remove arguments from the snapshot token (redacted value sent back untouched,
empty push URL as `null`), prune off at every opening, operation ids valid and unique, listener installed before the
call and removed on success and on IPC error, progress applied only to the running operation (late and foreign events
dropped), no percentage, summaries (full, partial, failed, cancelled, empty, unknown outcome), ref change lines and
`null` changes, request guard on repository switch.

`docs/gm94/e2e-remotes.mjs`: release exe in WebView2 over CDP, with fixtures in a new temporary directory
(`docs/gm89/e2e-workdir.mjs`): local bare repositories, a closed port, and an HTTP server on 127.0.0.1 that never
answers (cancel). Empty global config, no system config: no credential helper, no Internet. Run on Windows from the
repository root after `npm run tauri build -- --no-bundle` (then `git checkout -- src-tauri/Cargo.toml`):

```bash
node docs/gm94/e2e-remotes.mjs src-tauri/target/release/gitmiro.exe <shotsDir>
```

Result in `docs/gm94/e2e-result.txt`. Screenshots (dark and light presets through the theme preview, nothing saved).

## Limits

- The sidebar list is not refreshed on window focus (as the branches); every dialog reads its own snapshot.
- Progress is per remote; Git's transfer counters are not parsed.
- A failed fetch-all entry offers a per-remote retry only when several remotes were fetched.
- The full Story E2E, Git 2.39 and clone-message masking are GM-95 (`docs/gm95-remotes-fetch-validation.md`).
