# GM-78: show a file in the system file explorer (T5.1.2)

Task GM-78 (US5.1 / GM-38). Ports the Kotlin "Show in file explorer" action (GM-44 section 2,
`RevealFileInSystemUseCase.kt` on `Isipharm/GitMiro@17ebdde5`). Code: `src-tauri/src/reveal.rs`, command in
`src-tauri/src/lib.rs`, UI in `src/App.tsx` and `src/reveal.ts`.

## IPC

`reveal_in_file_manager(path, pathBytes) -> "selected" | "missing" | "folderOnly"`

- `path` is the open repository root, checked by `AppState::open_root` (`in_open_repository`, non-mutating: it does
  not wait for a stage or commit in progress). `pathBytes` are the Git bytes of a status entry. The page never sends a
  filesystem path, a program or an argument.
- No Git command runs on the path and nothing is written: the index, the worktree and `.git` are untouched (tested by
  comparing `.git/index`, a worktree file, `git --no-optional-locks status` and the `.git` listing before and after).
- No new Tauri capability, plugin or CSP change: the command is an app command like the others.

## Path validation (`reveal::resolve`)

`check_git_path` (non-empty, size, no NUL) is only the first step. Then:

1. One trailing `/` is dropped (an untracked nested repository is listed as `nested/`).
2. The bytes are split at `/`; each component must be a plain name. Refused: empty components (absolute path
   `/etc/x`, `a//b`), `.`, `..`. On Windows also: `\`, `:` (drive `C:`, stream `a:s`), `<>"|?*` and control
   characters, a trailing dot or space, device names (`CON`, `PRN`, `AUX`, `NUL`, `CONIN$`, `CONOUT$`, `COM1`-`COM9`,
   `LPT1`-`LPT9` and the superscript `COM¹`-`COM³`, `LPT¹`-`LPT³`, with or without extension), and non-UTF-8 bytes ("Git path cannot be represented on Windows"). On Unix the bytes are used as
   they are (`OsStr` from bytes, no UTF-8 requirement). All components are checked before the disk is read.
3. The components are walked from the root with `symlink_metadata` (never follows a link). Every existing parent must
   be a real directory; a symbolic link, a junction (Rust reports Windows name-surrogate reparse points as links, so
   `is_dir()` is false), or a file ends the walk; the item is then reported as `folderOnly`, not as missing.
4. If the last component exists, it is the item (even when it is itself a link: it is selected in its parent, which
   is a real directory inside the repository). Otherwise the deepest real directory reached is opened: the closest
   existing parent, never above the root.
5. Only `NotFound` from `symlink_metadata` means "missing". Any other error (`PermissionDenied`, I/O) stops the reveal
   with "Could not read the path on disk: `<kind>`" (for example `permission denied`), and no file manager starts. Only
   the error kind reaches the page: no path, no OS message. An unreadable item is never reported as deleted, and
   nothing is opened in its place (GM-78 validation decision).

So a path can only reach the root or below it through real directories. Revealing a link to a folder outside the
repository selects the link; a path through it (`link/secret.txt`) opens the root (`folderOnly`).

## Commands per OS (no shell)

| OS | Select the item | Open a folder (missing item or fallback) | Success |
|---|---|---|---|
| Windows | `explorer.exe /select,"<path>"` | `explorer.exe "<path>"` | started = success (Explorer returns non-zero even on success); never waited |
| macOS | `/usr/bin/open -R <path>` | `/usr/bin/open -R <folder>` (shows it selected in its parent) | exit status within 5 s |
| Linux | `dbus-send --session --print-reply --reply-timeout=4000 --dest=org.freedesktop.FileManager1 --type=method_call /org/freedesktop/FileManager1 org.freedesktop.FileManager1.ShowItems array:string:<file URI> string:` | `xdg-open <path>` | exit status within 5 s |

- Windows: the argument is passed with `raw_arg`, always quoted, `/` turned into `\` (Git reports the root as
  `C:/...`, which Explorer rejects). Explorer splits an unquoted argument at commas; quoting keeps one path. A path
  cannot contain `"` on Windows. A drive root gets a trailing `.` (`"C:\."`) so the closing quote is not escaped.
  Explorer is a GUI program (PE subsystem 2, Windows GUI, read from `C:\Windows\explorer.exe`), so no console window
  is expected and `CREATE_NO_WINDOW` is not needed. This is a deduction, not checked by watching the screen.
- Linux: the file URI percent-encodes every byte except `A-Z a-z 0-9 - . _ ~ /`. `dbus-send` splits `array:string:`
  items at commas (the Kotlin `ponytail:` defect); an encoded comma is `%2C`, so the item stays whole, and non-UTF-8
  names survive. `ShowItems` is implemented by Nautilus, Dolphin, Nemo, Caja, Thunar and others. `dbus-send` was
  checked to exit with 1 when no `FileManager1` service exists (WSL Ubuntu, `ServiceUnknown`).
- macOS: folders are revealed with `-R` too, because `open <folder>` launches a package folder (`.app`, `.xcodeproj`,
  `.xcworkspace`) instead of showing it (GM-78 code review). The closest folder is therefore shown selected in its
  parent rather than opened.
- Unix: a command still running after 5 s counts as started and is reaped by a background thread (`ponytail:`).

## Outcomes and fallbacks

| Case | Result | Status line |
|---|---|---|
| Item exists, selection started | `selected` | "Showing `<path>` in the file explorer" |
| Item missing (deleted, renamed away, parent gone) | `missing`, closest existing folder opened | "`<path>` is not on disk; opened its closest existing folder" |
| Item exists, selection failed or its program is missing; or a link, junction or file is on the way | `folderOnly`, closest real folder opened | "Opened the closest folder of `<path>`; it could not be selected" |
| Item or a folder on the way cannot be read (access denied, I/O error) | error, nothing started | "Could not show `<path>` in the file explorer: Could not read the path on disk: permission denied" with `role="alert"` |
| Folder cannot be opened either | error | "Could not show `<path>` in the file explorer: Could not start the file manager (`<program>`): ..." with `role="alert"` |
| Refused path | error | "Path is outside the repository" or "Git path cannot be represented on Windows" |

Directories (a submodule, an untracked nested repository) are selected in their parent, as in Kotlin.

## UI

- Each row of the staged and unstaged lists (including conflicts and deleted files) has a folder icon button between
  `Diff` and `Stage`/`Unstage`; accessible name "Show `<path>` in file explorer", tooltip "Show in file explorer". An
  icon, not a "Show" label (GM-78 code review): at the 320 px column maximum a label left the path 39 px, the icon
  leaves it 53 px (87 px before GM-78). The row wraps: when the path would get less than 48 px, the actions go to a
  second line, right-aligned, and the path gets the whole width. Measured in the real app: at 320 px unstaged rows stay
  on one line (path 53 px) and staged rows (wider `Unstage`) wrap (path 174 px); at 260 px and 300 px every row wraps
  (path 114 px and 154 px).
- The diff header has a "Show in file explorer" button. The title block now takes the free space
  (`margin-right: auto`), which replaces the `.file-diff-other` rule.
- The action is read-only: it is never disabled by a stage or commit in progress, does not reload the status, and the
  focus stays on the button. The outcome goes to the polite status line, unless a stage or commit is running (its
  message stays). Errors have their own alert (`role="alert"`) under the status error, cleared by the next reveal or
  by opening a repository; a stage error is never cleared by a reveal. A result that arrives after another
  repository was opened is dropped.
- No commit-files view exists yet, so the Kotlin "history files" entry point has no equivalent here.

## Differences from Kotlin

- Kotlin joins the path to the worktree without checking it stays inside; Rust refuses anything that could leave it
  and never follows a link.
- Kotlin `dbus-send` paths with commas select the wrong item; Rust percent-encodes the URI.
- Kotlin falls back silently; Rust reports what happened (selected, closest folder, folder only) or a visible error.
- Kotlin opens folders with `Desktop.open`/`xdg-open`/`open`/`explorer`; Rust uses the same native program as the
  selection on Windows and macOS, `xdg-open` on Linux.

## Limitations

- Windows: Explorer gives no reliable result, so `selected` means "Explorer was started with `/select`".
- macOS and Linux: covered by unit tests (argument lists, URI encoding, symbolic links, non-UTF-8 names) on Linux
  (WSL Ubuntu) only; the real Finder, Nautilus or Dolphin behavior was not checked. Whether Finder or a Linux file
  manager selects a symbolic link itself or its target is up to them. Without a `FileManager1` service and without
  `xdg-open` (a bare WSL), the action shows the "Could not start the file manager (xdg-open)" error.
- macOS was not compiled locally (no Mac in this task); the CI macOS job builds it.
- The walk reads the disk component by component: if the folder tree changes during a reveal (a folder replaced by a
  link between two reads), the outcome can describe a state that no longer exists. Each read is `symlink_metadata`, so
  the walk itself never follows a link; what Explorer does with the path it is then given is up to Explorer.
- Linux and macOS: `PermissionDenied` handling is covered only by the injected-error unit test; no real denied folder
  was tried there.

## Tests run

Automated (Windows 11 Enterprise 26200, and Linux in WSL2 Ubuntu for the Unix code paths):

- `cargo test reveal` (10 tests in `reveal.rs`, Windows and Linux): file and directory selected; spaces, accents,
  Unicode and comma kept in one argument (Windows quoted `/select,"..."`; Linux URI with `%2C`, no `,` or space); deleted
  file, renamed-away file and missing parent open the closest folder; untracked nested repository `nested/` selected;
  absolute, `..`, `.`, empty, NUL (and on Windows `C:`, `\`, streams, devices, trailing dot or space, `?`) refused before
  any command starts; a symbolic link (Linux) or junction (Windows) to an outside folder is selected, never entered;
  non-UTF-8 name selected on Linux, refused on Windows; select failure or missing program falls back to the folder, then
  a visible error; the real launcher reports a missing program; index, worktree, status and `.git` unchanged.
- `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings` (Windows and Linux), full `cargo test` (Windows).
- `npm test` (`tests/reveal.test.mjs`: one message per outcome), `npm run build`.
- Manual: `dbus-send ... ShowItems` exits with 1 when no `FileManager1` service runs (WSL Ubuntu).

Real application (release `gitmiro.exe`, WebView2 driven over CDP with real Enter and Tab keys; Explorer windows read
through `Shell.Application` COM: folder and selected items):

| Action | Explorer | Status line / alert |
|---|---|---|
| Show `README.md` (modified) | repository root, `README.md` selected | "Showing README.md in the file explorer" |
| Show `dossier à espaces/fi,chier é 文件.txt` | `dossier à espaces`, `fi,chier é 文件.txt` selected | Showing ... |
| Show `new name.txt` (staged rename) | root, `new name.txt` selected | Showing ... |
| Show `nested/` (untracked nested repository) | root, `nested` selected | Showing ... |
| Show `to-delete.txt`, `old name.txt` (deleted, renamed away) | root opened, nothing selected | "... is not on disk; opened its closest existing folder" |
| Show `gone-dir/inner.txt` (folder deleted) | root opened | idem |
| Show `CON.txt` (index entry added with `core.protectNTFS=false`) | nothing opened | alert "Could not show CON.txt in the file explorer: Git path cannot be represented on Windows", status line cleared |
| Diff header "Show in file explorer" on `README.md` | root, `README.md` selected | Showing ...; diff still shown |
| Show `c.txt` (conflict), row and diff header | root, `c.txt` selected | Showing ... |

- Focus stays on the activated button in every case; Tab order in a row: Diff, Show, Stage/Unstage.
- No regression: Diff, Stage and Unstage of `README.md` by keyboard, conflict view and "Keep current" (resolved and
  staged) work as before.
- `.git/index` byte-identical and `git --no-optional-locks status --porcelain=v2 -z` identical before and after all
  reveals. No console window is expected (Explorer is a GUI program), but this was not checked by watching the screen.
- Not tested for real at that point: Finder (no Mac), a Linux desktop file manager (WSL has no `FileManager1` nor
  `xdg-open`), access denied on a folder, a repository at a drive root (the last two: see below).

### GM-78 code review follow-ups (`73c29d82` and after)

- Rust: 11 `reveal` tests on Windows and Linux (new: a deleted file in a package folder `MyApp.xcodeproj` opens the
  package folder, with `open -R` on macOS; `CONIN$`, `conout$.txt`, `COM¹`, `lpt³.log` refused; a path through a link or
  junction is `folderOnly`).
- Real app: `vendor/lib.c` behind a junction to an outside folder opens the repository root with "Opened the closest
  folder of vendor/lib.c; it could not be selected" (not "not on disk"); the `CON.txt` reveal error has its own alert,
  gone after the next successful reveal; a reveal clicked during a stage leaves "Staged README.md" in the status line;
  the folder icon button is reached by Tab after Diff, has the same 19 px height as the other actions, and selects
  `README.md` in Explorer.

### Access errors are not "missing" (GM-78 validation decision)

`resolve` used to treat every `symlink_metadata` error as `missing`, so an unreadable file was announced as deleted
and its folder opened. Now only `NotFound` is `missing`. Other errors are reported, and nothing starts.

- Rust: `reveal` calls `show(root, path, lookup, launch)` with `lookup` = `fs::symlink_metadata`. The tests inject a
  `lookup` that fails with `PermissionDenied` or another I/O error for one name, so the case is deterministic on every
  OS. New test `an_unreadable_item_is_an_error_not_a_deleted_file`: the denied item, a denied parent folder, a denied
  last component, and another I/O error (whose message contains a path that must not leak) each return "Could not read
  the path on disk: `<kind>`" and start nothing. A path that is really missing is still `missing` and opens its
  folder. `never_changes_the_index_the_worktree_or_git_files` also reveals a denied item. 12 `reveal` tests pass on
  Windows and on Linux (WSL2 Ubuntu).
- Real Windows check of the OS behavior: with a deny-all ACE (`icacls <dir> /deny <user>:(OI)(CI)F`), `symlink_metadata`
  on a file inside the folder fails with `PermissionDenied` (`Access is denied. (os error 5)`), while a missing name in
  the same folder still gives `NotFound`. A deny ACE on the file alone (folder still listable) does not fail: Windows
  grants attribute reads through the parent folder.
- Real app (release `gitmiro.exe`, WebView2 over CDP with real Enter and Tab keys, Explorer windows read through
  `Shell.Application`), temporary repository with `README.md` and `locked/inner.txt` modified, `to-delete.txt` deleted:

| Action | Explorer | Status line / alert |
|---|---|---|
| Deny ACE on `locked`, then Show `locked/inner.txt` (listed as modified) | no window opened | alert "Could not show locked/inner.txt in the file explorer: Could not read the path on disk: permission denied", status line cleared, focus kept on the button |
| After a status reload Git for Windows lists `locked/inner.txt` as deleted (`D`, "could not open directory 'locked/'"); Show it | no window opened | same alert (the previous code would have answered "not on disk" and opened the root; not re-run) |
| Show `README.md` | root, `README.md` selected | "Showing README.md in the file explorer"; the alert is gone |
| Show `to-delete.txt` | root opened, nothing selected | "to-delete.txt is not on disk; opened its closest existing folder" |
| Diff header "Show in file explorer" on `README.md` | root, `README.md` selected | Showing ...; diff still shown, focus kept in it |

- Repository at a drive root: a temporary `subst R: <scratch folder>` drive whose root is the repository (`R:/`),
  removed after the test. `README.md` and `locked/inner.txt` were selected, and `to-delete.txt` opened the root
  (the code passes `explorer.exe "R:\."`; the folder seen in Explorer was the root). This is a virtual drive, not a
  physical volume root such as `C:\`.
- No regression: Diff of `README.md`, Tab order Diff, Show, Stage, Stage and Unstage of `README.md` by keyboard.
  `.git/index` byte-identical, `git --no-optional-locks status --porcelain=v2 -z` and the `.git` listing identical
  before and after three reveals (denied, existing, deleted).
- Windows checks: `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test` 89/89, `npm test` 16/16,
  `npm run build`. Linux (WSL2 Ubuntu): `cargo clippy --all-targets -- -D warnings`, `cargo test reveal` 12/12.
