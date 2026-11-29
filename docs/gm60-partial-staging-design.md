# GM-60: partial staging design (hunks and lines, US3.4)

Task GM-60 (T3.4.1, parent US3.4 / GM-34). Date: 2026-11-28. Branch `feat/GM-34-partial-staging`, based on `main` at
`b96a967e` (PR #7). Design only: no production code. GM-73 (hunks) and GM-74 (lines) implement it; GM-75 builds the
React view; GM-76 validates parity and holds the only Code Review and Ponytail Review of the Story.

## 1. Decision in one paragraph

Rust re-runs a pinned `git diff` of one file at action time, parses it into hunks and lines, checks that its header
(blob ids and modes) still equals the one the page displayed, builds a filtered unified patch from the selected line
indices, and applies it with `git apply --cached` (stage) or `git apply --cached -R` (unstage), fed on stdin, in one
Git call. The page only ever sends a path, a group, the header it saw and line indices; it never sends patch text. The
worktree is never written. Anything the matrix in section 6 does not list as supported is refused with a message,
never turned into a whole-file stage.

## 2. Current code this builds on (`src-tauri/src/lib.rs` at `b96a967e`)

| Piece | Reused as is |
|---|---|
| `git_command`, `git_in`, `execute`, `execute_ok`, `Collect { input, .. }` | Spawn Git without a shell or console, feed the patch on stdin, cap output, 120 s timeout, kill tree |
| `AppState.mutation` via `in_open_repository(.., mutates: true, ..)` | Serializes every GitMiro index writer (stage, unstage, resolve, commit) |
| `AppState::open_root` | Commands only act on the open repository |
| `check_git_path`, `git_path_os_string`, `StatusEntry.path_bytes` | Byte path identity; Windows refuses non-UTF-8 paths as today |
| `repository_status`, `file_diff`, `conflict_stages` | Entry lookup, conflict and gitlink detection |
| `stage_status_path`, `unstage_status_path` | Whole-file actions stay unchanged and remain the explicit fallback the user picks |

`file_diff` currently returns the raw patch as `Option<String>`, shown in a `<pre>`, from a diff that is not pinned
(no `--full-index`, no algorithm or inter-hunk pin). GM-73 moves it onto the single pinned-diff helper of section 4,
the same one `apply_diff_selection` re-runs; GM-75 switches the view to hunks and can then drop `patch`.
Accepted until then: the raw header shown in the `<pre>` now has full blob ids and, whatever `core.quotePath` says,
non-ASCII names quoted in octal (`"b/caf\303\251.txt"`).

## 3. Prerequisites GM-56 and GM-58

Evidence: `cargo test` on `b96a967e` (Windows 11, Git 2.51.0.windows.1, 2026-11-28): 46 passed, 0 failed. The
item-by-item matrices are on the GM-56 and GM-58 Notion pages.

- GM-56 (runner contract): what partial staging needs (stdin input, timeout, output cap, mutation lock) is covered and
  tested; typed errors, progress, generic cancellation and the Unix kill tree outside clone are not. Owner decision
  (2026-11-28): closed as superseded.
- GM-58 (porcelain fixtures): `-z` parsing, byte paths and conflicts are tested; a real rename, unusual names in a real
  repository and a clean repository are not. Owner decision (2026-11-28): GM-60 no longer depends on it (the link made
  a loop through GM-73); GM-73 adds those fixtures (section 8).

## 4. Rust model

```rust
#[derive(Serialize)]
struct Hunk { old_start: u32, new_start: u32, lines: Vec<DiffLine> }

#[derive(Serialize)]
struct DiffLine {
    kind: LineKind,   // Context | Added | Removed
    text: String,     // the line without its '\n', '\r' included; its bytes are what the patch writes
    no_newline: bool, // followed by "\ No newline at end of file"
}

// FileDiff gains:
/// The diff header up to the first `@@`: `index <old>..<new> [<mode>]` (full ids) and mode lines. For the worktree
/// side Git prints the hash of the cleaned worktree content (E1). Compared as a whole; Rust also reads the modes from
/// it for the eligibility checks.
snapshot: Option<String>,
hunks: Vec<Hunk>,
```

Parsing rules:

- Split on `\n` only. Never `str::lines()`: it drops the `\r` that a CRLF blob keeps in the index (E4).
- A line starting with `\` attaches `no_newline` to the previous line.
- Only UTF-8 diffs get hunks (today a non-UTF-8 patch is already classified `Binary`), so `text` holds the exact bytes.
- Classify by the header modes, not by text: `160000` is a submodule, `120000` a symlink. Note: the current
  `file_diff` looks for lines starting with `Submodule `, but `--submodule=short` prints `Subproject commit <id>`
  (E16), so a gitlink is reported as `Text` today. GM-73 fixes it with the mode check. A symlink keeps the `Text`
  kind (its target is readable) but gets no hunks, so the page offers no selection on it.
- The page enables selection when `kind` is `Text` and there are hunks; every other refusal comes from the action
  (section 6). The only extra Git call on display is one `git check-attr` when a diff has hunks: a file with a
  `filter` attribute gets none (GM-75 review).

Pinned diff command (stable output whatever the repository or user config):

```
git -c diff.suppressBlankEmpty=false -c core.quotePath=true --literal-pathspecs diff [--cached]
    --no-ext-diff --no-textconv --no-color --no-relative --no-renames --submodule=short
    --full-index --unified=3 --inter-hunk-context=0 --diff-algorithm=myers --indent-heuristic
    --src-prefix=a/ --dst-prefix=b/ -- <path>
```

Untracked file: same options with `--no-index` and two paths, `-- NUL <path>` on Windows, `-- /dev/null <path>`
elsewhere (as `file_diff` does today).

`diff.suppressBlankEmpty=true` turns an empty context line into an empty output line (checked), so it is pinned too.
`core.quotePath=true` (GM-73): with `false`, a non-UTF-8 path is printed raw in the header and the diff would be
classified as binary. `GIT_DIFF_OPTS` is removed from the environment of this command: `-u<n>` there overrides
`--unified=3` (checked, GM-74 review), and a hunk without context would be anchored at the end of the file (E13).
Same blobs and modes plus pinned options give the same hunks, which is what makes indices stable.

**One helper only.** The diff the page displays (`get_file_diff`) and the diff `apply_diff_selection` re-runs must come
from the same Rust function with these options. If the display used another command (say, the repository's
`diff.algorithm=histogram`), the blob ids would still match, the snapshot check would pass, and the indices would
point at other lines: wrong lines staged, silently.

## 5. IPC contract and action algorithm

One new command, registered in `generate_handler!`; group decides the direction:

```rust
#[derive(Deserialize)]
struct HunkSelection { hunk: u32, lines: Vec<u32> } // a whole hunk = all its Added/Removed indices

#[tauri::command]
async fn apply_diff_selection(
    state: tauri::State<'_, AppState>,
    path: String,
    path_bytes: Vec<u8>,
    group: StatusGroup,          // Unstaged => stage, Staged => unstage
    snapshot: String,
    selection: Vec<HunkSelection>,
) -> Result<RepositoryStatus, String>
```

Line indices are positions in `Hunk.lines`. GM-73 (hunks) and GM-74 (lines) share this one path. The page then
reloads the diff with `get_file_diff`, as it does after a whole-file action.

Algorithm, all inside `in_open_repository(.., mutates: true, ..)`:

1. `check_git_path`; the selection names at least one line. Otherwise: "Invalid selection".
2. Re-run the shared diff helper. Like `file_diff` today, it looks the entry up in `group` ("no longer in this change
   list") and turns a conflict into `Conflict` without hunks. If the header differs from `snapshot`: "The file changed
   since its diff was shown; review it again". Then every hunk index exists and every line index exists and points
   to an `Added` or `Removed` line; otherwise "Invalid selection" (the request is wrong, the file did not change). The
   index content has not changed at this point; `git status` may have refreshed stat data in `.git/index` and run
   `post-index-change`, as any status refresh does.
3. Eligibility (section 6), from the fresh diff: modes, kind, `filter` attribute
   (`git check-attr --stdin -z filter`, path on stdin), and the direction-specific rules.
4. Build the patch (pure function, unit-tested without Git). It walks `Hunk.lines` in order and keeps a line when its
   index is in the selection set, so a repeated index has no effect and every diff line is emitted at most once:
   - Stage (forward): selected `-`/`+` kept; unselected `-` becomes context; unselected `+` dropped.
   - Unstage (applied with `-R`): selected `-`/`+` kept; unselected `+` becomes context; unselected `-` dropped.
   - Hunks left without a change are dropped.
   - Recount both sides. The index side keeps its original start (old side when staging, new side when unstaging);
     the other side's start is shifted by the line-count delta of the previous emitted hunks (E14).
   - End of file: a line flagged `no_newline` must be the last line of its side. If a kept line of that side follows
     it, refuse: "Select the end-of-file change together". `git apply` accepts that patch and glues the lines
     (E6b: `c` + `d` became `cd`).
   - Header: `diff --git a/P b/P`, `--- a/P`, `+++ b/P`, with P quoted like Git does (C-style, octal for bytes >= 0x80,
     E7). Untracked file: `new file mode <worktree mode>` and `--- /dev/null`. No `old mode`/`new mode` lines ever.
5. `git -c apply.whitespace=nowarn -c apply.ignoreWhitespace=no apply --cached [-R]` with the patch on stdin
   (`Collect { input: Some(&patch), .. }`). Without the overrides a repository's `apply.whitespace=error` rejects the
   patch and `fix` rewrites the staged bytes (E9).
6. Return `repository_status`.

The page cannot inject content: the bytes written come from Rust's own fresh diff, selected by indices validated
against it.

## 6. Supported cases (first version)

| Case | Stage lines/hunks | Unstage lines/hunks | Evidence / rule |
|---|---|---|---|
| Modified text file, regular mode (`100644`/`100755`) | Yes | Yes | E2, E3, E14 |
| Adjacent removed/added lines | Yes, each line on its own | Yes | E2 (`-l2` without `+L2`), E14 (`+L5` without `-l5`) |
| CRLF content stored as is (`autocrlf=false`) | Yes, bytes with `\r` | Yes | E4; LF context against a CRLF blob is rejected (E4b) |
| `core.autocrlf=true` / `eol` attributes | Yes, index form | Yes | E5: diff shows LF, index gets LF, worktree CRLF untouched |
| No newline at end of file | Yes with the end-of-file rule | Yes | E6a/c/d pass, E6b refused by the rule |
| Untracked file | Yes (creation patch with the selected lines) | n/a | E7 |
| Intent-to-add entry (`git add -N`) | Yes, same creation patch as an untracked file | n/a | E18: index gets the selected lines, the rest stays unstaged |
| Staged new file (not in HEAD, includes the new side of a staged rename) | n/a | Yes, unless every added line is selected | E12; unstaging all of it leaves an empty blob, not a removal (E12b): "Unstage the whole file" |
| Deleted file (worktree or index), old side of a rename | Refused | Refused | Whole-file action only |
| Mode change with content | Content only, mode unchanged | Same | Builder emits no mode lines; not tested on Windows (`core.fileMode=false`), GM-73 tests it on macOS |
| Mode-only change | Nothing to select | Same | No hunks; whole-file action |
| Binary or non-UTF-8 content | Refused | Refused | Existing `Binary` classification |
| Submodule (`160000`), symlink (`120000`) | Refused | Refused | E16: both render as text lines |
| Conflict / unmerged stages | Refused | Refused | Existing conflict resolution flow |
| Files during a merge that are not in conflict | Yes | Yes | Ordinary index entries |
| `filter` attribute set (Git LFS, custom clean/smudge) | Refused | Refused | The diff shows the cleaned form (an LFS pointer) |
| Diff over 512 KiB | Refused | Refused | `get_file_diff` already fails |
| Non-UTF-8 path | Unix only, quoted in the header | Same | Windows cannot hold such a path; `git_path_os_string` refuses it as today |

## 7. Guarantees and limits

Guaranteed:

- **Exact bytes.** Only lines from Rust's own diff of the displayed blobs reach the index; whitespace and CRLF are
  kept (E4, E9).
- **Stale page.** A header mismatch is refused before any change to the index content (a status refresh may still
  rewrite stat data, as it does today).
- **All or nothing.** One `git apply` call writes the index once (lock file then rename) and applies every hunk or
  none; a failed apply leaves the index unchanged (E8a).
- **Worktree untouched.** `--cached` only; unselected worktree lines stay (E2, E5).
- **No silent fallback** to a whole-file stage.
- **GitMiro writers serialized** by the existing mutation lock; an external Git holding `index.lock` makes the apply
  fail without change (E10).

Limits (not promised):

- **External writer between check and apply.** Git CLI has no compare-and-swap on an index entry. `git apply`
  re-validates the context under `index.lock`: a conflicting external change fails cleanly (E8a), a non-overlapping
  one is kept and the selected lines are applied at an offset on top of it (E8b, "offset 2 lines"). No external change
  is lost; the window is a few milliseconds, only reachable by another tool writing the index at that moment.
- **Kill on timeout** can leave `index.lock` behind (existing, documented on `kill_process_tree`); the index itself is
  never half-written.
- **Hooks.** Writing the index runs `post-index-change`, as `git add` does today (threat model in `git_command`).
  `git apply --cached` runs no clean/smudge filter; the worktree diff does, as it already does.

Rejected alternatives:

| Alternative | Why not |
|---|---|
| Page sends a patch | Arbitrary index content from the WebView; violates the IPC rule |
| Rebuild the blob in Rust and write it with `hash-object -w` + `update-index --index-info` (the Kotlin `HunkEdit` approach) | `update-index` overwrites the entry blindly: an external change made after the check is lost. `git apply` re-checks under the lock |
| Script `git add -p` / `git reset -p` | Interactive, depends on `interactive.*` and terminal settings, no stable selection identity |
| `git apply --recount`, `-C<n>`, `--reject` | Looser matching or partial results; counts are computed exactly instead |
| Diff library in Rust | New dependency, and it would ignore `autocrlf`, `eol` and filters that `git diff` applies |

## 8. Tests and fixtures for GM-73 / GM-74

Use the `regression_tests::TempRepo` helper. Assert the index with `git show :<path>` (bytes), `git diff` and
`git diff --cached`, and the worktree file bytes. Fixtures set `core.autocrlf` explicitly so Windows and macOS agree.

- Pure-function tests of the parser and builder on synthetic diffs: `\r` kept, `\` marker, empty context line, counts
  and shifted starts on several hunks, both directions, end-of-file refusal (E6b), a repeated index emitted once,
  quoting of `"`, `\`, control and high bytes.
- GM-73 (hunks): stage one of two hunks, the other one, both in reverse order; unstage one hunk; staged and unstaged
  versions differ on the same file; whole-file stage and unstage still pass their existing tests.
- GM-74 (lines): E2, E3, E6a/c/d, E14; selected `-` without its `+` and the reverse; several successive selections on
  the same file, checking index and worktree after each.
- Special files: CRLF with `autocrlf=false` (E4), `autocrlf=true` (E5), untracked with `é space.txt` (E7, quoted
  header) and with `a b.txt` (ASCII with a space: unquoted header), intent-to-add (E18), staged new partial and
  full-unstage refusal (E12), unborn HEAD, staged rename (`git mv`, new side), mode + content (macOS); the GM-58
  fixtures: clean repository, real rename, Unicode and spaces in a real repository.
- Refusals without content mutation (index blob id from `ls-files -s` and worktree bytes compared before and after,
  not the `.git/index` file, which a status refresh may rewrite): stale snapshot, index changed with
  `update-index --cacheinfo` after the diff, `index.lock` present, out-of-range hunk or line index, context line
  index, empty selection, binary, submodule, symlink, conflict, `filter=lfs` attribute, deletion.
- Config hardening: fixture with `apply.whitespace=error` and a trailing-space line; `diff.suppressBlankEmpty=true`;
  `diff.algorithm=histogram` and `diff.interHunkContext=10` set in the repository, where the displayed hunks and the
  applied lines must still match.
- Concurrency limit (E8b) is documented, not asserted as a refusal.

## 9. Experiments run (2026-11-28/29, Git 2.51.0.windows.1, throwaway repositories in the session scratch folder)

| Id | What | Result |
|---|---|---|
| E1 | `git diff --full-index` index vs worktree | New id = `git hash-object` of the worktree file |
| E2 | Stage `-l2` and `+l9`, not `+L2` | Index `l1 l3..l9`, worktree unchanged, `+L2` still unstaged |
| E3 | Unstage `+l9` with `-R` | Index `l1 l3..l8` |
| E4 / E4b | CRLF blob, patch with `\r` / without | Applied byte-exact / rejected |
| E5 | `autocrlf=true`, worktree CRLF | Diff and index in LF, worktree CRLF |
| E6a-d | No newline at end of file | a, c, d correct; b (add after an unselected no-newline line) accepted by Git and produced `cd`: must be refused by Rust |
| E7 | Untracked `é space.txt`, 2 of 3 lines, quoted header | Entry created with `u1 u3` |
| E8a | Same patch on an index that changed | "patch does not apply", index unchanged |
| E8b | External insert at the top of the index before apply | Applied at offset 2, external lines kept |
| E9 | `apply.whitespace=error` / `fix` in config | Rejected / trailing spaces removed; `-c apply.whitespace=nowarn` keeps bytes |
| E10 | `index.lock` present | Fails, nothing staged |
| E12 / E12b | Partial unstage of a staged new file / all of it | `u1` kept / empty blob entry left |
| E13 | Hunk without trailing context not at end of file | Rejected (Git anchors it at the end) |
| E14 | Two hunks, `+L5` alone, recomputed new start | Applied as expected |
| E16 | Gitlink and symlink in `diff --cached --submodule=short` | `+Subproject commit <id>` and `+target` as text lines |
| E17 | `git add -N` file vs untracked file, `ls-files --stage` | Intent-to-add listed (`e69de29`, stage 0) while status shows `1 .A`; untracked file not listed |
| E18 | Creation patch with 2 of 3 lines on a `git add -N` entry | `a c` in the index, status `AM`, `+b` still unstaged |

Not run: a real mode change (Windows `core.fileMode=false`), non-UTF-8 paths (impossible on Windows). A duplicated `+`
line, checked by the owner-run code review, is accepted by `git apply`: hence the builder walks `Hunk.lines` (step 4).

## 10. Sign-off after PR #7

PR #7 (`b96a967e`) removed the reading of the Kotlin app's `.git/gitnuro` sign-off setting. Owner decision
(2026-11-28): accepted deviation, recorded here for US3.4 acceptance criterion 5; GitMiro Rust adds no sign-off
trailer. GPG/SSH commit signing is unaffected: `git commit` still honors the user's Git configuration.

## 11. Decisions and remaining risks

- Owner decisions (2026-11-28): architecture approved, external-writer limit and the non-UTF-8 content refusal
  accepted for the first version (sections 6 and 7); GM-56 closed and the GM-58 dependency removed (section 3);
  sign-off deviation accepted (section 10).
- GM-73: the `Subproject commit` misclassification (section 4) is a pre-existing bug fixed on the way.
- Mode-change behavior is designed but not verified on Windows; GM-73 needs a macOS run of that test.
