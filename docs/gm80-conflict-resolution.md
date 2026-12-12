# GM-80: resolving Git conflicts by blocks, with preview and edit (T5.1.4)

Task GM-80 (US5.1 / GM-38). Code: `src-tauri/src/conflict_blocks.rs` (engine, IPC logic),
`src-tauri/src/conflict_blocks_tests.rs`, two commands in `src-tauri/src/lib.rs`, `src/conflict-blocks.ts` (choices and
preview), `src/ConflictResolver.tsx` (UI), `src/App.tsx` (integration), `tests/conflict-blocks.test.mjs`. Evidence:
`docs/gm80/` (JGit comparison, real-app driver, screenshots).

The whole-side resolution (`resolve_conflict_file`: Keep current / Keep incoming, then `git add`) is unchanged and stays
on screen above the block resolver. The block resolver never reuses its `git add`.

## Kotlin reference (read, not run, except its merge engine)

| Source (`Isipharm/GitMiro@b80dad30`) | What it settles |
|---|---|
| `data/.../GetConflictFileGitAction.kt` | blocks from the index stages 1/2/3, never from the worktree markers; JGit `MergeAlgorithm` + `HistogramDiff`; a missing base (add/add) is empty; binary sides give no blocks |
| `domain/.../ConflictFile.kt` | `Common`/`Conflict` chunks; lines keep their bytes; `ConflictChoice` (keep current/incoming, order = order chosen, lines excluded one by one); `resolve` adds `\n` after a side's last line when lines follow; `encode` of an edit: CRLF if the file had any, ISO-8859-1 when not UTF-8; `hasConflictMarkers`: a line starting with `<<<<<<<` or `>>>>>>>` |
| `ui/diff/ConflictResolver.kt` | per-line checkboxes, "use current/incoming/both", preview, editing only once every block is decided, checkboxes locked while edited, "Discard edits", "Mark as resolved" disabled with markers |
| `data/.../WriteConflictResolutionGitAction.kt` | writes the file, `git add`, then `git checkout` of the path (applies EOL conversion): no freshness check, not reproduced |
| `domain/.../ConflictFileTest.kt` | multi-block, order, line picking, EOF, CRLF/Latin-1, markers |

Differences kept on purpose:

- **Neither** exists and is a decision ("remove both sides"); Kotlin has no such choice and treats a block with no side
  as undecided. Unticking the last kept line makes a block undecided again, as in Kotlin, never "neither".
- Both sides are kept in an explicit order (two buttons) instead of the click order; picking lines one by one keeps the
  Kotlin rule (a side that starts being kept goes after the other).
- An edit of a file that is not UTF-8, mixes line endings or has a lone `\r` is refused (Kotlin re-encodes to
  ISO-8859-1 or forces CRLF everywhere, which can change bytes the user did not touch). Block choices still resolve
  those files byte for byte.
- Markers: also `|||||||` (diff3 base marker), and only when followed by a space or the end of the line, so
  `<<<<<<<x` or `a <<<<<<< b` are text; `=======` alone stays text (Markdown underline), as in Kotlin.
- Writing goes through a snapshot token, `index.lock` and an exclusive file handle (below), not `write` + `add` +
  `checkout`.

## Reconstruction algorithm

1. `git ls-files --stage -z -- <path>` (literal pathspec, path bytes): modes and object ids of stages 1, 2, 3.
2. `git cat-file blob` of each stage, capped at 512 KiB (`MAX_GIT_STDOUT_BYTES`, as the whole-side preview).
3. `git diff --no-ext-diff --no-textconv --text --no-color --histogram --no-indent-heuristic --unified=0
   --inter-hunk-context=0 <base> <side> --` for current and incoming (blob ids, so no path, no attribute, no
   textconv; `GIT_DIFF_OPTS` removed). Only the `@@ -a,b +c,d @@` headers are read; the edits are then checked
   against the blobs (every line outside an edit must be byte-identical on both sides), so a diff that does not
   match is refused, never trusted. Without a base, a side is one insertion.
4. `merge` (Rust, about 50 lines): edits of both sides that overlap or touch (one ending where the other starts, or two
   insertions at one place) form a region, as in Git's `xdl_merge` and JGit's `MergeAlgorithm`. A region changed by
   one side, or by both identically, is common; otherwise it is a conflict block, minus the lines both sides start or
   end it with (they become common).
5. Lines keep their bytes and line endings. The page gets them as text (`from_utf8_lossy`, display only); the result
   is always rebuilt in Rust from the blobs and the choices.

### Comparison with Kotlin (JGit 7.7.0, HistogramDiff) on the same fixtures

`docs/gm80/JGitBlocks.java` runs JGit `MergeAlgorithm` exactly as `GetConflictFileGitAction` does (same JGit version
as the Kotlin build, `7.7.0.202606012155-r`); `prints_blocks_for_the_jgit_comparison` (ignored test) prints the Rust
blocks of the same 11 fixtures in the same format, and the number of conflicts Git's own merge wrote in the worktree.
Outputs: `docs/gm80/blocks-jgit.txt`, `docs/gm80/blocks-rust.txt`.

Result: **identical blocks on all 11 fixtures** (two blocks, touching changes, three blocks, line picking, EOF with and
without a final newline, CRLF, add/add with common ends or a common middle, common first line inside a block, same
change on both sides next to a conflict), once consecutive Kotlin `Common` chunks are read as one (Kotlin emits one
per JGit chunk; Rust merges them). This includes the trimming of common lines at the edges of a conflict, which JGit
does too ("same first line in block").

Differences with **Git's worktree markers** (not with Kotlin), visible in `blocks-rust.txt`: Git's `xdl_merge` (level
`ZEALOUS_ALNUM`) merges conflicts separated by few lines into one marker block ("touching changes": 2 blocks here and
in Kotlin, 1 in the worktree; "three blocks": 3 vs 1), and refines inside a conflict (add/add with a common middle
line: 1 block here and in Kotlin). The blocks therefore can be smaller and more numerous than the markers the user sees
in an editor; resolving them gives the same choices with finer control.

## Choice model

- Per block: `null` (undecided) or `{ current: [line indices], incoming: [line indices], incoming_first }`.
  Both lists empty = **Neither**: a decision. Rust refuses a resolution with any `null`, any index out of range, or
  indices that are not strictly increasing ("Invalid block choice").
- Buttons per block: Current, Incoming, Current then incoming, Incoming then current, Neither (`aria-pressed`), plus a
  checkbox per line of each side. The label reads Undecided, Current, ..., Neither (both sides removed), Selected lines.
- Preview: common lines, kept lines (highlighted), and a placeholder per undecided block; recomputed on every choice in
  the page (`resultText`, same rule as Rust's `join`: a line without a line ending gets the file's line ending when
  another line follows). Nothing is sent to Rust before the confirmation.
- Edit: available once every block is decided and the file is editable; the text area starts from the preview. While
  edited, every block control is disabled (a note says why), so a click can never overwrite the text; **Discard edits**
  returns to the block choices. Rust encodes the text with the file's line ending (`\r\n` if every line of the three
  versions ends with CRLF, else `\n`).
- Markers: the page disables Apply and shows a `role="alert"` with the line; Rust checks the final bytes again, for
  block results too (a version that itself contains a marker line cannot be resolved by blocks; use whole-side).
- Choices and edits are kept per file (`conflictDraftsRef`) when the user opens another diff, goes back to history or
  reloads; choices come back only when the blocks are identical, the edited text always. Window-focus refreshes never
  touch the resolver. A successful write drops the draft.

## Snapshot token and write strategy

`get_conflict_blocks` returns a token, plain text:

```
gm80-v1
root <open repository root>
path <path bytes, hex>
stage0..stage3 <mode> <object id> | -
worktree <size> <object id of the exact bytes (git hash-object --no-filters, not written)>
attr filter|merge|text|eol|ident|working-tree-encoding <value>
```

`apply_conflict_blocks(token, resolution, stage)` (serialized with the other index writers by `AppState.mutation`,
limited to the open repository by `in_open_repository`):

1. Reads everything again (`read_conflict`) and compares the new token with the page's: any difference (file edited,
   stage changed, attribute changed, other repository, file replaced by a link) refuses with "The conflict changed since
   it was shown ... Nothing was written; reload the conflict". The page's token is never trusted: it only has to equal
   the one Rust computes now.
2. Rebuilds the blocks from the fresh blobs and builds the result bytes from the choices (or encodes the edit), checks
   markers. With `stage`, refuses a split index (`git rev-parse --shared-index-path`).
3. Creates `.git/index.lock` exclusively (`create_new`), as Git does. If it exists, refuses ("another Git process is
   using the index") and never removes it.
4. Under the lock, reads the stages again: no well-behaved Git process (CLI, VS Code's Git, GitMiro) can change them
   until the lock is gone.
5. Writes the result as a blob (`git hash-object -w --no-filters --stdin`) and gets its checkout form from Git itself
   (`git cat-file --filters --path=<path>`: `core.autocrlf`, `eol`, `working-tree-encoding`, `ident`).
6. Opens the file for read and write (on Windows with `FILE_SHARE_READ` only and `FILE_FLAG_OPEN_REPARSE_POINT`),
   refuses a link or a folder, reads it and compares the bytes with those of step 1; then writes in place, truncates,
   `fsync`. A write error after it started puts the previous bytes back (best effort) and says where the resolution is.
7. Without `stage`: removes the lock; the conflict stays in the index ("Write file only").
   With `stage`: copies the index, runs `git update-index -z --index-info` on the copy (`GIT_INDEX_FILE`) to make the
   blob the only (stage 0) entry, checks the copy's stages, renames it over the index, removes the lock. The staged
   content is the blob of step 5, never re-read from the worktree; no `git add` runs.
8. Returns the new status.

### Staging and confirmation

Nothing is written before the modal confirmation. It focuses **Cancel**; Escape cancels; it states the path, the
number of lines, CRLF when relevant, that **Write and stage** stages the file (conflict resolved in the index) and that
**Write file only** leaves the conflict in the index, and that nothing is written if the conflict changed.

## Refused or dedicated cases

| Case | Behavior |
|---|---|
| Binary (NUL in a version) | refused, whole-side only |
| A version over 512 KiB, or the worktree file over 2 MiB | refused, whole-side only |
| Symbolic link (mode 120000 in a stage) | refused, whole-side only |
| Gitlink / submodule (160000) | refused, whole-side only |
| Both deleted, modify/delete, added by one side (stage 2 or 3 missing) | refused, whole-side only |
| Add/add (no stage 1) | supported, empty base |
| Executable bit: one side changed it | supported, that side's mode is staged (merge rule); both changed it differently: refused |
| `filter` attribute (Git LFS, clean/smudge) | refused, whole-side only |
| `-merge` / `binary` attribute | refused, whole-side only |
| Not UTF-8 | blocks supported, exact bytes; shown with replacement characters; edit refused |
| CRLF only | blocks and edit (edit re-encoded with CRLF) |
| Mixed endings, lone `\r` | blocks supported, exact bytes per line; edit refused |
| No newline at end of file | kept; a newline is added only between two lines when a side's last line is followed |
| `core.autocrlf`, `eol`, `working-tree-encoding`, `ident` | blobs and result in repository form; the file is written in Git's checkout form; the index gets the repository form |
| Worktree file missing, a link, a folder, or reached through a link/junction | refused (GM-78 path walk) |
| File, stages or attributes changed since the view | refused before any write, then under the lock |
| File no longer in conflict | refused ("no longer in conflict") |
| `index.lock` present | refused, lock left as is |
| Read-only file, permission denied, file open by a program that denies sharing | refused, nothing written (index and file unchanged; the lock is removed) |
| Split index | staging refused before anything is written; "Write file only" works |
| Invalid IPC path (empty, NUL, `..`, outside, not in conflict) | refused |

Nothing ever falls back to a whole-file action.

## Concurrency guarantees and limits

What is guaranteed:

- A resolution is written only if the stages, the file bytes and the attributes equal those the page was built from.
- The index part is a compare-and-swap against every process that honors `index.lock` (Git, libgit2, VS Code through
  Git): the stages are checked while GitMiro holds the lock, and the new index replaces the old one by rename while it
  still holds it.
- On Windows, from the moment the file is opened until the write is flushed, no other program can write, replace,
  rename or delete it (no write or delete sharing): an editor saving at that moment gets a sharing error, not a lost
  write. Inside GitMiro, writers are serialized by `AppState.mutation`.
- Staging never reads the worktree: what is staged is exactly the confirmed result.

Limits (not hidden):

- The index and the file are **not** one atomic transaction: the file is written, then the index is replaced. If the
  index step fails (e.g. a reader holding the index without delete sharing on Windows), the file holds the resolution
  and the conflict stays in the index; the error says "written to the file but not staged". Reloading and staging again
  works (tested).
- Between step 1 (token) and step 6 (byte comparison) another program may change the file; step 6 catches it. On
  Linux/macOS, locks are advisory: between the byte comparison and the end of the write (microseconds), a program that
  does not take part could still write; that write would be overwritten. A parent folder replaced by a link between the
  path walk and the open is not detected on Unix (no `O_NOFOLLOW`/`openat` walk in std).
- A process that ignores `index.lock` can change the index meanwhile; Git CLI offers no stronger primitive.
- A crash in the middle of the in-place write can leave a partial file; the conflict is then still in the index
  (`git checkout -m -- <path>` writes the markers again) and the resolution blob is in the object database. A crash
  while the lock is held leaves `.git/index.lock`, as an interrupted Git does.
- Refusals after step 3 can leave one unreferenced blob (the result) in the object database; `git gc` prunes it.

## Tests

Rust (`conflict_blocks_tests.rs`, real merges in throwaway repositories). Each refusal compares, before and after: the
`.git/index` bytes, `ls-files --stage`, `count-objects`, every worktree file, and `--no-optional-locks status`.

| Area | Tests |
|---|---|
| Blocks | two separate blocks staged with different sides (file, stage 0 blob, status, neighbour, no lock left); touching changes form one block, a common line keeps two apart; three blocks: both in each order and neither, written only (stages kept, still conflicting); single lines from both sides; add/add against an empty base; two files, one resolved, the other untouched |
| Text | edit by hand; markers `<<<<<<<`, `>>>>>>>`, `|||||||` refused, `=======` alone accepted; no newline at end (both sides, one side); CRLF blocks and edit; `core.autocrlf=true` (LF staged, CRLF written, status clean); Latin-1 bytes kept, edit refused; mixed endings: blocks only |
| Refused, nothing changed | undecided block, wrong block count, unsorted, duplicate or out-of-range lines; worktree edited after reading; incoming stage replaced after reading; file resolved meanwhile (`git add`); token of another repository; `index.lock` present (left in place, then the write works once removed); split index (staging refused, write only works); symbolic link replacing the file; invalid IPC paths (empty, NUL, `../`, not in conflict, missing) |
| Refused, index and file unchanged | read-only file (permission denied, no lock left) |
| Unsupported, whole-side still works | binary, over 512 KiB, modify/delete, `filter=lfs`, `-merge`; symlink, gitlink and both-deleted index entries |
| Partial failure (Windows) | index held without delete sharing: file written, stages kept, no lock or index copy left, "written but not staged"; a fresh read then stages it |
| Pure | marker shapes, merge of overlapping/touching/identical edits, hunk ranges, line joining |

Frontend (`tests/conflict-blocks.test.mjs`, node:test): whole choices and order (Kotlin `ConflictFileTest` file),
neither vs undecided, line picking and order, empty side, markers, edit text, draft restore.

Results on the final code:

| Check | Windows 11 (reference) | WSL2 Ubuntu (Git 2.43) |
|---|---|---|
| `npm test` | 33/33 | not run |
| `npm run build` | ok | not run |
| `cargo fmt --check` | ok | not run |
| `cargo clippy --all-targets -- -D warnings` | ok | not run |
| `cargo test` | 121 passed, 1 ignored (the JGit evidence printer); the symbolic link test skips itself (no Developer Mode) | 120 passed, 1 failed, 1 ignored: the failure is the known GM-70 clone test that fails on Git 2.43's wording (unrelated, failed before GM-80); all 27 GM-80 tests pass, the symbolic link test included |

### Real application (Windows 11, release exe, WebView2)

`docs/gm80/e2e-conflicts.mjs` launches the release build with an isolated WebView2 profile and global Git config,
drives it over the DevTools protocol with real key events, and checks files and index with Git after each step.
Result: **44/44** (`docs/gm80/e2e-result.txt`), screenshots in `docs/gm80/screenshots/`:

1. A merge with three conflicting files; `conflict.txt` has three blocks: Keep current / Keep incoming still shown,
   "3 of 3 blocks left to resolve", Apply disabled.
2. Enter on a block button, Tab to the next, Space on a line checkbox; the preview follows; file and stages unchanged.
3. Neither removes both sides and counts as decided.
4. Edit result focuses the text area, block buttons are disabled, a typed `<<<<<<<` line raises an alert and disables
   Apply; Discard edits returns to the choices with the focus on Edit result; the final edit writes nothing yet.
5. The confirmation opens on Cancel; Escape closes it, focus back on Apply, nothing written; Write and stage writes the
   edited text, stage 0 holds exactly it, the status lists it as staged, focus on the commit message, the other
   conflicts and the neighbour file untouched, no `index.lock` left.
6. `external.txt`: while the confirmation is open, another program rewrites the file; Write and stage is refused with
   an alert, the external content and the stages are kept, focus on Reload conflict, choices kept; Reload keeps them
   (identical blocks); Write file only then writes the file and keeps stages 1/2/3 (still conflicting).
7. The resolver in Light, Dark, Dark Blue and Custom (Kotlin README theme), choices kept across theme changes.

Not run: the real app on macOS or Linux (no display here); the Unix-only paths are covered by `cargo test` in WSL.
