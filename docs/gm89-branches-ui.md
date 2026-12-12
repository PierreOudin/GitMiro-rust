# GM-89: branch management UI (T5.3.4)

Task GM-89 (US5.3 / GM-82): the React side of the GM-87/GM-88 branch commands (`docs/gm87-branches-backend.md`,
`docs/gm88-branches-backend.md`). No backend change. Code: `src/branches.ts` (types, texts, IPC helpers, tested with
`node:test`), `src/BranchActions.tsx` (details and confirmation dialog), wiring in `src/App.tsx`, styles in
`src/App.css`, tests in `tests/branches.test.mjs`, real-app driver in `docs/gm89/e2e-branches.mjs`.

## Where it lives

In the existing reference sidebar, no new navigation:

- A **HEAD** group on top: `On main at 1a2b3c4`, `Detached HEAD at 1a2b3c4` or `On main, no commit yet` (no id), and
  **New branch…** (from HEAD; disabled with its reason while HEAD is unborn).
- **Local branches** and **Remotes** keep their items (from the summary's `history_refs`); each is matched by name to
  `list_branches` and carries short marks: `current`, `↑a ↓b` (only when not both 0), `↑? ↓?` (unknown), `gone`,
  `unmapped`, `worktree`, `→ origin/main` (symbolic). No mark is ever "in sync" for a branch without upstream.
- A click still only filters the history (`aria-pressed`). The selected branch shows its details below it: commit,
  one tracking sentence (none / tracks X with counts / X no longer exists, ahead/behind unknown / raw settings Git
  cannot map) and its worktree, then every action, disabled with its reason in `title` when Rust would always refuse
  it (current branch, other worktree, symbolic, nothing to remove). Local: Switch to, New branch from here, Rename,
  Delete, Set upstream, Remove upstream. Remote: Create local branch. Symbolic refs: none.
- A double click on a branch opens the Switch (local) or Create local branch (remote) confirmation; it never acts
  by itself.

## Confirmations

One native `<dialog>` (`showModal`), opened on Cancel (`autoFocus`); Escape presses Cancel through the existing
document handler; the focus returns to the control that opened it, else the selected branch.

1. Opening reads `list_branches(path)` again; the dialog shows "Reading the branches…" and nothing can be confirmed.
2. The target is found in that read by `refname`; gone, symbolic or no longer accepting the action shows why, and
   nothing can be confirmed. A target that moved since the list was shown says so.
3. The dialog shows the exact change (target, commit, carried local changes, upstream before and after, the delete
   rules) and sends back that read only: `expectedId`, `token`, `startId` (HEAD's or the chosen branch's id),
   `expectedConfig`, `expectedUpstream`, `upstreamRefname`/`upstreamId` (both `null` to remove). The graph's ids are
   never used. Upstream targets are the remote-tracking branches (never `*/HEAD` or symbolic) and the other local
   branches.
4. While it runs: shared busy state with stage/commit/open (`changingStatus`): Cancel, confirm, inputs and every
   other mutation are disabled, Escape does nothing, a second click or Enter is ignored (ref guard before the first
   `await`).
5. A refusal or failure stays in the dialog (`role="alert"`), with Reload; nothing is retried. Reload reads the
   branches again and needs a new confirmation.

## Refresh strategy

After every attempt, success or error, the page reads the repository again and applies it without reopening it
(`showSummary`): the mutation's own `RepositorySummary` on success; `open_repository(path)` (the only command that
returns a full summary; same root, same open repository) after an error, since an error can follow a partial change
(a switch whose hook failed, a rename whose config write failed). Then `list_branches`. Kept: the commit draft
(never replaced by a branch action; "Amend previous commit" is unticked, as it targeted the HEAD commit it was ticked
on; GM-90), the history filter while its reference exists (it follows a rename), the open
diff (it follows its file or closes), the focus. The branch list is also read on open and after a commit; it is not
read on window focus (each confirmation reads its own).

Stale answers: `createRequestGuard` drops every answer for a repository closed or reopened since, and, for list
reads, every one but the last. Opening another repository is refused while a branch action runs.

## Tests

`tests/branches.test.mjs` (14): HEAD states, upstream preselection by exact name (`x` -> `origin/x`, never
`origin/feature/x`; GM-90), the four upstream states and unknown counts, marks, symbolic and
worktree targets, upstream targets, fresh read used instead of the shown id, branch gone or blocked before confirm,
create from HEAD/branch/unborn, args of every command (camelCase, nulls to remove), success/stale/partial reloads and
no retry, request guard (other repository, reopened, latest list).

`docs/gm89/e2e-branches.mjs`: release exe in WebView2 over CDP with real keys (83 checks since GM-90, which added
"amend unticked after a branch action"); result in `docs/gm89/e2e-result.txt`. DevTools listens on a port the system
gives as free for each run (printed), never a fixed one, so the driver cannot attach to another WebView2 app. Run it on Windows, from the repository root, after `npm run tauri build -- --no-bundle`:

```bash
node docs/gm89/e2e-branches.mjs src-tauri/target/release/gitmiro.exe <shotsDir>
```

The working directory is never an argument (the old `<exe> <workDir> <shotsDir>` form is refused):
`docs/gm89/e2e-workdir.mjs` creates a new one with `mkdtemp` (`%TEMP%\gitmiro-gm89-XXXXXX`, printed first). It holds
every Git fixture, the empty global Git config and the WebView2 profile (`WEBVIEW2_USER_DATA_FOLDER`). The app is
closed at the end whatever happened, even when DevTools never connected: `taskkill` (WM_CLOSE), then the process tree
by force after 10 s, then the WebView2 processes still running on this profile after 15 s. After a fully passing run
that directory, and only it, is removed (its `cleanup` takes no path); after a failure it is kept and its path is
printed. `<shotsDir>` is created if needed and only written to (seven PNGs), never emptied.

`tests/e2e-workdir.test.mjs` (7) covers it without launching the app: a pre-existing directory with a sentinel
(even with the same prefix) survives, two runs get distinct directories, root, home, the source repository and an
argument passed to `cleanup` are never targets, the driver's only other deletion is the hook file, the old form and a
missing exe are refused before any file is touched, profile and fixtures stay inside the run's directory, and
screenshots survive the cleanup.

## Limits

- Create from a commit chosen in the history is not offered (the history has no commit selection); from HEAD or a
  local branch only.
- The dialog does not parse the token: an unverifiable working tree is refused by Rust with its message.
- The sidebar list is not refreshed on window focus: changes made outside GitMiro show after the next action, commit
  or open; confirmations always read them.
