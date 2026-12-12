# GM-44: provenance of the Kotlin GitMiro customizations (T1.2.1)

Task GM-44 (parent US1.2 / GM-24, prerequisite of US5.1 / GM-38). Audit date: 2026-11-29. Static audit only: no code
was run, no repository was changed (the Kotlin and Gitnuro repositories were read from a scratch bare clone).

## Revisions examined

| Repository | Revision | Role |
|---|---|---|
| `Isipharm/GitMiro` | `55969783` (tag `v1.0.8`, the GM-44 reference) | README "On top of Gitnuro, it adds" list |
| `Isipharm/GitMiro` | `17ebdde5` (`main`, v2.0.3) | current Kotlin code; file and line references below are on this revision |
| `JetpackDuba/Gitnuro` | `c3c95d84` (2026-10-16, "Renamed SettingsDialog to GlobalSettingsDialog") | fork point: `git merge-base 55969783 upstream/main` |
| `JetpackDuba/Gitnuro` | `22d98635` (`main` on 2026-11-29) | upstream today, to check that upstream did not add the same features later |
| `PierreOudin/GitMiro-rust` | `209af2c2` (`main`, PR #8) | Rust parity baseline |

The Kotlin history contains the full Gitnuro history: the fork point is exact, not inferred. Between the fork point and
`v1.0.8` there are 34 Isipharm commits, all by `Hugodehu`; 13 more lead to `main` (one by `bbo76`, the Graphite
redesign #32). Kotlin paths below drop the `com/hugodehu/gitmiro` package prefix (`com/jetpackduba/gitnuro` before the
rename in `177a38dc`).

Method: `git log upstream/main..55969783` for the Isipharm-only commits, `git show <sha>` for each feature commit,
`git grep` of the same symbols at the fork point and on upstream `main`, `git log -S` for the theme history.

## README wording

At `v1.0.8` the README says "On top of Gitnuro, it adds": (1) conflict resolution with whole side, checkbox blocks,
preview and edit; (2) "Show in file explorer" that selects the file, also on directories; (3) **the "Dark Blue" theme
from Gitnuro 1.x**; (4) its own settings, logs and temporary files (`gitmiro` folders), to run next to Gitnuro.

`63399a7d` (#36, v2.0.0) rewrote the README as "Highlights" and replaced item (3) with "Light and dark themes, plus
custom themes in JSON". That line describes features, not a delta: light, dark and custom JSON themes are upstream
Gitnuro (see 3). The US5.1 wording follows the later README.

## Traceability matrix

Legend: **present** = exists in Kotlin `main`; **proven Isipharm** = introduced by an Isipharm-only commit and absent
at the fork point and on upstream `main`; **upstream** = already in Gitnuro at the fork point.

### 1. Conflict resolution by blocks, preview and edit: proven Isipharm

| Commit | Date | Change |
|---|---|---|
| `d4c7aa95` (#4) | 2026-10-20 | Keep one side (`git checkout --ours/--theirs` + `add`, or `rm` for delete/modify), side by side conflict view, deleted file dialog |
| `b450b486` (#5) | 2026-10-20 | Block by block resolution with checkboxes and a result preview |
| `f329e782` (#6) | 2026-10-21 | Result editable by hand once every block is decided |
| `ac08dcdb` (#14) | 2026-10-21 | Changed lines highlighted in the result |
| `080459cf` (#32) | 2026-11-04 | Graphite restyle of the same screen (no logic change found) |

Upstream: no conflict resolution code at `c3c95d84` nor on upstream `main` (`git grep` of `Stage.OURS|THEIRS`,
`setStage`, `MergeAlgorithm`, `ConflictResolver`, `resolveConflict`: no match). Gitnuro only lists and stages
conflicting files.

Kotlin behavior (`main`):

- `data/.../git/workspace/GetConflictFileGitAction.kt`: blocks come from a new 3-way merge of index stages 1/2/3 with
  JGit `MergeAlgorithm` + histogram diff, not from the markers in the working tree. No stage 2 or 3, or a binary side,
  returns `null` (whole side only).
- `domain/.../models/ConflictFile.kt`: `ConflictChoice` (keep current/incoming, order of both sides, excluded lines,
  lines 46-94), `resolve()` keeps the original bytes and line endings (104-122), `encode()` re-applies CRLF and the
  charset (UTF-8 or ISO-8859-1) to hand-edited text (166-182), `hasConflictMarkers()` blocks a result that still has
  `<<<<<<<`/`>>>>>>>` (196).
- `app/.../ui/diff/ConflictResolver.kt:63-79,326-333`: "Mark as resolved" is enabled when every block is decided, or
  when the hand-edited text has no markers; checkboxes are locked once the text is edited by hand.
- `data/.../git/workspace/WriteConflictResolutionGitAction.kt`: refuses a file that is not in conflict, overwrites the
  working tree file, `git add`, then `git checkout -- <path>` to apply `core.autocrlf`/`.gitattributes`.
- Tests: `ConflictFileTest.kt`, `ConflictFileGitActionsTest.kt`, `ResolveConflictWithSideGitActionTest.kt`,
  `ConflictDiffEntryTest.kt`.

Rust `main@209af2c2`: whole side only. `resolve_conflict_side` (`src-tauri/src/lib.rs:814-864`, command
`resolve_conflict_file`) runs `checkout --ours/--theirs` + `add` (or `rm`) and re-checks the stages and the working tree
after each write; `src/App.tsx:855-970` shows both sides and two "use" buttons. Missing: blocks, line picking, preview,
hand edit, highlight.

Points for GM-80:

- Kotlin never checks whether the working tree file was edited since the merge: resolving overwrites it (edits made
  in an external editor are lost). The US5.1 contract forbids that; the Rust port needs a check (for example compare
  the working tree blob with the one seen when the blocks were computed).
- Resolving stages the resolved file (`git add`), which is how Git marks a conflict resolved. The "no automatic staging
  of a whole file" rule of US5.1 must be read as "only the resolved content, only on Mark as resolved"; to confirm.
- Blocks: Git CLI equivalent is `git show :1:<path>`, `:2:`, `:3:` plus `git merge-file -p --diff3` (or a Rust 3-way
  merge). Block boundaries may differ from JGit histogram; parity is on behavior, not on identical blocks.

### 2. "Show in file explorer" selecting the file, also on directories: proven Isipharm

| Commit | Date | Change |
|---|---|---|
| `03f1fde0` (#2) | 2026-10-20 | `RevealFileInSystemUseCase`, file paths instead of parent paths, entry added on tree directories, label renamed |

Upstream: "Open file in folder" (`a946234e`, Gitnuro #304, 2025-10-19) opened the **parent folder** with
`Desktop.open`, fallback `xdg-open`/`open`/`explorer`, and failed silently when the file was gone
(`domain/.../extensions/FileExtensions.kt` at `c3c95d84`). Upstream `main` has no `/select`, `open -R` or `ShowItems`.

Kotlin behavior (`main`), `domain/.../usecases/RevealFileInSystemUseCase.kt:26-66`:

- Windows `explorer /select, <path>` (exit code ignored, explorer returns non-zero on success); macOS `open -R`; Linux
  D-Bus `org.freedesktop.FileManager1.ShowItems` (2 s wait, exit code checked; comment notes paths with commas select the
  wrong item). Failure falls back to opening the parent folder.
- Missing file (deleted, or only in an older commit): opens the closest existing parent directory.
- Directory entry (`ui/status/StatusPane.kt:495`, `ui/context_menu/StatusDirEntriesContextMenu.kt:34`): the same call
  with the directory path, so the parent folder opens **with the directory selected**; it does not open the directory
  itself.
- Callers: status file menu (`StatusPane.kt:383`), conflicts panel (`ui/ConflictsPanels.kt:239`), commit changes
  (history files), all through `RepositoryOpenViewModel.kt:1264` which joins the path to the worktree without checking
  that it stays inside it.

Rust `main@209af2c2`: nothing (no command, no opener plugin; capabilities only `dialog:allow-open` and events).

Points for GM-78: a narrow Rust command taking `repository + path_bytes`, resolving inside the worktree (reject `..` and
absolute paths, as `check_git_path` does), spawning `explorer /select,<path>` without a shell; Windows is the validated
platform, macOS/Linux code paths are build-only unless tested there.

### 3. Themes: light/dark/custom JSON upstream; Dark Blue, graph colors and Graphite palettes proven Isipharm

Upstream (present at `c3c95d84`):

- `Theme { Light, Dark, Custom }`; custom themes since `43330eb3` ("Added option to load custom themes.", 2022-06-19).
- The custom theme is JSON **pasted into a text field** of the settings (`GlobalSettingsDialog.kt:641-680`, saved after
  1 s), stored raw in DataStore key `custom_theme`, decoded at startup and on change into `ColorsScheme` with
  `Json { ignoreUnknownKeys = true }` (`App.kt:121,157-172`). Invalid JSON or a missing field: stack trace printed, theme
  falls back to the default dark one, no message to the user.
- `ThemeJsonAdapter.kt` is an empty class at the fork point and on `main` (dead code).
- The old blue dark theme was upstream's `Dark` until `12de57fc` ("Updated dark theme color scheme", 2026-06-08)
  replaced its background/surface with near-black.

Isipharm:

| Commit | Date | Change |
|---|---|---|
| `3819f9d5` (#3) | 2026-10-20 | `Theme.DarkBlue` = dark theme with background `#10161e`, surface `#1d2630`, persisted as `"dark_blue"`; unknown persisted theme values now fall back to the default instead of throwing (`ThemeMapper.kt`) |
| `34dc23fe` (#22) | 2026-10-23 | `graphColors` (log lane colors) moved into `ColorsScheme`, optional in custom JSON, default 6 colors; the serializer now writes `%08X` instead of an empty string |
| `080459cf` (#32, `bbo76`) | 2026-11-04 | Graphite light and dark palettes (violet primary `#6E5BE8`/`#8B7CFF`, surfaces `#0E0F13`, `#ECEEF2`...) |

Custom JSON format (Kotlin `main`, `app/.../theme/ColorsScheme.kt:19-53,74-87`): one object, 28 required color fields
(`primary`, `primaryVariant`, `onPrimary`, `secondary`, `onSecondary`, `onBackground`, `onBackgroundSecondary`, `error`,
`onError`, `background`, `backgroundSelected`, `surface`, `secondarySurface`, `tertiarySurface`, `addFile`,
`deletedFile`, `modifiedFile`, `conflictingFile`, `dialogOverlay`, `normalScrollbar`, `hoverScrollbar`,
`diffLineAdded`, `diffContentAdded`, `diffLineRemoved`, `diffContentRemoved`, `diffKeyword`, `diffAnnotation`,
`diffComment`), required boolean `isLight`, optional `graphColors` (array). Colors are `AARRGGBB` hex strings parsed with
`toLong(16)`: a 6-digit `RRGGBB` value gets alpha 0 (transparent). The README example at `v1.0.8` has exactly these 30
keys (checked by diffing the key lists); upstream's example at the fork point has the same keys minus `graphColors`.

Rust `main@209af2c2`: Graphite dark by default and Graphite light through `@media (prefers-color-scheme: light)`
(`src/index.css:17-58`), same values as Isipharm `080459cf`. No user theme choice, no Dark Blue, no custom JSON.

Points for GM-79: parity = Light/Dark choice (plus "system"?), Dark Blue, custom JSON validated with a visible error
(Kotlin silently falls back). The Kotlin keys are Compose Material names; mapping them to the CSS tokens of the Rust UI
is a design decision (accept the Kotlin JSON as is, or define a GitMiro-Rust schema and import the Kotlin one).

### 4. Settings, logs and temporary files in their own `gitmiro` folders: proven Isipharm

| Commit | Date | Change |
|---|---|---|
| `3819f9d5` (#3) | 2026-10-20 | Single `APP_FOLDER_NAME = "gitnuro_perso"` used by DataStore, the legacy `java.util.prefs` node, the app/temp folder and logs on every OS. Commit message: the Rust library extracted to `%APPDATA%\gitnuro\tmp` was locked by the other instance, and an unknown theme value written by one version broke the other |
| `177a38dc` (#8) | 2026-10-21 | `APP_FOLDER_NAME = "gitmiro"` (before `v1.0.0`; no migration code from `gitnuro_perso`) |
| `b40ecc0d` (#42) | 2026-11-06 | Log file `gitnuro.log` renamed `gitmiro.log`; macOS log folder `com.hugodehu.gitmiro` |

Upstream at `c3c95d84`: hard-coded `gitnuro` / `Gitnuro` / `GitnuroConfig` / `com.jetpackduba.Gitnuro`.

Effective Windows locations in Kotlin `main` (read from code; Kotlin GitMiro has never run on the audit machine, none
of these folders exists there, so they are not observed):

| Data | Location | Format | Code |
|---|---|---|---|
| Settings (theme, custom theme, scale, diff, merge, proxy, terminal...) | `%USERPROFILE%\gitmiro\user_prefs.preferences_pb` (`java.util.prefs.userRoot` is only set on Linux, so Windows uses the `user.home` fallback) | AndroidX Preferences DataStore (protobuf) | `DataStoreAppSettingsRepository.kt:34-67,242-265`, `di/DatastoreModule.kt:16` |
| Open tabs, selected tab, recent repositories, pane widths | `java.util.prefs` node `gitmiroConfig` under the user root: on Windows the JDK backend is the registry, `HKCU\Software\JavaSoft\Prefs\...` (JDK escapes upper-case letters in key names; exact key and value encoding to verify) | `lastOpenedRepositoriesList` is a JSON list of strings | `DataStoreAppSettingsRepository.kt:23,177-223`, `domain/AppStateManager.kt:47` |
| Temporary files | `%APPDATA%\gitmiro\tmp` (extracted native library, image diff blobs); deleted on window close | files | `domain/TempFilesManager.kt:16-24,42,54`, `App.kt:225` |
| Logs | `%LOCALAPPDATA%\gitmiro\logs\gitmiro.log`, rolling 10 MB x 5 backups | log4j text | `LogsRepository.kt:33-46,64-70,89-91` |

Not changed by Isipharm: the per-repository file `.git/gitnuro` (sign-off config, `LocalConfigConstants.kt:4`), shared
by Gitnuro and Kotlin GitMiro.

Rust `main@209af2c2`: no settings store, no log file, no temp folder (only tests use `std::env::temp_dir()`). Recent
repositories live in WebView `localStorage` key `gitmiro.recentRepositories` (`src/App.tsx:255`), whose WebView data
folder depends on the identifier `com.isipharm.gitmiro`. The Tauri path API would give `%APPDATA%\com.isipharm.gitmiro`
and `%LOCALAPPDATA%\com.isipharm.gitmiro`, which collide neither with Kotlin (`gitmiro`) nor with Gitnuro (`gitnuro`).

Migration risks for GM-77:

- Reusing the Kotlin `gitmiro` folder names in Rust would share data with an installed Kotlin GitMiro: the exact
  problem `3819f9d5` fixed. Keep the Tauri identifier folders.
- Kotlin settings are a protobuf DataStore file: importing needs a protobuf reader for one map of typed values; the file
  path is inferred from code, not observed.
- `proxy_host_password` is stored in clear in the same DataStore file: never import it.
- Recent repositories and tabs are in the Windows registry (JDK prefs encoding), not in the DataStore file; importing
  them needs the encoding verified on a real profile first.
- Theme values: `light`, `dark`, `dark_blue`, `custom`; `custom_theme` is the raw JSON string (format in 3).
- The Rust temp folder has no current use (no native library to extract, no image diff): likely not needed.
- Do not touch the WebView data (`localStorage` recents) when adding a settings file.

## Other Isipharm-only commits (out of US5.1 scope, listed for US1.2)

Proven by the same history (absent upstream): update check against an Azure blob and in-app updates (`e1f1a098`,
`61bbb5a2`, `96fac1d2`), setting for merged branch labels (`61bbb5a2`), stash apply keeping new files on conflict
(`647d8d82`), Prune of branches whose remote is gone (`abbee5e8`), discard all changes (`5041afbc`), Git Credential
Manager lookup in ucrt64 (`f071b6ef`), logo, release workflow and installer (`gitmiro.iss`), Graphite redesign
(`080459cf`), rebase Continue fix (`225a596c`), logging of failed Git operations (`0233fe9d`, `a8339324`), remote labels
after fetch (`5bb74762`).

## Limits

- Static audit: the Kotlin app was not run; paths and fallbacks come from code reading.
- The Java preferences registry encoding and the presence of `java.util.prefs.userRoot` in a packaged Kotlin build are
  not verified on a machine.
- Block boundaries of a Git CLI 3-way merge versus JGit histogram were not compared.
