# GM-81: US5.1 validation, reviews and PR (T5.1.5)

Task GM-81 closes US5.1 / GM-38 (keep the Isipharm customizations). It hardens the whole-side conflict resolution,
fixes the cross-platform check failures, validates the four customizations together and records the two global
reviews. Earlier task evidence (GM-44, GM-77 to GM-80) is reused, not re-run, except where GM-81 changes the code.

## Changes made in GM-81

| Commit | What |
|---|---|
| `a6d075fa` | Keep current / Keep incoming: confirmation, snapshot token, backup by move, staging through `index.lock` (`conflict_side.rs`); reuse of the GM-80 `Backup`, `IndexLock` and token; the two Clippy lints of Rust 1.100 (`chunks_exact_to_as_chunks`, `byte_char_slices`) fixed without behavior change |
| `13fd2dca` | GM-70 clone test: accepts both Git wordings for a local folder that is not a repository (compatibility fix, see below) |
| `4df153ec` | Design of the whole-side resolution in `docs/gm80-conflict-resolution.md` |
| `52e54d25` | Real-app driver `docs/gm81/e2e-us51.mjs`, result and screenshots (SHA of both global reviews) |
| `4cabe8d5` | Fixes from the two global reviews (below) |

Design and guarantees of the whole-side resolution:
[docs/gm80-conflict-resolution.md, "Whole-side resolution (GM-81)"](gm80-conflict-resolution.md#whole-side-resolution-gm-81).

### GM-70 test under Git 2.43 (compatibility fix, not a feature)

`reports_a_source_folder_that_is_not_a_repository_and_leaves_no_folder` failed in WSL. Reproduced: Git chooses its
wording by the form of the path, not by its version. A path with a `:` (a Windows drive) reaches the transport:
`fatal: '<path>' does not appear to be a git repository`. Any other path is refused before:
`fatal: repository '<path>' does not exist` (Linux absolute path with Git 2.43; a relative path with Git 2.51 on
Windows gives the same). Both are Git refusing a folder that exists but is not a repository; the product passes Git's
message through unchanged. The assertion now accepts either, the second only with the exact source path, and still
requires that no destination folder is left.

## Checks on the code at `4cabe8d5`

| Check | Windows 11 (reference; rustc 1.94, Git 2.51) | WSL2 Ubuntu (rustc 1.100.1, Git 2.43) | macOS |
|---|---|---|---|
| `npm test` | 33/33 | not run | not available here |
| `npm run build` | ok | not run | not available here |
| `cargo fmt --check` | ok | ok | not available here |
| `cargo clippy --all-targets -- -D warnings` | ok | ok (the two lints are gone) | not available here |
| `cargo test` | 152 passed, 1 ignored (the JGit evidence printer); the symbolic link tests skip themselves (no Developer Mode) | 151 passed, 1 ignored (GM-70 test passes; the Windows-only tests are excluded, symbolic link and hard-link tests run) | not available here |
| Real app, release exe built from `4cabe8d5` | 70/70 (below) | no display | not available here |

Earlier runs of the same checks: Windows and WSL at `4df153ec`/`52e54d25` (150 and 149 passed), E2E 70/70 on an exe
built from `4df153ec`.

## Real application (Windows 11, release exe, WebView2)

`docs/gm81/e2e-us51.mjs` launches the release build with an isolated WebView2 profile and global Git config, drives it
over the DevTools protocol with real key events, and checks files, index and backups with Git after each step. Result:
**70/70** (`docs/gm81/e2e-result.txt`), screenshots in `docs/gm81/screenshots/`. One repository holds eight conflicts
in one merge: six from a real merge, plus a submodule and a symbolic link conflict written into the index as a merge
would; three files are edited by hand before GitMiro starts.

| Area | Checked |
|---|---|
| Settings (GM-77) | a version 1 file (`dark`) is applied and not rewritten by loading; Dark Blue is saved as version 2; a version 99 file gives defaults and a notice, and saving is refused with the file unchanged; the real settings file is put back after the run |
| Themes (GM-79) | Dark (from v1), Dark Blue saved by keyboard, Kotlin README custom JSON previewed then cancelled by Escape (nothing saved), Dark Blue after a restart |
| Persistence | theme and recent repositories (WebView `localStorage`) survive a restart; identifier `com.isipharm.gitmiro` unchanged; no Kotlin GitMiro or Gitnuro folder created or touched |
| Keep current (GM-81) | text file edited by hand before opening: opening the diff and the dialog write nothing; the dialog opens on Cancel, is labelled and described, names the side, the replacement, the staging and the backup; Escape cancels with the focus back on Keep current; Tab, Enter keeps the side; file and stage 0 hold the side; one backup, restored byte for byte; `written-object` matches the file; focus on the commit message; no `index.lock` left |
| Binary, deletion | binary file kept by keyboard (incoming bytes, hand-edited bytes restored exactly); modify/delete: Keep incoming (delete), dialog says delete, file and index entry removed, modified file restored exactly |
| Stale views | file rewritten by another program while the dialog is open: refused with an alert on the diff, content and stages kept, no backup, focus on Reload diff; after reload the side is kept and the other program's content is in the backup. Index entry rewritten by another Git while the dialog is open: refused, nothing changed; after reload the new entry is kept |
| Submodule, link | submodule: dialog names the commit and that the folder is not changed; only the index entry changes, the folder content is untouched, no backup. Symbolic link entry: staged as 120000, written as Git checks it out (a file holding the target: `core.symlinks=false`), the personal file that stood there restored exactly |
| Blocks (GM-80) after the hardening | block choices, confirmation on Cancel, Write and stage, backup `write-and-stage` |
| File explorer (GM-78) | existing file selected in Explorer (read through `Shell.Application`); deleted file opens its closest folder; the index file is byte-identical before and after |
| Regressions | history and graph shown; diff of a modified file; Stage and Unstage by keyboard; merge commit with two parents from the app; clean working tree after it (backups never listed); F6 moves between panes |

Reused, not re-run (code unchanged since): GM-78 access denied, repository at a drive root, focus details; GM-79
contrast adjustments, System theme following the OS, injection refusals; GM-80 multi-block, line picking, edit,
markers, CRLF, Latin-1 and its 62/62 run; GM-77 corrupt files and concurrent saves.

## Global reviews (one each, on `52e54d25`)

**Code Review**: nothing blocking. Every path of `keep_side`, `move_aside`, `put_back`, `checkout_index` and of the GM-80
writer either refuses with index and working tree unchanged, or leaves the user's content complete in `<id>.orig` and
names it; IPC paths, settings migration, theme application, capabilities, CSP and identifier found sound. Findings
and what was done in `4cabe8d5`:

| # | Finding | Done |
|---|---|---|
| 1 | Keeping a deleted side failed in SHA-256 repositories (40-zero `--index-info` line refused) | `update-index --force-remove`; test in a SHA-256 repository |
| 2 | Git folder on another volume: Keep refused with an opaque rename error | message naming the cause; documented limit (resolving by blocks still works) |
| 3 | Block resolver writes in place: a file with other hard links changes elsewhere too | refused on Unix (`nlink > 1`), test; Windows: documented limit (std reads no link count) |
| 4 | A conflict diff failed entirely when its token could not be computed | diff shown without a token, Keep disabled with a note; Windows test |
| 5 | Status refreshes can hold `index.lock` when a write is confirmed (safe refusal) | not changed: `--no-optional-locks` would stop GitMiro refreshing the index stat data |
| 6 | Dialog of a deleted submodule said "deletes it from the working tree" | submodule wording |
| 7 | A confirmed Keep could silently do nothing while another change ran | confirm button disabled while busy |
| 8 | Zero stat data after Keep (re-hash on the next status) | as documented, no change |

**Ponytail Review**: three blocking findings, all fixed in `4cabe8d5`: the empty `docs/gm80/blocks-jgit.txt` (JGit
7.7.0 rerun from Maven Central jars, SHA-1 checked: identical to `blocks-rust.txt` on the 11 fixtures once consecutive
Common chunks are joined), `read_blob` duplicated in `conflict_versions`, and the backup published by two code paths in
two orders (one `Backup::save` now). Non-blocking ones done: one `hex()` and `is_object_id()`, `STALE` and
`conflict_marker_line` private, `Side` imported, stale doc link. Left as non-blocking debt: one shared dialog-opening
helper and `LineText` component (3 and 2 copies in the frontend), a shared CDP module for the three E2E drivers (about
200 lines), the `conflict_stages` alias, `reveal()`'s injected launcher, two `STALE` wordings, small test helper
duplicates, `MAX_GRAPH_COLORS` export without importer.

## Known limits (accepted reserves)

- macOS and Linux: no real-app run (no display here). The Unix code paths are covered by `cargo test` in WSL; the CI
  Ubuntu and macOS jobs only build packages. Finder and Linux file managers were never driven (GM-78 reserve).
- Import of Kotlin DataStore preferences: not built, no verified sample (GM-77, accepted).
- System theme: OS changes simulated through `prefers-color-scheme` emulation (GM-79).
- Graph colors of custom themes are not contrast-adjusted (GM-79 reserve).
- Backups: durability limits of GM-80 (Windows folder not flushed, read back may come from cache); Unix advisory locks;
  `put_back` is check-then-rename (see the GM-81 section of the GM-80 doc).
- Whole-side resolution refuses when the Git folder is on another volume (rename only), and the block resolver does
  not detect hard links on Windows.
- After **Reload diff**, the new token arrives with the reloaded diff a moment after the error disappears; a click on
  Keep in that moment is refused again as stale (nothing changed), then works.
