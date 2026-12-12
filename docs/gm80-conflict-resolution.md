# GM-80: resolving Git conflicts by blocks, with preview and edit (T5.1.4)

Task GM-80 (US5.1 / GM-38). Code: `src-tauri/src/conflict_blocks.rs` (engine, IPC logic),
`src-tauri/src/conflict_blocks_tests.rs`, two commands in `src-tauri/src/lib.rs`, `src/conflict-blocks.ts` (choices and
preview), `src/ConflictResolver.tsx` (UI), `src/App.tsx` (integration), `tests/conflict-blocks.test.mjs`. Evidence:
`docs/gm80/` (JGit comparison, real-app driver, screenshots).

The whole-side resolution (`resolve_conflict_file`: Keep current / Keep incoming) stays on screen above the block
resolver. Since GM-81 it has the same guarantees (confirmation, snapshot token, backup, staging through `index.lock`):
see [Whole-side resolution (GM-81)](#whole-side-resolution-gm-81).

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
- Writing goes through a snapshot token, `index.lock`, an exclusive file handle and a durable backup of the file's bytes
  (below), not `write` + `add` + `checkout`.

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
   (`git cat-file --filters --path=<path>`: `core.autocrlf`, `eol`, `working-tree-encoding`, `ident`). Prepares the
   backup: creates its folder and its description (every Git call of the backup is made here, before the file is
   opened).
6. Opens the file for read and write (on Windows with `FILE_SHARE_READ` only and `FILE_FLAG_OPEN_REPARSE_POINT`),
   refuses a link or a folder, reads it and compares the bytes with those of step 1. Then backs up the bytes just read
   through that handle and reads the backup back (next section): any failure refuses with "Could not back up the file
   ...; nothing was written", before the file or the index is touched. Then writes in place, truncates, `fsync`. A
   write error after it started puts the previous bytes back (best effort) and names the resolution blob and the
   backup.
7. Without `stage`: removes the lock; the conflict stays in the index ("Write file only").
   With `stage`: copies the index, runs `git update-index -z --index-info` on the copy (`GIT_INDEX_FILE`) to make the
   blob the only (stage 0) entry, checks the copy's stages, renames it over the index, removes the lock. The staged
   content is the blob of step 5, never re-read from the worktree; no `git add` runs.
8. Returns the new status.

## Backup of the replaced bytes

Why: the snapshot token only proves the file did not change **since it was shown**. A file the user had already partly
fixed by hand (in VS Code, say) before opening the resolver reads the same at apply time, and the resolution, rebuilt
from the index stages, replaces those edits. Every resolution by blocks therefore keeps the exact bytes it replaces.

Where: `git rev-parse --path-format=absolute --git-path gitmiro/conflict-backups`, i.e. `.git/gitmiro/conflict-backups/`
for a main working tree and `.git/worktrees/<name>/gitmiro/conflict-backups/` for a linked worktree (where `.git` is a
file; tested). Never in the working tree, and never in the old Kotlin/Gitnuro folders. Git does not track, list or
stage anything in the Git directory (tested: `status --porcelain --untracked-files=all --ignored`, `ls-files --stage`,
the app's status lists).

What, per resolution (`<id>` = `<UTC time, ISO 8601 basic>-<process id>-<counter>`, e.g.
`20261212T134557.129Z-45212-2`, so names sort by time):

- `<id>.orig`: the file's exact bytes before the resolution (whatever they hold: markers, edits, bytes that are not
  UTF-8, NUL), as read through the opened handle after the byte check.
- `<id>.txt`: the description, one `key value` per line:

```
gitmiro-conflict-backup 1
id 20261212T134557.129Z-45212-2
created 20261212T134557.129Z
repository <repository root, escaped>
path edited.txt                  (display, escaped)
path-hex 6564697465642e747874    (the Git path bytes, lossless)
size 111
object <git hash-object --no-filters of the .orig bytes>
written-object <git hash-object --no-filters of the bytes GitMiro writes>
action write-and-stage | write-only
```

How it is written (`Backup::prepare`, `Backup::save`, `write_new` in `conflict_blocks.rs`):

1. Before the file is opened: the folder is created (Unix: `0700`; refused if it is a link, not a folder, or readable
   by group or others), the id and the description are computed (`rev-parse`, two `hash-object` without `-w`).
2. After the byte check, for `.orig` then `.txt`: a new temporary file `<name>.tmp` (`create_new`, Unix mode `0600`),
   the bytes, `fsync`, then a **hard link** to the final name, which fails if the name exists (a rename would
   replace it); the temporary file is then removed. A published name therefore only ever holds complete, flushed
   bytes, and the `.txt`, published last, marks a complete backup. On Unix the folder is `fsync`ed after the links.
3. Both files are read back and compared with the bytes; then the working tree file is written.

Any failure in 1-3 refuses the resolution with nothing written to the file or the index (tested for each). A name
collision cannot replace an earlier backup (exclusive link; tested). A file system without hard links (FAT, some
network shares) refuses the resolution rather than write without a backup. Error messages name the backup path and
id, never file content. A git blob alone is not used as the backup: unreferenced, `git gc` would prune it.

Kept until deleted by hand: GitMiro never deletes a backup, not even after a successful resolution, since the edits it
holds may be found missing only later. Each backup is at most the 2 MiB working tree limit. Cleaning up: delete the
`<id>.orig`/`<id>.txt` pairs no longer needed (a `*.tmp` is an unfinished backup left by a crash and holds no complete
data), or the whole `gitmiro` folder.

The success message says "Its previous content is backed up in gitmiro/conflict-backups in the Git folder"; the
confirmation dialog says the same before writing; failures after the backup name it.

### Restoring a backup

No interface; with Git and a shell, in the repository (Git Bash shown; PowerShell works the same with `Select-String`
and `Copy-Item`):

```bash
dir=$(git rev-parse --path-format=absolute --git-path gitmiro/conflict-backups)
grep -l '^path edited.txt$' "$dir"/*.txt            # the backups of that path, oldest first (or match path-hex)
cat "$dir/<id>.txt"
git hash-object --no-filters "$dir/<id>.orig"        # 1. integrity: must print the `object` line
cp "$dir/<id>.orig" /tmp/edited.before-gitmiro       # 2. restore to a separate place, compare or merge by hand
git hash-object --no-filters -- edited.txt           # 3. put it back in place only if this prints `written-object`
cp "$dir/<id>.orig" edited.txt                       #    (the file still holds exactly what GitMiro wrote)
```

Step 3 keeps a restore from causing a second loss: if the file changed since GitMiro wrote it, copy the backup
elsewhere and merge by hand. Putting the old bytes back does not touch the index: after "Write and stage", the
resolution stays staged until the user stages again. The tests and the real-app driver run exactly this procedure.

### Interruption while writing

- Before the backup is published (crash or error while writing it): nothing was written to the file or the index; an
  incomplete `<name>.tmp` may stay, never under a published name, and is not a backup.
- After the backup, during the in-place write: an error puts the previous bytes back from memory; a crash can leave
  the file part new, part old. The backup then holds the exact previous bytes (its `written-object` no longer matches
  the file), the conflict is still in the index (`git checkout -m -- <path>` writes the markers again) and the
  resolution blob is in the object database. A crash while the lock is held leaves `.git/index.lock`, as an
  interrupted Git does.
- After the write, if staging fails: the file holds the resolution, the conflict stays in the index, the error says
  "written to the file but not staged ... backed up as <path>".

### Staging and confirmation

Nothing is written before the modal confirmation. It focuses **Cancel**; Escape cancels; it states the path, the
number of lines, CRLF when relevant, that **Write and stage** stages the file (conflict resolved in the index) and that
**Write file only** leaves the conflict in the index, that nothing is written if the conflict changed, and that the
file's current content is backed up first.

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
| File with other hard links (Unix) | refused, nothing written: a write in place would change its other names too (GM-81 review). On Windows std reads no link count: not detected (limit) |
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
- The bytes a resolution replaces (edits made by hand before the resolver opened included) are durably backed up and
  read back before the file is written, for "Write and stage" and "Write file only" alike.

Limits (not hidden):

- The index and the file are **not** one atomic transaction: the file is written, then the index is replaced. If the
  index step fails (e.g. a reader holding the index without delete sharing on Windows), the file holds the resolution
  and the conflict stays in the index; the error says "written to the file but not staged". Reloading and staging again
  works (tested).
- Between step 1 (token) and step 6 (byte comparison) another program may change the file; step 6 catches it. On
  Linux/macOS, locks are advisory: between the byte comparison and the end of the write (the backup's file writes and
  `fsync`s, then the write: milliseconds), a program that does not take part could still write; that write would be
  overwritten. The backup holds the bytes of the comparison, not that late write. A parent folder replaced by a link between the
  path walk and the open is not detected on Unix (no `O_NOFOLLOW`/`openat` walk in std).
- A process that ignores `index.lock` can change the index meanwhile; Git CLI offers no stronger primitive.
- A crash in the middle of the in-place write can leave a partial file (the write is in place, not a rename, to keep
  the Windows exclusive handle); the previous bytes are then in the backup (see "Interruption while writing").
- Backups: durability relies on `fsync` of each file and, on Unix, of the folder. On Windows the folder itself is not
  flushed (std cannot open a folder for that); the hard link is an NTFS metadata change, journaled. The read back
  after writing may come from the OS cache, not the disk. On Windows the folder inherits the access rights of the Git
  directory (no Windows ACL API without a new dependency); those already guard every committed version of the file, but
  GitMiro does not narrow them. On Unix it is `0700`/`0600` and refused otherwise; a process of the same user (or root)
  can read or delete backups on every system.
- No guarantee holds against a process that bypasses the file sharing modes, `index.lock` or the file system's rights.
- (Until GM-81, the whole-side resolution ran `git checkout --ours/--theirs` then `git add` with no backup; see the
  next section.)
- Refusals after step 3 can leave one unreferenced blob (the result) in the object database; `git gc` prunes it.

## Whole-side resolution (GM-81)

Code: `src-tauri/src/conflict_side.rs`, tests `conflict_side_tests.rs`, dialog in `src/App.tsx`. Before GM-81,
Keep current / Keep incoming ran `git checkout --ours|--theirs` (or `git rm --force` for a deleted side) then `git add`:
edits made by hand before were replaced without a backup, without a confirmation and without a freshness check, and
`git add` of a submodule staged its checked-out commit rather than the chosen one.

Flow:

1. The conflict diff (`get_file_diff`) carries a token in its `snapshot` field (`gm81-v1`, same layout as the GM-80
   token, no attributes): the four stages, and the working tree entry, read without following links:
   `missing`, `file <100644|100755> <size> <object id>` (`git hash-object --no-filters -- <file>`: Git reads the file,
   nothing is held in memory, no size limit), `symlink <target, hex>`, `folder`, or `blocked` (a link or a file on the
   way, as GM-78 walks it, or a special file). Reading it writes nothing. When the file cannot be read (permission
   denied, locked without read sharing) the diff still shows both sides, without a token: Keep is disabled and a note
   says why.
2. Keep current / Keep incoming opens a modal confirmation on **Cancel** (Escape presses it). It names the side and the
   path, says whether the file is replaced or deleted (or, for a submodule, that only the recorded commit changes),
   that the result is staged, that nothing is changed if the conflict changed, and that whatever stands at the path is
   first moved to `gitmiro/conflict-backups`. The token is the one of the diff the dialog was opened on: a window
   focus refresh meanwhile does not renew it.
3. `resolve_conflict_file(side, token)` (serialized by `AppState.mutation`) reads everything again and refuses on any
   difference ("The conflict changed since it was shown ... Nothing was changed; reload the conflict"; the page shows
   it on the diff with **Reload diff**). It then refuses, with nothing changed: a `blocked` entry; a folder where a file
   or link would go or would be deleted (GitMiro never replaces or deletes a folder); a file where a submodule folder
   goes; an unknown index mode; a split index.
4. Creates `index.lock` (refused if present, never removed), reads the stages again under it, and writes the chosen
   entry (mode and object id of stage 2 or 3) as the only stage 0 entry into a copy of the index (`update-index
   --index-info` with `GIT_INDEX_FILE`), or removes the path from the copy when that side deleted it
   (`update-index --force-remove`, valid for SHA-1 and SHA-256 repositories); the copy is checked.
5. When a file or link stands at the path: prepares the backup description (`kind`, `mode`, `size`, `object`,
   `written-object`: the object id of what Git will write, computed by piping `cat-file --filters --path=<path>` into
   `hash-object`, or the blob for a link, or `-` for a deletion; `action keep-current|keep-incoming`), then **moves**
   the entry into the backup folder as `<id>.orig` (a rename: the entry itself, never copied, never overwritten; a link
   is moved as a link). On Windows the rename fails while another program has the file open without delete sharing:
   refused, nothing changed. The moved entry is read again (kind, mode, object id): if it is not the one the token
   described (written between the check and the move) it is put back and the resolution refused. Then the folder is
   flushed (Unix) and `<id>.txt` is published and read back as in GM-80. Any failure puts the entry back.
6. Unless the side is a deletion or a submodule: `git checkout-index -- <path>` from the index copy writes the side
   exactly as a checkout does (filters, end of line, executable bit, a link or, with `core.symlinks=false`, a file
   holding the target). Without `-f` it refuses to write over anything: something created at the path in between is
   never replaced. On failure the entry is put back.
7. Renames the copy over the index while still holding the lock, removes the lock, returns the status.

No case falls back to `git checkout --ours/--theirs`, `git rm` or `git add`.

| Case | Behavior |
|---|---|
| Text or binary file, any size | moved to the backup, side checked out, staged |
| Edits made by hand before the diff was opened | in the backup (`<id>.orig`), byte for byte |
| File, stages changed after the diff was opened (edited, deleted, replaced by a folder, stage rewritten, resolved elsewhere) | refused, nothing changed |
| Side deleted the file (modify/delete) | file moved to the backup (`written-object -`), path removed from the index |
| Both deleted, nothing on disk | path removed from the index; no backup (nothing replaced) |
| Symbolic link side (120000) | file or link at the path moved to the backup; Git checks the link out |
| Link in the working tree | moved as a link (`kind symlink`, `.orig` is the link); its target is never touched |
| Submodule (160000) side, or a deleted submodule | only the index entry changes; the folder and its content are never touched; no backup |
| Folder where a file or link goes, file where a submodule goes, link or file on the way, special file | refused, nothing changed |
| `index.lock` present, split index | refused, nothing changed |
| Another program has the file open without delete sharing (Windows) | refused, nothing changed |
| Git folder on another volume than the working tree (linked worktree or `--separate-git-dir` on another drive) | refused, nothing changed, with a message that names the cause: a rename cannot cross volumes. Resolving by blocks (which copies) still works. Before GM-81 Keep worked there, without a backup |

Failures part way (each tested with an injected fault):

- Writing the backup description fails: the entry is put back, nothing changed.
- A crash after the move, before the description: the entry is complete in `<id>.orig` (moved, not copied), without a
  `.txt`; the path is empty and the conflict is still in the index. Move it back by hand (there is nothing else at the
  path). This is the one case where a `.orig` has no `.txt`.
- `checkout-index` fails: the entry is put back, nothing changed (if something now stands at the path, the error says the
  conflict is still in the index and names the backup).
- Replacing the index fails: the working tree holds the side, the conflict stays in the index, the error says "not
  staged" and names the backup; keeping the side again after a reload works (the new token covers the side's file).

Restoring: as for GM-80, `<id>.txt` names the path; for `kind file`, check `git hash-object --no-filters <id>.orig`
against `object`, and move or copy `<id>.orig` back once the path holds `written-object` (or is absent, for a
deletion). For `kind symlink`, `<id>.orig` is the link itself: move it back. The index is not changed by a restore.

Limits, beyond those of GM-80: after **Reload diff**, the new token comes with the reloaded diff a moment after the
error is cleared; a Keep confirmed in that moment is refused again as stale (nothing changed). `put_back` checks that the path is empty, then renames (std has no rename that refuses to
replace): a file created at the path in those microseconds would be replaced. On Unix a parent folder replaced by a
link between the walk and the move is not detected (as GM-80). After the swap the index entry has no stat data; the
next `git status` re-reads the file, as after `update-index --index-info`.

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
| Backup, edits made before reading | `backs_up_edits_made_by_hand_before_the_conflict_was_shown`: five hand edits made before `get_conflict_blocks` (kept and removed markers with personal text, CRLF with Latin-1 bytes, no final newline, NUL bytes, empty), resolved alternately with Write and stage / Write file only; result and stages checked; exactly one backup found by the documented procedure, integrity checked with `git hash-object --no-filters`, restored to a temporary file and compared **byte for byte** with the edited file; not in status (untracked, ignored) or the index; in-place restore allowed only while `written-object` matches, then the file holds the edit again |
| Backup location | linked worktree (`.git` is a file): two resolutions, two backups under `.git/worktrees/linked/gitmiro/conflict-backups`, each restored exactly, nothing in the main worktree's folder |
| Backup refused, nothing changed | backup folder cannot be created (a file in its place); folder not writable (Windows: `icacls /deny` Everyone add-file; Unix: `0500`); Unix folder readable by others (`0755`: "not private"; then files are `0600`); backup write fails halfway (temporary file removed); another program has the file open for writing (Windows: refused before any backup). Every refusal in this file also checks that the backup folder did not change |
| Backup, simulated faults | deterministic fault points (`FAULT`, tests only). A "crash" is a panic at that point: the error handling after it does not run, but destructors do (the index lock is removed, unlike a real crash); no real crash was run. Crash while writing the backup: incomplete `.orig.tmp` left, nothing published, nothing else changed, the next resolution works. Error after the backup, before writing: file and index unchanged, backup restorable. Error halfway through the write: previous bytes put back, backup restorable. Crash halfway through the write: file left partial, conflict still in the index, `written-object` does not match, backup restorable exactly. Staging fails after the write: file written, stages kept, no lock, backup restorable. Name collision: `write_new` never replaces an existing name |
| Pure | marker shapes, merge of overlapping/touching/identical edits, hunk ranges, line joining, backup times (UTC, leap day) |

Frontend (`tests/conflict-blocks.test.mjs`, node:test): whole choices and order (Kotlin `ConflictFileTest` file),
neither vs undecided, line picking and order, empty side, markers, edit text, draft restore.

Results on the final code (with the backup fix):

| Check | Windows 11 (reference, rustc 1.94) | WSL2 Ubuntu (Git 2.43, newer rustc) |
|---|---|---|
| `npm test` | 33/33 | not run |
| `npm run build` | ok | not run |
| `cargo fmt --check` | ok | ok |
| `cargo clippy --all-targets -- -D warnings` | ok | 2 errors from lints of the newer toolchain (`chunks_exact_to_as_chunks` in `attributes`, `byte_char_slices` in `conflict_marker_line`), both on GM-80 code that predates the backup fix; none on the backup code. Not changed here |
| `cargo test` | 133 passed, 1 ignored (the JGit evidence printer); 40/40 GM-80 tests run; the symbolic link test skips itself (no Developer Mode) | 132 passed, 1 failed, 1 ignored: the failure is the known GM-70 clone test that fails on Git 2.43's wording (unrelated, failed before GM-80); 39/39 GM-80 tests pass (the Unix set: symbolic link and folder-mode tests included, Windows-only ones excluded) |

### Real application (Windows 11, release exe, WebView2)

`docs/gm80/e2e-conflicts.mjs` launches the release build with an isolated WebView2 profile and global Git config,
drives it over the DevTools protocol with real key events, and checks files and index with Git after each step.
Result: **62/62** (`docs/gm80/e2e-result.txt`), screenshots in `docs/gm80/screenshots/`:

1. A merge with four conflicting files; `conflict.txt` has three blocks: Keep current / Keep incoming still shown,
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
   (identical blocks); Write file only then writes the file and keeps stages 1/2/3 (still conflicting). The refused
   write made no backup; Write file only made one, restored exactly to the externally written content.
7. The resolver in Light, Dark, Dark Blue and Custom (Kotlin README theme), choices kept across theme changes.
8. `edited.txt`, partly fixed by hand **before GitMiro starts** (the first marker and the current side kept, the rest
   replaced by personal text with a byte that is not UTF-8, a `>>>>>>>` line kept): its two blocks come from the index
   stages; choices by Enter write nothing; the confirmation opens on Cancel and mentions the backup; Tab, Tab reaches
   Write and stage, Enter; the activity says the previous content is backed up; the file and stage 0 hold the chosen
   blocks; one backup (`write-and-stage`, 111 bytes), integrity checked with `git hash-object --no-filters`, restored
   to a temporary file **equal byte for byte** to the hand-edited file; `written-object` matches the file; no backup in
   `git status --ignored`, the index or the app's status lists; no `index.lock` left.

Not run: the real app on macOS or Linux (no display here); the Unix-only paths are covered by `cargo test` in WSL.
