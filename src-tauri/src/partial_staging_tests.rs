//! GM-73: staging and unstaging by hunk (`apply_diff_selection`, design `docs/gm60-partial-staging-design.md`), and
//! the GM-58 porcelain fixtures (clean repository, real rename, Unicode and spaces) taken over by GM-73.
use crate::regression_tests::TempRepo;
use crate::{
    DiffLine, FileDiff, FileDiffKind, Hunk, HunkSelection, LineKind, RepositoryStatus, StatusGroup,
    StatusKind, apply_selection, file_diff, git_command, has_filter_attribute, parse_hunks,
    patch_path, repository_status, selection_patch, stage_status_path, unstage_status_path,
};
use std::fs;

const STAGED: StatusGroup = StatusGroup::Staged;
const UNSTAGED: StatusGroup = StatusGroup::Unstaged;

fn diff(repo: &TempRepo, name: &str, group: StatusGroup) -> FileDiff {
    file_diff(&repo.path, name.as_bytes(), group).unwrap()
}

/// Every added and removed line of hunk `hunk`.
fn whole(diff: &FileDiff, hunk: usize) -> HunkSelection {
    let lines = diff.hunks[hunk]
        .lines
        .iter()
        .enumerate()
        .filter(|(_, line)| line.kind != LineKind::Context)
        .map(|(index, _)| index as u32)
        .collect();
    HunkSelection {
        hunk: hunk as u32,
        lines,
    }
}

fn lines(hunk: u32, lines: &[u32]) -> HunkSelection {
    HunkSelection {
        hunk,
        lines: lines.to_vec(),
    }
}

fn apply(
    repo: &TempRepo,
    name: &str,
    group: StatusGroup,
    shown: &FileDiff,
    selection: Vec<HunkSelection>,
) -> Result<RepositoryStatus, String> {
    apply_selection(
        &repo.path,
        name.as_bytes(),
        group,
        shown.snapshot.as_deref().unwrap(),
        &selection,
    )
}

/// The exact bytes of the index entry (stage 0).
fn index(repo: &TempRepo, name: &str) -> Vec<u8> {
    repo.git(&["cat-file", "blob", &format!(":{name}")]).stdout
}

fn worktree(repo: &TempRepo, name: &str) -> Vec<u8> {
    fs::read(repo.path.join(name)).unwrap()
}

/// Index entries (mode, blob id, stage) and worktree bytes: what a refused action must leave unchanged. Not the
/// `.git/index` file itself, which a status refresh may rewrite.
fn content_state(repo: &TempRepo, name: &str) -> (Vec<u8>, Option<Vec<u8>>) {
    let entries = repo
        .git(&[
            "--literal-pathspecs",
            "ls-files",
            "--stage",
            "-z",
            "--",
            name,
        ])
        .stdout;
    (entries, fs::read(repo.path.join(name)).ok())
}

/// The caller compares `content_state` around the call.
fn assert_refused(result: Result<RepositoryStatus, String>, message: &str) {
    let error = result.err().expect("the action must be refused");
    assert!(
        error.contains(message),
        "{error:?} does not contain {message:?}"
    );
}

fn has(entries: &[crate::StatusEntry], name: &str, kind: StatusKind) -> bool {
    entries
        .iter()
        .any(|entry| entry.path_bytes == name.as_bytes() && entry.kind == kind)
}

fn numbered(count: usize) -> String {
    (1..=count).map(|line| format!("l{line}\n")).collect()
}

// --- Pure functions ---

fn line(kind: LineKind, text: &str) -> DiffLine {
    DiffLine {
        kind,
        text: text.to_owned(),
        no_newline: false,
    }
}

fn two_hunks() -> Vec<Hunk> {
    use LineKind::{Added, Context, Removed};
    vec![
        Hunk {
            old_start: 1,
            new_start: 1,
            lines: vec![
                line(Context, "a"),
                line(Added, "x"),
                line(Added, "y"),
                line(Context, "b"),
                line(Context, "c"),
            ],
        },
        Hunk {
            old_start: 10,
            new_start: 12,
            lines: vec![
                line(Context, "j"),
                line(Removed, "k"),
                line(Added, "K"),
                line(Context, "l"),
            ],
        },
    ]
}

const MODIFIED_HEADER: &str = "diff --git a/f b/f\nindex 1111..2222 100644\n--- a/f\n+++ b/f\n";

#[test]
fn parses_hunks_keeping_carriage_returns_markers_and_empty_context_lines() {
    let patch = "diff --git a/f b/f\nindex 1..2 100644\n--- a/f\n+++ b/f\n\
                 @@ -1,3 +1,3 @@ fn section\n a\r\n \n-b\n+B\n\\ No newline at end of file\n\
                 @@ -9 +9 @@\n-z\n+Z\n";
    let hunks = parse_hunks(patch).unwrap();
    assert_eq!(hunks.len(), 2);
    assert_eq!((hunks[0].old_start, hunks[0].new_start), (1, 1));
    assert_eq!(hunks[0].lines[0], line(LineKind::Context, "a\r"));
    assert_eq!(hunks[0].lines[1], line(LineKind::Context, ""));
    assert!(!hunks[0].lines[2].no_newline);
    assert!(hunks[0].lines[3].no_newline);
    assert_eq!((hunks[1].old_start, hunks[1].new_start), (9, 9));
    assert_eq!(hunks[1].lines.len(), 2);

    // Counts that do not match, an empty line, or a second file (a type change) give no hunks.
    assert!(parse_hunks("@@ -1,2 +1 @@\n-a\n+b\n").is_none());
    assert!(parse_hunks("@@ -1 +1 @@\n-a\n\n+b\n").is_none());
    assert!(parse_hunks("@@ -1 +0,0 @@\n-a\ndiff --git a/f b/f\nnew file mode 120000\n").is_none());
    assert_eq!(
        parse_hunks("diff --git a/f b/f\nold mode 100644\nnew mode 100755\n"),
        Some(vec![])
    );
}

#[test]
fn builds_stage_and_unstage_patches_with_shifted_starts() {
    let hunks = two_hunks();
    // Stage `+x` and all of the second hunk: `+y` is dropped, so the second hunk moves by one line, not two.
    let stage = selection_patch(
        b"f",
        MODIFIED_HEADER,
        &hunks,
        &[lines(0, &[1]), lines(1, &[1, 2])],
        false,
    );
    assert_eq!(
        stage.clone().unwrap(),
        "diff --git a/f b/f\n--- a/f\n+++ b/f\n\
         @@ -1,3 +1,4 @@\n a\n+x\n b\n c\n\
         @@ -10,3 +11,3 @@\n j\n-k\n+K\n l\n"
    );
    // Unstage the same lines: `+y` stays in the index as context; the old side moves instead.
    let unstage = selection_patch(
        b"f",
        MODIFIED_HEADER,
        &hunks,
        &[lines(0, &[1]), lines(1, &[1, 2])],
        true,
    );
    assert_eq!(
        unstage.unwrap(),
        "diff --git a/f b/f\n--- a/f\n+++ b/f\n\
         @@ -1,4 +1,5 @@\n a\n+x\n y\n b\n c\n\
         @@ -11,3 +12,3 @@\n j\n-k\n+K\n l\n"
    );
    // A hunk left without a selected line is dropped, and does not shift the next one.
    let second_only =
        selection_patch(b"f", MODIFIED_HEADER, &hunks, &[lines(1, &[2])], false).unwrap();
    assert!(
        second_only.ends_with("@@ -10,3 +10,4 @@\n j\n k\n+K\n l\n"),
        "{second_only}"
    );
    // Repeated indices, in one entry or in two, emit each line once.
    let repeated = selection_patch(
        b"f",
        MODIFIED_HEADER,
        &hunks,
        &[lines(1, &[2, 1, 2]), lines(0, &[1, 1]), lines(1, &[1])],
        false,
    );
    assert_eq!(repeated, stage);
}

#[test]
fn refuses_invalid_selections_and_unsafe_headers_without_building_a_patch() {
    let hunks = two_hunks();
    for selection in [
        vec![],
        vec![lines(0, &[])],
        vec![lines(2, &[1])],
        vec![lines(0, &[5])],
        vec![lines(0, &[0])], // a context line
        vec![lines(u32::MAX, &[u32::MAX])],
    ] {
        assert_eq!(
            selection_patch(b"f", MODIFIED_HEADER, &hunks, &selection, false),
            Err("Invalid selection".to_owned())
        );
    }
    for (header, message) in [
        ("diff --git a/f b/f\nindex 1..2 120000\n", "symbolic links"),
        ("diff --git a/f b/f\nnew file mode 160000\n", "Submodules"),
        (
            "diff --git a/f b/f\nold mode 100644\nnew mode 120000\n",
            "symbolic links",
        ),
        (
            "diff --git a/f b/f\ndeleted file mode 100644\n",
            "deleted file",
        ),
    ] {
        let error = selection_patch(b"f", header, &hunks, &[lines(0, &[1])], false).unwrap_err();
        assert!(error.contains(message), "{error}");
    }
}

#[test]
fn builds_creation_patches_and_refuses_unstaging_all_of_a_new_file() {
    let header =
        "diff --git a/n b/n\nnew file mode 100755\nindex 0000..abcd\n--- /dev/null\n+++ b/n\n";
    let hunks = vec![Hunk {
        old_start: 0,
        new_start: 1,
        lines: vec![
            line(LineKind::Added, "u1"),
            line(LineKind::Added, "u2"),
            line(LineKind::Added, "u3"),
        ],
    }];
    assert_eq!(
        selection_patch(b"n", header, &hunks, &[lines(0, &[0, 2])], false).unwrap(),
        "diff --git a/n b/n\nnew file mode 100755\n--- /dev/null\n+++ b/n\n@@ -0,0 +1,2 @@\n+u1\n+u3\n"
    );
    assert_eq!(
        selection_patch(b"n", header, &hunks, &[lines(0, &[1])], true).unwrap(),
        "diff --git a/n b/n\n--- a/n\n+++ b/n\n@@ -1,2 +1,3 @@\n u1\n+u2\n u3\n"
    );
    let error = selection_patch(b"n", header, &hunks, &[lines(0, &[0, 1, 2])], true).unwrap_err();
    assert!(error.contains("Unstage the whole file"), "{error}");
}

#[test]
fn refuses_a_line_after_an_unselected_end_of_file_change() {
    // Old side "c" without newline; new side "c\nd" without newline (E6b).
    let mut removed = line(LineKind::Removed, "c");
    removed.no_newline = true;
    let mut added = line(LineKind::Added, "d");
    added.no_newline = true;
    let hunks = vec![Hunk {
        old_start: 1,
        new_start: 1,
        lines: vec![removed, line(LineKind::Added, "c"), added],
    }];
    let error =
        selection_patch(b"f", MODIFIED_HEADER, &hunks, &[lines(0, &[2])], false).unwrap_err();
    assert!(error.contains("end-of-file"), "{error}");
    assert!(
        selection_patch(
            b"f",
            MODIFIED_HEADER,
            &hunks,
            &[lines(0, &[0, 1, 2])],
            false
        )
        .is_ok()
    );
    // Unstaging `+d` alone drops `-c` and keeps `+c` as context: the index keeps "c\n", nothing is glued.
    assert_eq!(
        selection_patch(b"f", MODIFIED_HEADER, &hunks, &[lines(0, &[2])], true).unwrap(),
        "diff --git a/f b/f\n--- a/f\n+++ b/f\n@@ -1,1 +1,2 @@\n c\n+d\n\\ No newline at end of file\n"
    );
}

#[test]
fn quotes_patch_paths_like_git() {
    assert_eq!(patch_path("a/", b"a b.txt"), "a/a b.txt");
    assert_eq!(
        patch_path("b/", "q\"b\\s\t\u{1}é x".as_bytes()),
        "\"b/q\\\"b\\\\s\\t\\001\\303\\251 x\""
    );
    assert_eq!(patch_path("a/", b"\xff\x7f"), "\"a/\\377\\177\"");
}

// --- Git repositories ---

#[test]
fn stages_and_unstages_one_hunk_of_two_in_either_order() {
    let repo = TempRepo::new();
    let base = numbered(20);
    repo.commit_file("file.txt", &base, "base");
    let changed = base.replace("l2\n", "L2\n").replace("l18\n", "L18\n");
    let first_only = base.replace("l2\n", "L2\n");
    let second_only = base.replace("l18\n", "L18\n");
    repo.write("file.txt", &changed);

    let shown = diff(&repo, "file.txt", UNSTAGED);
    assert!(matches!(shown.kind, FileDiffKind::Text));
    assert_eq!(shown.hunks.len(), 2);
    let status = apply(&repo, "file.txt", UNSTAGED, &shown, vec![whole(&shown, 1)]).unwrap();
    assert_eq!(index(&repo, "file.txt"), second_only.as_bytes());
    assert_eq!(worktree(&repo, "file.txt"), changed.as_bytes());
    // Staged and unstaged versions now differ on the same file.
    assert!(has(&status.staged, "file.txt", StatusKind::Modified));
    assert!(has(&status.unstaged, "file.txt", StatusKind::Modified));

    let shown = diff(&repo, "file.txt", UNSTAGED);
    assert_eq!(shown.hunks.len(), 1);
    let status = apply(&repo, "file.txt", UNSTAGED, &shown, vec![whole(&shown, 0)]).unwrap();
    assert_eq!(index(&repo, "file.txt"), changed.as_bytes());
    assert!(status.unstaged.is_empty());

    let shown = diff(&repo, "file.txt", STAGED);
    assert_eq!(shown.hunks.len(), 2);
    apply(&repo, "file.txt", STAGED, &shown, vec![whole(&shown, 0)]).unwrap();
    assert_eq!(index(&repo, "file.txt"), second_only.as_bytes());
    assert_eq!(worktree(&repo, "file.txt"), changed.as_bytes());

    // The other order: first hunk first.
    repo.git(&["reset", "--quiet"]);
    let shown = diff(&repo, "file.txt", UNSTAGED);
    apply(&repo, "file.txt", UNSTAGED, &shown, vec![whole(&shown, 0)]).unwrap();
    assert_eq!(index(&repo, "file.txt"), first_only.as_bytes());
    let shown = diff(&repo, "file.txt", UNSTAGED);
    apply(&repo, "file.txt", UNSTAGED, &shown, vec![whole(&shown, 0)]).unwrap();
    assert_eq!(index(&repo, "file.txt"), changed.as_bytes());

    // Whole-file actions still work on a partially staged file.
    let shown = diff(&repo, "file.txt", STAGED);
    apply(&repo, "file.txt", STAGED, &shown, vec![whole(&shown, 1)]).unwrap();
    let status = stage_status_path(&repo.path, b"file.txt").unwrap();
    assert!(status.unstaged.is_empty());
    assert_eq!(index(&repo, "file.txt"), changed.as_bytes());
    let status = unstage_status_path(&repo.path, b"file.txt").unwrap();
    assert!(status.staged.is_empty());
    assert_eq!(index(&repo, "file.txt"), base.as_bytes());
    assert_eq!(worktree(&repo, "file.txt"), changed.as_bytes());
}

#[test]
fn applies_several_hunks_in_one_call_whatever_their_order_in_the_selection() {
    let repo = TempRepo::new();
    let base = numbered(20);
    repo.commit_file("file.txt", &base, "base");
    let changed = base.replace("l2\n", "l2\nx\ny\n").replace("l18\n", "L18\n");
    repo.write("file.txt", &changed);

    let shown = diff(&repo, "file.txt", UNSTAGED);
    apply(
        &repo,
        "file.txt",
        UNSTAGED,
        &shown,
        vec![whole(&shown, 1), whole(&shown, 0)],
    )
    .unwrap();
    assert_eq!(index(&repo, "file.txt"), changed.as_bytes());

    // Unstage `+x` and the second hunk: `+y` stays staged and the second hunk's old start moves by one (E14).
    let shown = diff(&repo, "file.txt", STAGED);
    let x = shown.hunks[0]
        .lines
        .iter()
        .position(|line| line.text == "x")
        .unwrap() as u32;
    apply(
        &repo,
        "file.txt",
        STAGED,
        &shown,
        vec![lines(0, &[x]), whole(&shown, 1)],
    )
    .unwrap();
    assert_eq!(
        index(&repo, "file.txt"),
        base.replace("l2\n", "l2\ny\n").as_bytes()
    );
    assert_eq!(worktree(&repo, "file.txt"), changed.as_bytes());
}

#[test]
fn keeps_carriage_returns_exactly_with_autocrlf_false() {
    let repo = TempRepo::new();
    repo.commit_file("crlf.txt", "a\r\nb\r\nc\r\n", "base");
    repo.write("crlf.txt", "a\r\nB\r\nc\r\n");
    let shown = diff(&repo, "crlf.txt", UNSTAGED);
    assert!(
        shown.hunks[0]
            .lines
            .iter()
            .all(|line| line.text.ends_with('\r'))
    );
    apply(&repo, "crlf.txt", UNSTAGED, &shown, vec![whole(&shown, 0)]).unwrap();
    assert_eq!(index(&repo, "crlf.txt"), b"a\r\nB\r\nc\r\n");
}

#[test]
fn stages_the_index_form_with_autocrlf_true_and_leaves_the_crlf_worktree() {
    let repo = TempRepo::new();
    repo.git(&["config", "core.autocrlf", "true"]);
    repo.commit_file("eol.txt", "a\nb\nc\n", "base");
    repo.write("eol.txt", "a\r\nB\r\nc\r\n");
    let shown = diff(&repo, "eol.txt", UNSTAGED);
    assert!(
        shown.hunks[0]
            .lines
            .iter()
            .all(|line| !line.text.ends_with('\r'))
    );
    apply(&repo, "eol.txt", UNSTAGED, &shown, vec![whole(&shown, 0)]).unwrap();
    assert_eq!(index(&repo, "eol.txt"), b"a\nB\nc\n");
    assert_eq!(worktree(&repo, "eol.txt"), b"a\r\nB\r\nc\r\n");
}

#[test]
fn stages_and_unstages_end_of_file_changes_without_a_newline() {
    let repo = TempRepo::new();
    repo.commit_file("eof.txt", "a\nb", "base");
    repo.write("eof.txt", "a\nc");
    let shown = diff(&repo, "eof.txt", UNSTAGED);
    assert!(
        shown.hunks[0]
            .lines
            .iter()
            .filter(|line| line.kind != LineKind::Context)
            .all(|line| line.no_newline)
    );
    apply(&repo, "eof.txt", UNSTAGED, &shown, vec![whole(&shown, 0)]).unwrap();
    assert_eq!(index(&repo, "eof.txt"), b"a\nc");

    repo.write("eof.txt", "a\nc\nd");
    let shown = diff(&repo, "eof.txt", UNSTAGED);
    apply(&repo, "eof.txt", UNSTAGED, &shown, vec![whole(&shown, 0)]).unwrap();
    assert_eq!(index(&repo, "eof.txt"), b"a\nc\nd");
    let shown = diff(&repo, "eof.txt", STAGED);
    apply(&repo, "eof.txt", STAGED, &shown, vec![whole(&shown, 0)]).unwrap();
    assert_eq!(index(&repo, "eof.txt"), b"a\nb");
    assert_eq!(worktree(&repo, "eof.txt"), b"a\nc\nd");
}

#[test]
fn stages_untracked_files_with_unicode_and_spaces_in_their_names() {
    let repo = TempRepo::new();
    repo.commit_file("base.txt", "base\n", "base");
    for name in ["a b.txt", "é space.txt"] {
        repo.write(name, "u1\nu2\nu3\n");
        let shown = diff(&repo, name, UNSTAGED);
        assert!(
            shown
                .snapshot
                .as_deref()
                .unwrap()
                .contains("new file mode 100644")
        );
        // Two of three lines (E7): the third stays unstaged in the worktree.
        let status = apply(&repo, name, UNSTAGED, &shown, vec![lines(0, &[0, 2])]).unwrap();
        assert_eq!(index(&repo, name), b"u1\nu3\n");
        assert_eq!(worktree(&repo, name), b"u1\nu2\nu3\n");
        assert!(has(&status.staged, name, StatusKind::Added));
        assert!(has(&status.unstaged, name, StatusKind::Modified));
    }
}

#[test]
fn stages_part_of_an_intent_to_add_file() {
    let repo = TempRepo::new();
    repo.commit_file("base.txt", "base\n", "base");
    repo.write("ita.txt", "a\nb\nc\n");
    repo.git(&["add", "--intent-to-add", "ita.txt"]);
    let shown = diff(&repo, "ita.txt", UNSTAGED);
    let status = apply(&repo, "ita.txt", UNSTAGED, &shown, vec![lines(0, &[0, 2])]).unwrap();
    assert_eq!(index(&repo, "ita.txt"), b"a\nc\n");
    assert!(has(&status.staged, "ita.txt", StatusKind::Added));
    assert!(has(&status.unstaged, "ita.txt", StatusKind::Modified));
    assert_eq!(worktree(&repo, "ita.txt"), b"a\nb\nc\n");
}

#[test]
fn unstages_part_of_a_new_file_without_a_head_and_refuses_all_of_it() {
    let repo = TempRepo::new(); // unborn HEAD
    repo.write("new.txt", "u1\nu2\nu3\n");
    repo.git(&["add", "new.txt"]);
    let shown = diff(&repo, "new.txt", STAGED);
    let before = content_state(&repo, "new.txt");
    let result = apply(&repo, "new.txt", STAGED, &shown, vec![whole(&shown, 0)]);
    assert_refused(result, "Unstage the whole file");
    assert_eq!(content_state(&repo, "new.txt"), before);

    apply(&repo, "new.txt", STAGED, &shown, vec![lines(0, &[1])]).unwrap();
    assert_eq!(index(&repo, "new.txt"), b"u1\nu3\n");
    assert_eq!(worktree(&repo, "new.txt"), b"u1\nu2\nu3\n");
}

#[test]
fn refuses_a_stale_snapshot_an_invalid_selection_and_a_locked_index_without_change() {
    let repo = TempRepo::new();
    let base = numbered(10);
    repo.commit_file("file.txt", &base, "base");
    repo.write("file.txt", &base.replace("l5\n", "L5\n"));
    let shown = diff(&repo, "file.txt", UNSTAGED);
    let before = content_state(&repo, "file.txt");

    for selection in [
        vec![],
        vec![lines(0, &[])],
        vec![lines(1, &[0])],
        vec![lines(0, &[99])],
        vec![lines(0, &[0])], // context
    ] {
        let result = apply(&repo, "file.txt", UNSTAGED, &shown, selection);
        assert_refused(result, "Invalid selection");
        assert_eq!(content_state(&repo, "file.txt"), before);
    }
    let result = apply(&repo, "file.txt", STAGED, &shown, vec![whole(&shown, 0)]);
    assert_refused(result, "no longer in this change list");

    // The index is locked by another Git: the apply fails and nothing is staged (E10).
    let lock = repo.path.join(".git/index.lock");
    fs::write(&lock, "").unwrap();
    let result = apply(&repo, "file.txt", UNSTAGED, &shown, vec![whole(&shown, 0)]);
    fs::remove_file(&lock).unwrap();
    assert_refused(result, "index.lock");
    assert_eq!(content_state(&repo, "file.txt"), before);

    // The worktree changed after the diff was shown.
    repo.write(
        "file.txt",
        &base.replace("l5\n", "L5\n").replace("l9\n", "L9\n"),
    );
    let before = content_state(&repo, "file.txt");
    let result = apply(&repo, "file.txt", UNSTAGED, &shown, vec![whole(&shown, 0)]);
    assert_refused(result, "changed since its diff was shown");
    assert_eq!(content_state(&repo, "file.txt"), before);

    // The index changed after the diff was shown (another tool wrote a blob).
    let shown = diff(&repo, "file.txt", UNSTAGED);
    fs::write(repo.path.join("other.txt"), base.replace("l1\n", "L1\n")).unwrap();
    let blob = String::from_utf8(repo.git(&["hash-object", "-w", "other.txt"]).stdout).unwrap();
    repo.git(&[
        "update-index",
        "--cacheinfo",
        &format!("100644,{},file.txt", blob.trim()),
    ]);
    let before = content_state(&repo, "file.txt");
    let result = apply(&repo, "file.txt", UNSTAGED, &shown, vec![whole(&shown, 0)]);
    assert_refused(result, "changed since its diff was shown");
    assert_eq!(content_state(&repo, "file.txt"), before);
}

#[test]
fn refuses_binary_submodule_symlink_conflict_filter_deleted_and_large_files_without_change() {
    let repo = TempRepo::new();
    repo.commit_file(".gitattributes", "lfs.txt filter=lfs\n", "attributes");
    fs::write(repo.path.join("binary.dat"), [0_u8, 1, 2]).unwrap();
    repo.commit_file("deleted.txt", "d1\nd2\n", "deleted");
    repo.commit_file("removed.txt", "r1\n", "removed");
    repo.git(&["add", "binary.dat"]);
    repo.git(&["commit", "--quiet", "-m", "binary"]);
    let head = String::from_utf8(repo.git(&["rev-parse", "HEAD"]).stdout).unwrap();
    let head = head.trim();

    fs::write(repo.path.join("binary.dat"), [0_u8, 1, 3]).unwrap();
    let shown = diff(&repo, "binary.dat", UNSTAGED);
    assert!(matches!(shown.kind, FileDiffKind::Binary));
    assert!(shown.snapshot.is_none() && shown.hunks.is_empty());
    let before = content_state(&repo, "binary.dat");
    let result = apply_selection(&repo.path, b"binary.dat", UNSTAGED, "", &[lines(0, &[0])]);
    assert_refused(result, "whole file");
    assert_eq!(content_state(&repo, "binary.dat"), before);

    // Text that is not UTF-8 (Latin-1): Git prints a text diff, GitMiro classifies it as binary.
    fs::write(repo.path.join("latin1.txt"), b"caf\xe9\n").unwrap();
    repo.git(&["add", "latin1.txt"]);
    let shown = diff(&repo, "latin1.txt", STAGED);
    assert!(matches!(shown.kind, FileDiffKind::Binary));
    let before = content_state(&repo, "latin1.txt");
    let result = apply_selection(&repo.path, b"latin1.txt", STAGED, "", &[lines(0, &[0])]);
    assert_refused(result, "whole file");
    assert_eq!(content_state(&repo, "latin1.txt"), before);

    // Gitlink: classified as a submodule by its mode, not shown as text (pre-existing bug fixed by GM-73).
    repo.git(&[
        "update-index",
        "--add",
        "--cacheinfo",
        &format!("160000,{head},sub"),
    ]);
    let shown = diff(&repo, "sub", STAGED);
    assert!(matches!(shown.kind, FileDiffKind::Submodule));
    assert!(
        shown
            .patch
            .as_deref()
            .unwrap()
            .contains("Subproject commit")
    );
    let before = content_state(&repo, "sub");
    let result = apply(&repo, "sub", STAGED, &shown, vec![lines(0, &[0])]);
    assert_refused(result, "whole file");
    assert_eq!(content_state(&repo, "sub"), before);

    // Symlink (staged through the index so that the test needs no symlink privilege on Windows).
    fs::write(repo.path.join("target-blob"), "target").unwrap();
    let blob = String::from_utf8(repo.git(&["hash-object", "-w", "target-blob"]).stdout).unwrap();
    fs::remove_file(repo.path.join("target-blob")).unwrap();
    repo.git(&[
        "update-index",
        "--add",
        "--cacheinfo",
        &format!("120000,{},link", blob.trim()),
    ]);
    let shown = diff(&repo, "link", STAGED);
    assert!(matches!(shown.kind, FileDiffKind::Text));
    let before = content_state(&repo, "link");
    let result = apply(&repo, "link", STAGED, &shown, vec![whole(&shown, 0)]);
    assert_refused(result, "symbolic links");
    assert_eq!(content_state(&repo, "link"), before);

    // Filter attribute: refused whatever the filter does to the diff.
    assert!(has_filter_attribute(&repo.path, b"lfs.txt").unwrap());
    assert!(!has_filter_attribute(&repo.path, b"deleted.txt").unwrap());
    repo.write("lfs.txt", "large\n");
    let before = content_state(&repo, "lfs.txt");
    let shown = diff(&repo, "lfs.txt", UNSTAGED);
    let result = apply(&repo, "lfs.txt", UNSTAGED, &shown, vec![whole(&shown, 0)]);
    assert_refused(result, "filter attribute");
    assert_eq!(content_state(&repo, "lfs.txt"), before);

    // Deleted in the worktree, and deleted in the index.
    fs::remove_file(repo.path.join("deleted.txt")).unwrap();
    let shown = diff(&repo, "deleted.txt", UNSTAGED);
    assert_eq!(shown.hunks.len(), 1);
    let before = content_state(&repo, "deleted.txt");
    let result = apply(&repo, "deleted.txt", UNSTAGED, &shown, vec![lines(0, &[0])]);
    assert_refused(result, "deleted file");
    assert_eq!(content_state(&repo, "deleted.txt"), before);
    repo.git(&["rm", "--cached", "--quiet", "removed.txt"]);
    let shown = diff(&repo, "removed.txt", STAGED);
    let before = content_state(&repo, "removed.txt");
    let result = apply(&repo, "removed.txt", STAGED, &shown, vec![whole(&shown, 0)]);
    assert_refused(result, "deleted file");
    assert_eq!(content_state(&repo, "removed.txt"), before);

    // A diff over the output cap is refused like `get_file_diff`.
    fs::write(repo.path.join("large.txt"), "x\n".repeat(300 * 1024)).unwrap();
    let result = apply_selection(&repo.path, b"large.txt", UNSTAGED, "", &[lines(0, &[0])]);
    assert!(result.is_err());
    assert_eq!(content_state(&repo, "large.txt").0, b"");

    // Conflict, in a repository of its own.
    let repo = TempRepo::new();
    repo.commit_file("conflict.txt", "base\n", "base");
    repo.git(&["checkout", "--quiet", "-b", "side"]);
    repo.commit_file("conflict.txt", "side\n", "side");
    repo.git(&["checkout", "--quiet", "main"]);
    repo.commit_file("conflict.txt", "main\n", "main");
    let merge = git_command()
        .arg("-C")
        .arg(&repo.path)
        .args(["merge", "--quiet", "side"])
        .output()
        .unwrap();
    assert!(!merge.status.success());
    let shown = diff(&repo, "conflict.txt", UNSTAGED);
    assert!(matches!(shown.kind, FileDiffKind::Conflict));
    let before = content_state(&repo, "conflict.txt");
    let result = apply_selection(&repo.path, b"conflict.txt", UNSTAGED, "", &[lines(0, &[0])]);
    assert_refused(result, "Resolve the conflict");
    assert_eq!(content_state(&repo, "conflict.txt"), before);
}

#[test]
fn ignores_repository_diff_and_apply_settings() {
    let repo = TempRepo::new();
    for (key, value) in [
        ("apply.whitespace", "error"),
        ("diff.suppressBlankEmpty", "true"),
        ("diff.algorithm", "histogram"),
        ("diff.interHunkContext", "10"),
        ("diff.context", "8"),
        ("diff.noprefix", "true"),
    ] {
        repo.git(&["config", key, value]);
    }
    let base = "l1\n\nl3\nl4\nl5\nl6\nl7\nl8\nl9\nl10\nl11\nl12\n";
    repo.commit_file("file.txt", base, "base");
    // Two changes 7 lines apart: two hunks with the pinned options, one with the repository's.
    let changed = base.replace("l3\n", "L3  \n").replace("l11\n", "L11\n");
    repo.write("file.txt", &changed);

    let shown = diff(&repo, "file.txt", UNSTAGED);
    assert_eq!(shown.hunks.len(), 2);
    assert!(shown.hunks[0].lines.contains(&line(LineKind::Context, "")));
    apply(&repo, "file.txt", UNSTAGED, &shown, vec![whole(&shown, 0)]).unwrap();
    // The trailing spaces reach the index as they are, despite `apply.whitespace=error`.
    assert_eq!(
        index(&repo, "file.txt"),
        base.replace("l3\n", "L3  \n").as_bytes()
    );
    let shown = diff(&repo, "file.txt", UNSTAGED);
    apply(&repo, "file.txt", UNSTAGED, &shown, vec![whole(&shown, 0)]).unwrap();
    assert_eq!(index(&repo, "file.txt"), changed.as_bytes());
}

#[cfg(unix)]
#[test]
fn stages_content_and_keeps_the_index_mode_on_a_mode_change() {
    use std::os::unix::fs::PermissionsExt;

    let repo = TempRepo::new();
    repo.git(&["config", "core.fileMode", "true"]);
    repo.commit_file("run.sh", "a\nb\n", "base");
    repo.write("run.sh", "a\nB\n");
    fs::set_permissions(repo.path.join("run.sh"), fs::Permissions::from_mode(0o755)).unwrap();
    let shown = diff(&repo, "run.sh", UNSTAGED);
    assert!(
        shown
            .snapshot
            .as_deref()
            .unwrap()
            .contains("new mode 100755")
    );
    apply(&repo, "run.sh", UNSTAGED, &shown, vec![whole(&shown, 0)]).unwrap();
    assert_eq!(index(&repo, "run.sh"), b"a\nB\n");
    let entry = String::from_utf8(content_state(&repo, "run.sh").0).unwrap();
    assert!(entry.starts_with("100644 "), "{entry}");
}

// --- GM-58 fixtures in real repositories ---

#[test]
fn reports_a_clean_repository_as_empty() {
    let repo = TempRepo::new();
    repo.commit_file("file.txt", "content\n", "base");
    let status = repository_status(&repo.path).unwrap();
    assert!(status.staged.is_empty() && status.unstaged.is_empty());
    assert!(!status.truncated && !status.merging);
}

#[test]
fn reports_a_real_rename_with_unicode_and_spaces_and_stages_its_new_side_by_hunk() {
    let repo = TempRepo::new();
    let old = "old name.txt";
    let new = "dossier é/nouveau nom ü.txt";
    repo.commit_file(old, "r1\nr2\nr3\n", "base");
    fs::create_dir(repo.path.join("dossier é")).unwrap();
    repo.git(&["mv", old, new]);

    let status = repository_status(&repo.path).unwrap();
    assert_eq!(status.staged.len(), 2);
    assert!(has(&status.staged, new, StatusKind::Added));
    assert!(has(&status.staged, old, StatusKind::Removed));
    assert!(status.staged.iter().any(|entry| entry.path == new));
    assert!(status.unstaged.is_empty());

    // Old side of the rename: whole-file only.
    let shown = diff(&repo, old, STAGED);
    let before = content_state(&repo, old);
    let result = apply(&repo, old, STAGED, &shown, vec![whole(&shown, 0)]);
    assert_refused(result, "deleted file");
    assert_eq!(content_state(&repo, old), before);

    // New side: unstage one line, then stage a worktree hunk on that Unicode path.
    let shown = diff(&repo, new, STAGED);
    apply(&repo, new, STAGED, &shown, vec![lines(0, &[1])]).unwrap();
    assert_eq!(index(&repo, new), b"r1\nr3\n");
    repo.write(new, "r1\nr2\nr3\nr4\n");
    let shown = diff(&repo, new, UNSTAGED);
    let status = apply(&repo, new, UNSTAGED, &shown, vec![whole(&shown, 0)]).unwrap();
    assert_eq!(index(&repo, new), b"r1\nr2\nr3\nr4\n");
    assert!(status.unstaged.is_empty());
}

#[test]
fn offers_no_hunks_for_a_type_change_from_an_empty_file() {
    let repo = TempRepo::new();
    repo.commit_file("empty", "", "base");
    let head = String::from_utf8(repo.git(&["rev-parse", "HEAD"]).stdout).unwrap();
    fs::write(repo.path.join("target-blob"), "target").unwrap();
    let blob = String::from_utf8(repo.git(&["hash-object", "-w", "target-blob"]).stdout).unwrap();
    fs::remove_file(repo.path.join("target-blob")).unwrap();

    // Empty file -> symlink: a deletion without hunk, then a creation with one.
    repo.git(&[
        "update-index",
        "--cacheinfo",
        &format!("120000,{},empty", blob.trim()),
    ]);
    let shown = diff(&repo, "empty", STAGED);
    assert!(matches!(shown.kind, FileDiffKind::Text));
    assert!(shown.hunks.is_empty(), "{:?}", shown.patch);
    let result = apply_selection(
        &repo.path,
        b"empty",
        STAGED,
        shown.snapshot.as_deref().unwrap(),
        &[lines(0, &[0])],
    );
    assert_refused(result, "Invalid selection");

    // Empty file -> gitlink: classified as a submodule although the first header is a regular file's.
    repo.git(&[
        "update-index",
        "--cacheinfo",
        &format!("160000,{},empty", head.trim()),
    ]);
    assert!(matches!(
        diff(&repo, "empty", STAGED).kind,
        FileDiffKind::Submodule
    ));
}

#[cfg(unix)]
#[test]
fn stages_a_hunk_of_a_non_utf8_name_with_quote_path_off() {
    use std::{ffi::OsStr, os::unix::ffi::OsStrExt};

    let repo = TempRepo::new();
    repo.git(&["config", "core.quotePath", "false"]);
    let name = b"caf\xe9.txt";
    let file = repo.path.join(OsStr::from_bytes(name));
    fs::write(&file, "a\n").unwrap();
    repo.git(&["add", "--all"]);
    repo.git(&["commit", "--quiet", "-m", "base"]);
    fs::write(&file, "b\n").unwrap();
    let shown = file_diff(&repo.path, name, UNSTAGED).unwrap();
    assert!(matches!(shown.kind, FileDiffKind::Text));
    apply_selection(
        &repo.path,
        name,
        UNSTAGED,
        shown.snapshot.as_deref().unwrap(),
        &[whole(&shown, 0)],
    )
    .unwrap();
    let entry = repo.git(&["ls-files", "--stage", "-z"]).stdout;
    let id = String::from_utf8(entry[7..47].to_vec()).unwrap();
    assert_eq!(repo.git(&["cat-file", "blob", &id]).stdout, b"b\n");
}
