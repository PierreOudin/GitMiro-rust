# GM-60: partial staging design (hunks and lines, US3.4)

Task GM-60 (T3.4.1, parent US3.4 / GM-34). Date: 2026-11-28. Branch `feat/GM-34-partial-staging`, based on `main` at
`b96a967e` (PR #7). Design only: no production code. GM-73 (hunks) and GM-74 (lines) implement it; GM-75 builds the
React view; GM-76 validates parity and holds the only Code Review and Ponytail Review of the Story.

## 1. Decision in one paragraph

Rust re-runs a pinned `git diff` of one file at action time, parses it into hunks and lines, checks that the blob ids
and modes still equal the snapshot the page displayed, builds a filtered unified patch from the selected line indices,
and applies it with `git apply --cached` (stage) or `git apply --cached -R` (unstage), fed on stdin, in one Git call.
The page only ever sends a path, a group, the snapshot it saw and hunk/line indices; it never sends patch text. The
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

## 3. Prerequisites GM-56 and GM-58

Evidence: `cargo test` on `b96a967e`, Windows 11, Git 2.51.0.windows.1, 2026-11-28: **46 passed, 0 failed**.

### GM-56 (T3.1.1, GitCommandRunner and cancellation)

AC: "Contrat définit erreurs typed, redaction, secrets, progress, locking par repository."

| Item | State | Evidence or gap |
|---|---|---|
| Spawn without shell, no console window, no prompt, stdin closed | Covered | `git_command` (argv only, `CREATE_NO_WINDOW`, `GIT_TERMINAL_PROMPT=0`, `Stdio::null`) |
| Hardened config (fsmonitor, signature program, ext diff, textconv) | Covered | `never_runs_a_repository_configured_fsmonitor_command`, `never_runs_a_repository_configured_signature_program` |
| Concurrent stdout/stderr drain, caps, stdin writer thread | Covered | `drains_both_child_pipes_before_waiting_for_exit`, `caps_reader_output_and_reports_truncation`, `a_hook_rejecting_a_large_message_still_reports_its_own_output` |
| Timeout | Covered | `stops_a_git_process_that_never_finishes` |
| Kill tree | Partial | Windows proven (`a_timeout_stops_processes_started_by_git`); Unix kills a process group only for clone, other commands kill Git alone (documented on `kill_process_tree`) |
| Pipes held open by a hook's child | Covered | `a_commit_does_not_wait_for_a_process_its_hook_left_running` |
| Cancellation | Partial | Clone only (`cancels_a_clone_and_removes_its_partial_folder`); no generic cancel |
| Redaction of secrets | Partial | Clone URLs only (`redacts_the_user_info_of_every_url`, `reports_a_refused_authentication_without_leaking_the_url_user_info`) |
| Typed errors | Missing | Every error is a `String` |
| Progress | Missing | Git runs without `--progress` (also noted in GM-69) |
| Locking per repository | Partial | One global `mutation` mutex; one repository is open at a time, so it is per repository in practice |
| Written contract, fake-executable contract tests | Missing | No contract document; tests use the real Git |

Verdict: GM-56 does **not** block GM-73/74: partial staging needs stdin input, timeout, output cap and the mutation
lock, all covered. Typed errors, progress and generic cancellation are not used by a sub-second `git apply`.
Owner decision (2026-11-28): GM-56 is closed as superseded, its acceptance criteria not met; typed errors and progress
go to the stories that need them, the Unix kill-tree gap to a small task if it ever matters.

### GM-58 (T3.2.1, byte-safe porcelain fixtures)

AC: "Fixtures attestent parsing -z exacte, path bytes non lossés, states index/worktree séparés." Description: clean,
staged, unstaged, untracked, rename, conflict, unusual names, generated in temporary repositories.

| Item | State | Evidence or gap |
|---|---|---|
| `-z` record parsing, malformed records, capped output | Covered (synthetic bytes) | `parses_porcelain_v2_staged_unstaged_untracked_conflict_and_rename_paths`, `rejects_malformed_porcelain_v2_records`, `drops_incomplete_rename_from_capped_status_output` |
| Non-UTF-8 and newline path bytes kept | Covered (synthetic bytes only) | `preserves_non_utf8_paths_and_marks_capped_status_output`, newline case in the first test |
| Staged and unstaged on the same file, untracked, glob-like literal names | Covered (real repository) | `stages_only_the_requested_literal_status_path` |
| Conflicts (both sides, both deleted) | Covered (real repository) | `resolves_conflicts_by_exact_requested_side`, `resolves_a_both_deleted_conflict` |
| Clean repository | Partial | Indirect only (`a_clean_non_merge_state_still_refuses_an_empty_commit`) |
| Rename | Partial | Synthetic record only; no `git mv` fixture |
| Unusual names in a real repository (spaces, Unicode, non-UTF-8 on Unix) | Missing | Unicode and spaces are covered for clone paths only |

Verdict: GM-58 stays Backlog and does not block the design. Owner decision (2026-11-28): the GM-60 dependency on
GM-58 is removed (it formed a loop GM-60 -> GM-58 -> GM-73 -> GM-60); GM-73 adds the missing fixtures (real rename,
Unicode and spaces, clean repository, section 8) and GM-58 is reconciled on that evidence.

## 4. Rust model

```rust
/// Identity of the diff the page displayed. Taken from the `index <old>..<new> [<mode>]` and mode header lines of
/// `git diff --full-index`; for the worktree side Git prints the hash of the cleaned worktree content (checked: it
/// equals `git hash-object <file>`).
#[derive(Clone, Deserialize, PartialEq, Serialize)]
struct DiffSnapshot { old_id: String, new_id: String, old_mode: String, new_mode: String }

#[derive(Serialize)]
struct Hunk {
    old_start: u32, old_count: u32, new_start: u32, new_count: u32,
    lines: Vec<DiffLine>,
}

#[derive(Serialize)]
struct DiffLine {
    kind: LineKind,            // Context | Added | Removed
    text: String,              // display only: lossy, may end with '\r'
    #[serde(skip)] bytes: Vec<u8>, // exact bytes between the marker and '\n', '\r' included
    no_newline: bool,          // followed by "\ No newline at end of file"
}

// FileDiff gains:
snapshot: Option<DiffSnapshot>,
hunks: Vec<Hunk>,
/// Why lines cannot be selected (section 6); None when they can.
partial_refusal: Option<String>,
```

Parsing rules:

- Split on `\n` only. Never `str::lines()`: it drops the `\r` that a CRLF blob keeps in the index (E4).
- A line starting with `\` attaches `no_newline` to the previous line.
- Only `UTF-8` diffs get hunks (today a non-UTF-8 patch is already classified `Binary`).
- Classify by the header modes, not by text: `160000` is a submodule, `120000` a symlink. Note: the current
  `file_diff` looks for lines starting with `Submodule `, but `--submodule=short` prints `Subproject commit <id>`
  (E16), so a gitlink is reported as `Text` today. GM-73 fixes it with the mode check.

Pinned diff command (stable output whatever the repository or user config):

```
git -c diff.suppressBlankEmpty=false --literal-pathspecs diff [--cached]
    --no-ext-diff --no-textconv --no-color --no-relative --no-renames --submodule=short
    --full-index --unified=3 --inter-hunk-context=0 --diff-algorithm=myers --indent-heuristic
    --src-prefix=a/ --dst-prefix=b/ -- <path>
```

Untracked file: same options with `--no-index` and two paths, `-- NUL <path>` on Windows, `-- /dev/null <path>`
elsewhere (as `file_diff` does today).

`diff.suppressBlankEmpty=true` turns an empty context line into an empty output line (checked), so it is pinned too.
Same blobs and modes plus pinned options give the same hunks, which is what makes indices stable.

**One helper only.** The diff the page displays (`get_file_diff`) and the diff `apply_diff_selection` re-runs must come
from the same Rust function with these options. If the display used another command (say, the repository's
`diff.algorithm=histogram`), the blob ids would still match, the snapshot check would pass, and the indices would
point at other lines: wrong lines staged, silently.

## 5. IPC contract and action algorithm

One new command, registered in `generate_handler!`; group decides the direction:

```rust
#[derive(Deserialize)]
struct HunkSelection { hunk: u32, lines: Option<Vec<u32>> } // None = whole hunk (GM-73); Some = lines (GM-74)

#[tauri::command]
async fn apply_diff_selection(
    state: tauri::State<'_, AppState>,
    path: String,
    path_bytes: Vec<u8>,
    group: StatusGroup,          // Unstaged => stage, Staged => unstage
    snapshot: DiffSnapshot,
    selection: Vec<HunkSelection>,
) -> Result<RepositoryStatus, String>
```

Line indices are positions in `Hunk.lines`. The page then reloads the diff with `get_file_diff`, as it does after a
whole-file action.

Algorithm, all inside `in_open_repository(.., mutates: true, ..)`:

1. Shape, before any Git call: `check_git_path`; the selection is non-empty; no hunk index appears twice; inside
   one `lines` list no index appears twice. Otherwise: "Invalid selection".
2. `repository_status`: the entry is still in `group` and not `Conflicting`.
3. Re-run the pinned diff (the same helper as `get_file_diff`), parse it. If its `DiffSnapshot` differs from the
   request: "The file changed since its diff was shown; review it again". Then, against these hunks: every hunk index
   exists and every line index exists and points to an `Added` or `Removed` line; otherwise "Invalid selection" (the
   request is wrong, the file did not change). The index content has not changed at this point; `git status` may
   have refreshed stat data in `.git/index` and run `post-index-change`, as any status refresh does.
4. Eligibility (section 6), from the fresh diff: modes, kind, `filter` attribute
   (`git check-attr --stdin -z filter`, path on stdin), and the direction-specific rules. Intent-to-add: an unstaged
   `Added` entry looks untracked to `parse_status` (porcelain `1 .A` and `? ` both become `Added`), so before treating
   it as untracked, `conflict_stages` must return no index entry for the path; an entry there means
   `git add -N`: refuse.
5. Build the patch (pure function, unit-tested without Git). It walks `Hunk.lines` in order and keeps a line when
   its index is in the selection set, so every diff line is emitted at most once whatever the request contains:
   - Stage (forward): selected `-`/`+` kept; unselected `-` becomes context; unselected `+` dropped.
   - Unstage (applied with `-R`): selected `-`/`+` kept; unselected `+` becomes context; unselected `-` dropped.
   - Hunks left without a change are dropped; an empty result is "Nothing selected".
   - Recount both sides. The index side keeps its original start (old side when staging, new side when unstaging);
     the other side's start is shifted by the line-count delta of the previous emitted hunks (E14).
   - End of file: a line flagged `no_newline` must be the last line of its side. If a kept line of that side follows
     it, refuse: "Select the end-of-file change together". `git apply` accepts that patch and glues the lines
     (E6b: `c` + `d` became `cd`).
   - Header: `diff --git a/P b/P`, `--- a/P`, `+++ b/P`, with P quoted like Git does (C-style, octal for bytes >= 0x80,
     E7). Untracked file: `new file mode <worktree mode>` and `--- /dev/null`. No `old mode`/`new mode` lines ever.
6. `git -c apply.whitespace=nowarn -c apply.ignoreWhitespace=no apply --cached [-R]` with the patch on stdin
   (`Collect { input: Some(&patch), .. }`). Without the overrides a repository's `apply.whitespace=error` rejects the
   patch and `fix` rewrites the staged bytes (E9).
7. Return `repository_status`.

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
| Staged new file (not in HEAD, includes the new side of a staged rename) | n/a | Yes, unless every added line is selected | E12; unstaging all of it leaves an empty blob, not a removal (E12b): "Unstage the whole file" |
| Intent-to-add entry (`git add -N`) | Refused | Refused | Detected in step 4 (index entry present); `git apply` itself accepts a creation patch on it (checked during the review), so the refusal is Rust's |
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
- **Stale page.** A snapshot mismatch is refused before any change to the index content (a status refresh may
  still rewrite stat data, as it does today).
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
  and shifted starts on several hunks, both directions, end-of-file refusal (E6b), quoting of `"`, `\`, control and
  high bytes.
- GM-73 (hunks): stage one of two hunks, the other one, both in reverse order; unstage one hunk; staged and unstaged
  versions differ on the same file; whole-file stage and unstage still pass their existing tests.
- GM-74 (lines): E2, E3, E6a/c/d, E14; selected `-` without its `+` and the reverse; several successive selections on
  the same file, checking index and worktree after each.
- Special files: CRLF with `autocrlf=false` (E4), `autocrlf=true` (E5), untracked with `é space.txt` (E7, quoted
  header) and with `a b.txt` (ASCII with a space: unquoted header), staged new partial and full-unstage refusal (E12),
  unborn HEAD, staged rename (`git mv`, new side), mode + content (macOS).
- Refusals without content mutation (index blob id from `ls-files -s` and worktree bytes compared before and after,
  not the `.git/index` file, which a status refresh may rewrite): stale snapshot, index changed with
  `update-index --cacheinfo` after the diff, `index.lock` present, out-of-range hunk or line index, context line
  index, duplicate hunk, duplicate line index (`lines: [2, 2]`), empty selection, binary, submodule, symlink,
  conflict, `filter=lfs` attribute, deletion, intent-to-add.
- Config hardening: fixture with `apply.whitespace=error` and a trailing-space line; `diff.suppressBlankEmpty=true`;
  `diff.algorithm=histogram` and `diff.interHunkContext=10` set in the repository, where the displayed hunks and the
  applied lines must still match.
- Concurrency limit (E8b) is documented, not asserted as a refusal.

## 9. Experiments run (2026-11-28, Git 2.51.0.windows.1, throwaway repositories in the session scratch folder)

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
| E17 | `git add -N` file vs untracked file, `ls-files --stage` (as `conflict_stages`) | Intent-to-add listed (`e69de29`, stage 0) while status shows `1 .A`; untracked file not listed |

Not run: a real mode change (Windows `core.fileMode=false`), non-UTF-8 paths (impossible on Windows). Intent-to-add
and a duplicated `+` line were checked by the owner-run code review (2026-11-29): `git apply --cached` accepts both,
hence the Rust checks in steps 1, 3 and 4.

## 10. Sign-off after PR #7

Facts: the Kotlin app lets the user enable a sign-off per repository (`SignOffDialog`, stored in `.git/gitnuro`,
`[signoff] enabled`, `format` with `%user`/`%email`). The Rust app at `be701664` had no screen for it but read that
file and appended the trailer (`commit_sign_off`, with two tests). PR #7 (`b96a967e`) removed it ("no screen in this
app sets it"). A repository where the Kotlin app enabled sign-off now gets commits without the trailer, silently.
Git itself has no config that adds a sign-off on `git commit` (`format.signOff` is for `format-patch`).

| Option | Cost | Effect |
|---|---|---|
| A. Restore read-only compatibility (`commit_sign_off` and its two tests from `be701664`) | About 70 lines, already reviewed and tested once | Parity for repositories configured by the Kotlin app; still no way to turn it on from GitMiro Rust |
| B. Accept and document the deviation | A note in ADR-001 and the release notes | Users relying on a trailer (DCO checks, review policy) lose it without notice |
| C. Full feature with a settings screen | New UI, out of US3.4 scope | Full parity |

Owner decision (2026-11-28): **B**. The sign-off is not used; GitMiro Rust does not read `.git/gitnuro` and adds no
trailer. This is an accepted deviation from the Kotlin app, recorded here for US3.4 acceptance criterion 5. GPG/SSH
commit signing is unaffected: `git commit` still honors the user's Git configuration.

## 11. Decisions and remaining risks

- Owner decisions (2026-11-28): architecture approved, external-writer limit and the non-UTF-8 content refusal
  accepted for the first version (section 7, section 6); GM-56 closed and the GM-58 dependency removed (section 3);
  sign-off deviation accepted (section 10).
- Code review of this document (2026-11-29, run by the owner): 3 important and 4 minor findings, all applied
  (single pinned-diff helper, intent-to-add detection, duplicate line indices, validation order, `--no-index` paths,
  status refresh wording, unquoted path fixture).
- GM-73: the `Subproject commit` misclassification (section 4) is a pre-existing bug fixed on the way.
- Mode-change behavior is designed but not verified on Windows; GM-73 needs a macOS run of that test.
