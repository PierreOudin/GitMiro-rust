//! GM-80: block resolution on throwaway repositories holding real merge conflicts. Every refusal compares the index
//! file, the stages, the object count, every working tree file and the status before and after.
use super::{
    BlockChoice, Chunk, ConflictBlocks, Edit, FAULT, Part, Resolution, apply, conflict_blocks,
    conflict_marker_line, hunk_range, join, merge, utc, write_new,
};
use crate::regression_tests::TempRepo;
use crate::{ConflictSide, StatusKind, repository_status, resolve_conflict_side};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

/// A file name with its base, current and incoming content.
pub(crate) type Sides<'a> = (
    &'a str,
    Option<&'a [u8]>,
    Option<&'a [u8]>,
    Option<&'a [u8]>,
);

/// Merges `incoming` into `current` over `base` for every file (`None`: absent on that side); `keep.txt` is a
/// neighbour no side changes.
pub(crate) fn conflicted(files: &[Sides]) -> TempRepo {
    let repo = TempRepo::new();
    let write_side = |side: usize| {
        for (name, base, current, incoming) in files {
            let path = repo.path.join(name);
            match [base, current, incoming][side] {
                Some(bytes) => fs::write(&path, bytes).unwrap(),
                None => {
                    let _ = fs::remove_file(&path);
                }
            }
        }
        repo.git(&["add", "-A"]);
        repo.git(&[
            "commit",
            "--quiet",
            "--allow-empty",
            "-m",
            ["base", "current", "incoming"][side],
        ]);
    };
    fs::write(repo.path.join("keep.txt"), "neighbour\n").unwrap();
    write_side(0);
    repo.git(&["checkout", "--quiet", "-b", "incoming"]);
    write_side(2);
    repo.git(&["checkout", "--quiet", "main"]);
    write_side(1);
    assert!(
        !repo
            .run(&["merge", "--no-edit", "incoming"])
            .status
            .success(),
        "the merge must conflict"
    );
    repo
}

fn text_conflict(base: &str, current: &str, incoming: &str) -> TempRepo {
    conflicted(&[(
        "f.txt",
        Some(base.as_bytes()),
        Some(current.as_bytes()),
        Some(incoming.as_bytes()),
    )])
}

fn ready(repo: &TempRepo, name: &str) -> (String, Vec<Chunk>, &'static str, Option<&'static str>) {
    match conflict_blocks(&repo.path, name.as_bytes()).unwrap() {
        ConflictBlocks::Ready {
            token,
            chunks,
            newline,
            edit_blocker,
        } => (token, chunks, newline, edit_blocker),
        ConflictBlocks::Unsupported { reason } => panic!("unsupported: {reason}"),
    }
}

fn unsupported(repo: &TempRepo, name: &str) -> String {
    match conflict_blocks(&repo.path, name.as_bytes()).unwrap() {
        ConflictBlocks::Unsupported { reason } => reason,
        ConflictBlocks::Ready { .. } => panic!("{name} should not be resolvable by blocks"),
    }
}

fn common(lines: &[&str]) -> Chunk {
    Chunk::Common {
        lines: lines.iter().map(|line| line.to_string()).collect(),
    }
}

fn block(current: &[&str], incoming: &[&str]) -> Chunk {
    Chunk::Conflict {
        current: current.iter().map(|line| line.to_string()).collect(),
        incoming: incoming.iter().map(|line| line.to_string()).collect(),
    }
}

fn keep(current: &[u32], incoming: &[u32], incoming_first: bool) -> Option<BlockChoice> {
    Some(BlockChoice {
        current: current.to_vec(),
        incoming: incoming.to_vec(),
        incoming_first,
    })
}

fn blocks(choices: Vec<Option<BlockChoice>>) -> Resolution {
    Resolution::Blocks { choices }
}

pub(crate) fn stages(repo: &TempRepo, name: &str) -> String {
    repo.text(&["ls-files", "--stage", "--", name])
}

/// Everything a refused resolution must leave as it was. `ls-files`, `count-objects` and `--no-optional-locks status`
/// never write the index, so its bytes compare exactly.
#[derive(Debug, PartialEq)]
pub(crate) struct State {
    pub(crate) index: Vec<u8>,
    pub(crate) stages: String,
    pub(crate) objects: String,
    pub(crate) files: BTreeMap<String, Vec<u8>>,
    pub(crate) status: String,
    /// Every file in the backup folder, complete or not.
    pub(crate) backups: Vec<String>,
}

pub(crate) fn state(repo: &TempRepo) -> State {
    fn walk(dir: &Path, prefix: &str, files: &mut BTreeMap<String, Vec<u8>>) {
        for entry in fs::read_dir(dir).unwrap() {
            let entry = entry.unwrap();
            let name = format!("{prefix}{}", entry.file_name().to_string_lossy());
            let kind = entry.file_type().unwrap();
            if name == ".git" {
                continue;
            } else if kind.is_dir() {
                walk(&entry.path(), &format!("{name}/"), files);
            } else if kind.is_symlink() {
                files.insert(
                    name,
                    fs::read_link(entry.path())
                        .unwrap()
                        .to_string_lossy()
                        .into_owned()
                        .into_bytes(),
                );
            } else {
                files.insert(name, fs::read(entry.path()).unwrap());
            }
        }
    }
    let mut files = BTreeMap::new();
    walk(&repo.path, "", &mut files);
    let index = fs::read(repo.path.join(".git/index")).unwrap();
    State {
        index,
        stages: repo.text(&["ls-files", "--stage"]),
        objects: repo.text(&["count-objects"]),
        files,
        status: repo.text(&["--no-optional-locks", "status", "--porcelain=v2"]),
        backups: fs::read_dir(repo.path.join(".git/gitmiro/conflict-backups"))
            .map(|entries| {
                let mut names: Vec<_> = entries
                    .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
                    .collect();
                names.sort();
                names
            })
            .unwrap_or_default(),
    }
}

/// Asserts the refusal and that nothing changed; returns the error.
fn refused(
    repo: &TempRepo,
    name: &str,
    token: &str,
    resolution: Resolution,
    stage: bool,
) -> String {
    let before = state(repo);
    let error = apply(&repo.path, name.as_bytes(), token, &resolution, stage)
        .err()
        .expect("the resolution must be refused");
    assert_eq!(
        state(repo),
        before,
        "a refusal must change nothing ({error})"
    );
    error
}

pub(crate) fn read(repo: &TempRepo, name: &str) -> Vec<u8> {
    fs::read(repo.path.join(name)).unwrap()
}

/// The resolution staged as the only entry of `name`, with these exact bytes.
fn assert_staged(repo: &TempRepo, name: &str, content: &[u8]) {
    let index = stages(repo, name);
    assert!(index.ends_with(&format!(" 0\t{name}")), "{index}");
    assert_eq!(
        repo.git(&["cat-file", "blob", &format!(":0:{name}")])
            .stdout,
        content
    );
}

const TEN: &str = "1\n2\n3\n4\n5\n6\n7\n8\n9\n10\n";

#[test]
fn splits_two_separate_blocks_and_stages_the_chosen_sides() {
    let repo = text_conflict(
        TEN,
        "1\n2 current\n3\n4\n5\n6\n7\n8 current\n9\n10\n",
        "1\n2 incoming\n3\n4\n5\n6\n7\n8 incoming\n9\n10\n",
    );
    let (token, chunks, newline, edit_blocker) = ready(&repo, "f.txt");
    assert_eq!(
        chunks,
        [
            common(&["1\n"]),
            block(&["2 current\n"], &["2 incoming\n"]),
            common(&["3\n", "4\n", "5\n", "6\n", "7\n"]),
            block(&["8 current\n"], &["8 incoming\n"]),
            common(&["9\n", "10\n"]),
        ]
    );
    assert_eq!((newline, edit_blocker), ("\n", None));
    let keep_file = read(&repo, "keep.txt");

    let status = apply(
        &repo.path,
        b"f.txt",
        &token,
        &blocks(vec![keep(&[0], &[], false), keep(&[], &[0], false)]),
        true,
    )
    .unwrap();
    let expected = b"1\n2 current\n3\n4\n5\n6\n7\n8 incoming\n9\n10\n";
    assert_eq!(read(&repo, "f.txt"), expected);
    assert_staged(&repo, "f.txt", expected);
    assert!(status.staged.iter().any(|entry| entry.path == "f.txt"));
    assert!(status.unstaged.iter().all(|entry| entry.path != "f.txt"));
    assert!(status.merging, "the merge still waits for its commit");
    assert_eq!(read(&repo, "keep.txt"), keep_file);
    assert!(!repo.path.join(".git/index.lock").exists());
}

#[test]
fn changes_that_touch_form_one_block_and_close_blocks_stay_apart() {
    // Current changes lines 2 and 5, incoming lines 3 and 6: each pair touches, line 4 separates them.
    let repo = text_conflict(
        "1\n2\n3\n4\n5\n6\n7\n",
        "1\n2c\n3\n4\n5c\n6\n7\n",
        "1\n2\n3i\n4\n5\n6i\n7\n",
    );
    let (_, chunks, ..) = ready(&repo, "f.txt");
    assert_eq!(
        chunks,
        [
            common(&["1\n"]),
            block(&["2c\n", "3\n"], &["2\n", "3i\n"]),
            common(&["4\n"]),
            block(&["5c\n", "6\n"], &["5\n", "6i\n"]),
            common(&["7\n"]),
        ]
    );
}

#[test]
fn keeps_both_sides_in_either_order_and_neither_as_a_decision() {
    let repo = text_conflict(
        "a\n-\nb\n-\nc\n",
        "a current\n-\nb current\n-\nc current\n",
        "a incoming\n-\nb incoming\n-\nc incoming\n",
    );
    let (token, chunks, ..) = ready(&repo, "f.txt");
    assert_eq!(
        chunks
            .iter()
            .filter(|chunk| matches!(chunk, Chunk::Conflict { .. }))
            .count(),
        3
    );
    let before = stages(&repo, "f.txt");
    let status = apply(
        &repo.path,
        b"f.txt",
        &token,
        &blocks(vec![
            keep(&[0], &[0], false),
            keep(&[0], &[0], true),
            keep(&[], &[], false),
        ]),
        false,
    )
    .unwrap();
    assert_eq!(
        read(&repo, "f.txt"),
        b"a current\na incoming\n-\nb incoming\nb current\n-\n"
    );
    // Written only: the stages and the conflict stay until the user stages.
    assert_eq!(stages(&repo, "f.txt"), before);
    assert!(
        status
            .unstaged
            .iter()
            .any(|entry| entry.path == "f.txt" && entry.kind == StatusKind::Conflicting)
    );
}

#[test]
fn refuses_an_undecided_block_and_invalid_choices() {
    let repo = text_conflict(
        TEN,
        "1\nc\n3\n4\n5\n6\n7\nc\n9\n10\n",
        "1\ni\n3\n4\n5\n6\n7\ni\n9\n10\n",
    );
    let (token, ..) = ready(&repo, "f.txt");
    let error = refused(
        &repo,
        "f.txt",
        &token,
        blocks(vec![keep(&[0], &[], false), None]),
        true,
    );
    assert!(
        error.contains("1 of 2 conflict blocks are still undecided"),
        "{error}"
    );
    for wrong in [
        vec![keep(&[0], &[], false)],
        vec![keep(&[1], &[], false), keep(&[0], &[], false)],
        vec![keep(&[0, 0], &[], false), keep(&[0], &[], false)],
    ] {
        refused(&repo, "f.txt", &token, blocks(wrong), true);
    }
}

#[test]
fn picks_single_lines_from_both_sides() {
    let repo = text_conflict("a\nx\nb\n", "a\nc1\nc2\nc3\nb\n", "a\ni1\ni2\nb\n");
    let (token, chunks, ..) = ready(&repo, "f.txt");
    assert_eq!(
        chunks[1],
        block(&["c1\n", "c2\n", "c3\n"], &["i1\n", "i2\n"])
    );
    refused(
        &repo,
        "f.txt",
        &token,
        blocks(vec![keep(&[2, 1], &[], false)]),
        true,
    );
    refused(
        &repo,
        "f.txt",
        &token,
        blocks(vec![keep(&[3], &[], false)]),
        true,
    );
    apply(
        &repo.path,
        b"f.txt",
        &token,
        &blocks(vec![keep(&[1], &[0, 1], true)]),
        true,
    )
    .unwrap();
    assert_staged(&repo, "f.txt", b"a\ni1\ni2\nc2\nb\n");
}

#[test]
fn writes_a_result_edited_by_hand_and_refuses_conflict_markers() {
    let repo = text_conflict("title\nx\n", "title\ncurrent\n", "title\nincoming\n");
    let (token, ..) = ready(&repo, "f.txt");
    let text = |text: &str| Resolution::Text {
        text: text.to_owned(),
    };
    for marked in [
        "title\n<<<<<<< HEAD\na\n=======\nb\n>>>>>>> incoming\n",
        "title\n>>>>>>>\n",
        "x\n||||||| base\n",
    ] {
        let error = refused(&repo, "f.txt", &token, text(marked), true);
        assert!(error.contains("conflict marker"), "{error}");
    }
    // A `=======` line alone is text, not a marker.
    apply(
        &repo.path,
        b"f.txt",
        &token,
        &text("title\n=======\nedited by hand\n"),
        true,
    )
    .unwrap();
    assert_staged(&repo, "f.txt", b"title\n=======\nedited by hand\n");
}

#[test]
fn adds_a_line_ending_between_sides_without_one_at_the_end_of_the_file() {
    let repo = text_conflict("a\nb", "a\ncurrent", "a\nincoming");
    let (token, chunks, ..) = ready(&repo, "f.txt");
    assert_eq!(
        chunks,
        [common(&["a\n"]), block(&["current"], &["incoming"])]
    );
    apply(
        &repo.path,
        b"f.txt",
        &token,
        &blocks(vec![keep(&[0], &[0], false)]),
        true,
    )
    .unwrap();
    assert_staged(&repo, "f.txt", b"a\ncurrent\nincoming");
}

#[test]
fn ends_without_a_line_ending_when_only_one_side_lacks_it() {
    let repo = text_conflict("a\nb\n", "a\ncurrent", "a\nincoming\n");
    let (token, chunks, ..) = ready(&repo, "f.txt");
    assert_eq!(
        chunks,
        [common(&["a\n"]), block(&["current"], &["incoming\n"])]
    );
    apply(
        &repo.path,
        b"f.txt",
        &token,
        &blocks(vec![keep(&[0], &[], false)]),
        true,
    )
    .unwrap();
    assert_staged(&repo, "f.txt", b"a\ncurrent");
}

#[test]
fn keeps_crlf_line_endings_for_blocks_and_hand_edits() {
    let repo = text_conflict(
        "a\r\nb\r\nc\r\n",
        "a\r\ncurrent\r\nc\r\n",
        "a\r\nincoming\r\nc\r\n",
    );
    let (token, _, newline, edit_blocker) = ready(&repo, "f.txt");
    assert_eq!((newline, edit_blocker), ("\r\n", None));
    apply(
        &repo.path,
        b"f.txt",
        &token,
        &Resolution::Text {
            text: "a\nedited\nc\n".to_owned(),
        },
        true,
    )
    .unwrap();
    assert_staged(&repo, "f.txt", b"a\r\nedited\r\nc\r\n");
    assert_eq!(read(&repo, "f.txt"), b"a\r\nedited\r\nc\r\n");
}

#[test]
fn writes_the_working_tree_form_with_autocrlf() {
    let repo = TempRepo::new();
    repo.git(&["config", "core.autocrlf", "true"]);
    repo.commit_file("f.txt", "a\nb\nc\n", "base");
    repo.git(&["checkout", "--quiet", "-b", "incoming"]);
    repo.commit_file("f.txt", "a\nincoming\nc\n", "incoming");
    repo.git(&["checkout", "--quiet", "main"]);
    repo.commit_file("f.txt", "a\ncurrent\nc\n", "current");
    assert!(!repo.run(&["merge", "incoming"]).status.success());
    let (token, _, newline, _) = ready(&repo, "f.txt");
    assert_eq!(newline, "\n", "the stages hold the repository form");
    apply(
        &repo.path,
        b"f.txt",
        &token,
        &blocks(vec![keep(&[], &[0], false)]),
        true,
    )
    .unwrap();
    assert_staged(&repo, "f.txt", b"a\nincoming\nc\n");
    assert_eq!(
        read(&repo, "f.txt"),
        b"a\r\nincoming\r\nc\r\n",
        "checked out as Git would"
    );
    assert!(repository_status(&repo.path).unwrap().unstaged.is_empty());
}

#[test]
fn resolves_one_of_two_conflicting_files_without_touching_the_other() {
    let repo = conflicted(&[
        (
            "one.txt",
            Some(b"x\n"),
            Some(b"one current\n"),
            Some(b"one incoming\n"),
        ),
        (
            "two.txt",
            Some(b"y\n"),
            Some(b"two current\n"),
            Some(b"two incoming\n"),
        ),
    ]);
    let (token, ..) = ready(&repo, "one.txt");
    let (two_stages, two_file) = (stages(&repo, "two.txt"), read(&repo, "two.txt"));
    apply(
        &repo.path,
        b"one.txt",
        &token,
        &blocks(vec![keep(&[], &[0], false)]),
        true,
    )
    .unwrap();
    assert_staged(&repo, "one.txt", b"one incoming\n");
    assert_eq!(
        (stages(&repo, "two.txt"), read(&repo, "two.txt")),
        (two_stages, two_file)
    );
    // The other file's token is unaffected by this resolution: its own stages and bytes did not change.
    let (token, ..) = ready(&repo, "two.txt");
    apply(
        &repo.path,
        b"two.txt",
        &token,
        &blocks(vec![keep(&[0], &[], false)]),
        false,
    )
    .unwrap();
}

#[test]
fn reads_an_add_add_conflict_against_an_empty_base() {
    let repo = conflicted(&[(
        "f.txt",
        None,
        Some(b"same\ncurrent\nend\n"),
        Some(b"same\nincoming\nend\n"),
    )]);
    let (token, chunks, ..) = ready(&repo, "f.txt");
    assert_eq!(
        chunks,
        [
            common(&["same\n"]),
            block(&["current\n"], &["incoming\n"]),
            common(&["end\n"])
        ]
    );
    apply(
        &repo.path,
        b"f.txt",
        &token,
        &blocks(vec![keep(&[0], &[0], false)]),
        true,
    )
    .unwrap();
    assert_staged(&repo, "f.txt", b"same\ncurrent\nincoming\nend\n");
}

#[test]
fn keeps_the_exact_bytes_of_a_file_that_is_not_utf8() {
    // Latin-1 "café": the page sees replacement characters, the blocks write the original bytes.
    let repo = conflicted(&[(
        "f.txt",
        Some(b"caf\xe9\nx\n"),
        Some(b"caf\xe9\ncurrent \xe9\n"),
        Some(b"caf\xe9\nincoming\n"),
    )]);
    let (token, chunks, _, edit_blocker) = ready(&repo, "f.txt");
    assert_eq!(chunks[0], common(&["caf\u{fffd}\n"]));
    assert!(edit_blocker.unwrap().contains("not valid UTF-8"));
    let error = refused(
        &repo,
        "f.txt",
        &token,
        Resolution::Text {
            text: "café\n".to_owned(),
        },
        true,
    );
    assert!(error.contains("not valid UTF-8"), "{error}");
    apply(
        &repo.path,
        b"f.txt",
        &token,
        &blocks(vec![keep(&[0], &[], false)]),
        true,
    )
    .unwrap();
    assert_staged(&repo, "f.txt", b"caf\xe9\ncurrent \xe9\n");
}

#[test]
fn allows_only_block_choices_when_line_endings_are_mixed() {
    let repo = text_conflict("a\r\nb\nc\n", "a\r\ncurrent\nc\n", "a\r\nincoming\nc\n");
    let (token, _, newline, edit_blocker) = ready(&repo, "f.txt");
    assert_eq!(newline, "\n");
    assert!(edit_blocker.unwrap().contains("mixes line endings"));
    refused(
        &repo,
        "f.txt",
        &token,
        Resolution::Text {
            text: "a\ncurrent\nc\n".to_owned(),
        },
        true,
    );
    apply(
        &repo.path,
        b"f.txt",
        &token,
        &blocks(vec![keep(&[0], &[], false)]),
        true,
    )
    .unwrap();
    assert_staged(&repo, "f.txt", b"a\r\ncurrent\nc\n");
}

#[test]
fn refuses_binary_large_filtered_and_one_sided_conflicts_but_keeps_whole_side() {
    let big = |label: &str| format!("{label}\n{}", "x".repeat(600 * 1024)).into_bytes();
    let repo = conflicted(&[
        (
            "binary.bin",
            Some(b"a\0base"),
            Some(b"a\0current"),
            Some(b"a\0incoming"),
        ),
        (
            "big.txt",
            Some(&big("base")),
            Some(&big("current")),
            Some(&big("incoming")),
        ),
        ("deleted.txt", Some(b"base\n"), Some(b"current\n"), None),
        (
            "lfs.txt",
            Some(b"base\n"),
            Some(b"current\n"),
            Some(b"incoming\n"),
        ),
    ]);
    assert!(unsupported(&repo, "binary.bin").contains("Binary"));
    assert!(unsupported(&repo, "big.txt").contains("512 KiB"));
    assert!(unsupported(&repo, "deleted.txt").contains("deleted"));
    fs::write(repo.path.join(".gitattributes"), "lfs.txt filter=lfs\n").unwrap();
    assert!(unsupported(&repo, "lfs.txt").contains("filter"));
    fs::write(repo.path.join(".gitattributes"), "lfs.txt -merge\n").unwrap();
    assert!(unsupported(&repo, "lfs.txt").contains("binary"));
    // A token is never given for these; whatever the page sends is refused.
    let error = refused(&repo, "deleted.txt", "forged", blocks(vec![]), true);
    assert!(error.contains("deleted"), "{error}");
    resolve_conflict_side(&repo.path, b"deleted.txt", ConflictSide::Incoming).unwrap();
}

#[test]
fn refuses_symlink_submodule_and_both_deleted_index_entries() {
    let repo = TempRepo::new();
    repo.commit_file("keep.txt", "neighbour\n", "base");
    let blob = String::from_utf8(repo.git(&["hash-object", "-w", "keep.txt"]).stdout).unwrap();
    let commit = repo.text(&["rev-parse", "HEAD"]);
    let blob = blob.trim();
    let entries = format!(
        "120000 {blob} 1\tlink\n120000 {blob} 2\tlink\n120000 {blob} 3\tlink\n\
         160000 {commit} 1\tmodule\n160000 {commit} 2\tmodule\n160000 {commit} 3\tmodule\n\
         100644 {blob} 1\tgone.txt\n"
    );
    let mut child = crate::git_command()
        .arg("-C")
        .arg(&repo.path)
        .args(["update-index", "--index-info"])
        .stdin(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    std::io::Write::write_all(child.stdin.as_mut().unwrap(), entries.as_bytes()).unwrap();
    assert!(child.wait().unwrap().success());
    assert!(unsupported(&repo, "link").contains("Symbolic link"));
    assert!(unsupported(&repo, "module").contains("Submodule"));
    assert!(unsupported(&repo, "gone.txt").contains("deleted"));
}

#[test]
fn refuses_when_the_working_tree_changed_after_reading() {
    let repo = text_conflict("a\nx\n", "a\ncurrent\n", "a\nincoming\n");
    let (token, ..) = ready(&repo, "f.txt");
    fs::write(repo.path.join("f.txt"), "edited in another editor\n").unwrap();
    let error = refused(
        &repo,
        "f.txt",
        &token,
        blocks(vec![keep(&[0], &[], false)]),
        true,
    );
    assert!(error.contains("changed since it was shown"), "{error}");
    assert_eq!(read(&repo, "f.txt"), b"edited in another editor\n");
}

#[test]
fn refuses_when_the_index_changed_after_reading() {
    let repo = text_conflict("a\nx\n", "a\ncurrent\n", "a\nincoming\n");
    let (token, ..) = ready(&repo, "f.txt");
    // Another tool replaces the incoming stage.
    let other = repo.text(&["rev-parse", "HEAD:keep.txt"]);
    let current = repo.text(&["rev-parse", ":2:f.txt"]);
    let base = repo.text(&["rev-parse", ":1:f.txt"]);
    let mut child = crate::git_command()
        .arg("-C")
        .arg(&repo.path)
        .args(["update-index", "--index-info"])
        .stdin(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let entries = format!(
        "0 0000000000000000000000000000000000000000\tf.txt\n100644 {base} 1\tf.txt\n100644 {current} 2\tf.txt\n100644 {other} 3\tf.txt\n"
    );
    std::io::Write::write_all(child.stdin.as_mut().unwrap(), entries.as_bytes()).unwrap();
    assert!(child.wait().unwrap().success());
    let error = refused(
        &repo,
        "f.txt",
        &token,
        blocks(vec![keep(&[0], &[], false)]),
        true,
    );
    assert!(error.contains("changed since it was shown"), "{error}");

    // Another resolution (`git add`) leaves no conflict to resolve.
    repo.git(&["add", "f.txt"]);
    let error = refused(
        &repo,
        "f.txt",
        &token,
        blocks(vec![keep(&[0], &[], false)]),
        true,
    );
    assert!(error.contains("no longer in conflict"), "{error}");
    assert!(conflict_blocks(&repo.path, b"f.txt").is_err());
}

#[test]
fn refuses_a_token_from_another_repository() {
    let first = text_conflict("a\nx\n", "a\ncurrent\n", "a\nincoming\n");
    let second = text_conflict("a\nx\n", "a\ncurrent\n", "a\nincoming\n");
    let (token, ..) = ready(&first, "f.txt");
    refused(
        &second,
        "f.txt",
        &token,
        blocks(vec![keep(&[0], &[], false)]),
        true,
    );
}

#[test]
fn refuses_while_another_git_holds_the_index_lock() {
    let repo = text_conflict("a\nx\n", "a\ncurrent\n", "a\nincoming\n");
    let (token, ..) = ready(&repo, "f.txt");
    let lock = repo.path.join(".git/index.lock");
    fs::write(&lock, b"").unwrap();
    let error = refused(
        &repo,
        "f.txt",
        &token,
        blocks(vec![keep(&[0], &[], false)]),
        false,
    );
    assert!(error.contains("index.lock"), "{error}");
    assert!(lock.exists(), "another process's lock is never removed");
    fs::remove_file(&lock).unwrap();
    apply(
        &repo.path,
        b"f.txt",
        &token,
        &blocks(vec![keep(&[0], &[], false)]),
        true,
    )
    .unwrap();
}

#[test]
fn refuses_a_read_only_file_without_changing_the_index() {
    let repo = text_conflict("a\nx\n", "a\ncurrent\n", "a\nincoming\n");
    let (token, ..) = ready(&repo, "f.txt");
    let file = repo.path.join("f.txt");
    let mut permissions = fs::metadata(&file).unwrap().permissions();
    permissions.set_readonly(true);
    fs::set_permissions(&file, permissions.clone()).unwrap();
    let (index, worktree) = (
        fs::read(repo.path.join(".git/index")).unwrap(),
        read(&repo, "f.txt"),
    );
    let error = apply(
        &repo.path,
        b"f.txt",
        &token,
        &blocks(vec![keep(&[0], &[], false)]),
        true,
    )
    .err()
    .expect("must fail");
    assert!(error.contains("Permission denied"), "{error}");
    assert_eq!(
        (
            fs::read(repo.path.join(".git/index")).unwrap(),
            read(&repo, "f.txt")
        ),
        (index, worktree)
    );
    assert!(!repo.path.join(".git/index.lock").exists());
    #[allow(clippy::permissions_set_readonly_false)]
    permissions.set_readonly(false);
    fs::set_permissions(&file, permissions).unwrap();
}

#[test]
fn refuses_to_stage_into_a_split_index() {
    let repo = text_conflict("a\nx\n", "a\ncurrent\n", "a\nincoming\n");
    repo.git(&["update-index", "--split-index"]);
    let (token, ..) = ready(&repo, "f.txt");
    let error = refused(
        &repo,
        "f.txt",
        &token,
        blocks(vec![keep(&[0], &[], false)]),
        true,
    );
    assert!(error.contains("split index"), "{error}");
    apply(
        &repo.path,
        b"f.txt",
        &token,
        &blocks(vec![keep(&[0], &[], false)]),
        false,
    )
    .unwrap();
    assert_eq!(read(&repo, "f.txt"), b"a\ncurrent\n");
}

/// Windows only: a reader holding the index without delete sharing makes the final rename fail after the file was
/// written, the one failure that leaves a half-done resolution.
#[cfg(windows)]
#[test]
fn a_failed_staging_leaves_the_written_file_and_the_conflict_stages() {
    use std::os::windows::fs::OpenOptionsExt;
    let repo = text_conflict("a\nx\n", "a\ncurrent\n", "a\nincoming\n");
    let (token, ..) = ready(&repo, "f.txt");
    let before = stages(&repo, "f.txt");
    let holder = fs::OpenOptions::new()
        .read(true)
        .share_mode(0x1 | 0x2)
        .open(repo.path.join(".git/index"))
        .unwrap();
    let error = apply(
        &repo.path,
        b"f.txt",
        &token,
        &blocks(vec![keep(&[0], &[], false)]),
        true,
    )
    .err()
    .expect("must fail");
    drop(holder);
    assert!(
        error.starts_with("The resolution was written to the file but not staged"),
        "{error}"
    );
    assert_eq!(read(&repo, "f.txt"), b"a\ncurrent\n");
    assert_eq!(
        stages(&repo, "f.txt"),
        before,
        "the conflict is still in the index"
    );
    let leftovers: Vec<_> = fs::read_dir(repo.path.join(".git"))
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with("index."))
        .collect();
    assert!(
        leftovers.is_empty(),
        "no lock or index copy left: {leftovers:?}"
    );
    // Staging again from a fresh read works.
    let (token, ..) = ready(&repo, "f.txt");
    apply(
        &repo.path,
        b"f.txt",
        &token,
        &blocks(vec![keep(&[0], &[], false)]),
        true,
    )
    .unwrap();
    assert_staged(&repo, "f.txt", b"a\ncurrent\n");
}

#[test]
fn refuses_a_file_replaced_by_a_symbolic_link() {
    let repo = text_conflict("a\nx\n", "a\ncurrent\n", "a\nincoming\n");
    let (token, ..) = ready(&repo, "f.txt");
    fs::remove_file(repo.path.join("f.txt")).unwrap();
    #[cfg(unix)]
    let linked = std::os::unix::fs::symlink("keep.txt", repo.path.join("f.txt")).is_ok();
    #[cfg(windows)]
    let linked = std::os::windows::fs::symlink_file("keep.txt", repo.path.join("f.txt")).is_ok();
    if !linked {
        eprintln!(
            "skipped: symbolic links cannot be created here (Windows without Developer Mode)"
        );
        return;
    }
    assert!(unsupported(&repo, "f.txt").contains("link"));
    refused(
        &repo,
        "f.txt",
        &token,
        blocks(vec![keep(&[0], &[], false)]),
        true,
    );
    assert_eq!(read(&repo, "keep.txt"), b"neighbour\n");
}

#[test]
fn refuses_invalid_paths_and_files_not_in_conflict() {
    let repo = text_conflict("a\nx\n", "a\ncurrent\n", "a\nincoming\n");
    let (token, ..) = ready(&repo, "f.txt");
    for path in [&b""[..], b"a\0b", b"../f.txt", b"keep.txt", b"missing.txt"] {
        let before = state(&repo);
        assert!(
            apply(
                &repo.path,
                path,
                &token,
                &blocks(vec![keep(&[0], &[], false)]),
                true
            )
            .is_err()
        );
        assert!(conflict_blocks(&repo.path, path).is_err());
        assert_eq!(state(&repo), before);
    }
}

/// Git's output in `root`, trimmed.
pub(crate) fn git_text(root: &Path, args: &[&str]) -> String {
    let output = crate::git_command()
        .arg("-C")
        .arg(root)
        .args(args)
        .output()
        .unwrap();
    assert!(output.status.success(), "git {args:?}");
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

/// One backup as the documented procedure finds it: its description and its `.orig` file.
pub(crate) struct Backup {
    pub(crate) description: BTreeMap<String, String>,
    pub(crate) original: PathBuf,
}

/// The documented restoration, step 1: the complete backups (a published `.txt`) of `path` in the Git directory of
/// `root`, oldest first (names sort by time).
pub(crate) fn backups_of(root: &Path, path: &[u8]) -> Vec<Backup> {
    let dir = PathBuf::from(git_text(
        root,
        &[
            "rev-parse",
            "--path-format=absolute",
            "--git-path",
            "gitmiro/conflict-backups",
        ],
    ));
    let hex: String = path.iter().map(|byte| format!("{byte:02x}")).collect();
    let mut names: Vec<_> = fs::read_dir(&dir)
        .map(|entries| {
            entries
                .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
                .filter(|name| name.ends_with(".txt"))
                .collect()
        })
        .unwrap_or_default();
    names.sort();
    names
        .into_iter()
        .map(|name| {
            let text = fs::read_to_string(dir.join(&name)).unwrap();
            let description: BTreeMap<_, _> = text
                .lines()
                .filter_map(|line| line.split_once(' '))
                .map(|(key, value)| (key.to_owned(), value.to_owned()))
                .collect();
            assert_eq!(description["id"], name.trim_end_matches(".txt"));
            Backup {
                original: dir.join(format!("{}.orig", description["id"])),
                description,
            }
        })
        .filter(|backup| backup.description["path-hex"] == hex)
        .collect()
}

/// Step 2: checks the backup's integrity with `git hash-object --no-filters`, then copies its bytes to `to`.
fn restore_to(root: &Path, backup: &Backup, to: &Path) {
    let object = git_text(
        root,
        &[
            "hash-object",
            "--no-filters",
            backup.original.to_str().unwrap(),
        ],
    );
    assert_eq!(object, backup.description["object"], "integrity");
    fs::copy(&backup.original, to).unwrap();
}

/// Step 3: whether the working tree file still holds what GitMiro wrote, the only case where putting the backup back
/// in place loses nothing.
pub(crate) fn unchanged_since_written(root: &Path, name: &str, backup: &Backup) -> bool {
    git_text(root, &["hash-object", "--no-filters", "--", name])
        == backup.description["written-object"]
}

/// The backed up bytes of `name`, restored through the documented procedure into a temporary folder.
pub(crate) fn restored(repo: &TempRepo, backup: &Backup) -> Vec<u8> {
    let to = repo.path.join(".git/restored-for-test");
    restore_to(&repo.path, backup, &to);
    let bytes = fs::read(&to).unwrap();
    fs::remove_file(&to).unwrap();
    bytes
}

/// Runs `run` with the injected fault; a simulated crash comes back as `Err`.
pub(crate) fn with_fault<T>(
    point: &'static str,
    crash: bool,
    run: impl FnOnce() -> T,
) -> std::thread::Result<T> {
    FAULT.set(Some((point, crash)));
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(run));
    FAULT.set(None);
    result
}

/// A conflict whose file the user already edited by hand before opening the resolver.
fn edited_conflict(edited: &[u8]) -> (TempRepo, String) {
    let repo = text_conflict("a\nx\nz\n", "a\ncurrent\nz\n", "a\nincoming\nz\n");
    fs::write(repo.path.join("f.txt"), edited).unwrap();
    let (token, ..) = ready(&repo, "f.txt");
    (repo, token)
}

const EDITED: &[u8] = b"a\n<<<<<<< HEAD\ncurrent\nmy own fix, kept by hand\n>>>>>>> incoming\nz\n";

#[test]
fn backs_up_edits_made_by_hand_before_the_conflict_was_shown() {
    let edits: [&[u8]; 5] = [
        EDITED,
        b"a\r\n<<<<<<< HEAD\r\ncurrent\r\n=======\r\nmine \xe9t\xe9 \xff\r\n",
        b"a\ncurrent\nincoming\nz\npersonal note without a final newline",
        b"\0binary\0bytes\0",
        b"",
    ];
    for (index, edited) in edits.into_iter().enumerate() {
        let (repo, token) = edited_conflict(edited);
        let stage = index % 2 == 0;
        apply(
            &repo.path,
            b"f.txt",
            &token,
            &blocks(vec![keep(&[0], &[0], false)]),
            stage,
        )
        .unwrap();
        let result = b"a\ncurrent\nincoming\nz\n";
        assert_eq!(read(&repo, "f.txt"), result);
        if stage {
            assert_staged(&repo, "f.txt", result);
        } else {
            assert_eq!(stages(&repo, "f.txt").lines().count(), 3, "not staged");
        }
        let found = backups_of(&repo.path, b"f.txt");
        assert_eq!(found.len(), 1);
        let backup = &found[0];
        assert_eq!(restored(&repo, backup), edited, "edit {index}");
        assert_eq!(backup.description["size"], edited.len().to_string());
        assert_eq!(backup.description["path"], "f.txt");
        assert_eq!(
            backup.description["action"],
            if stage {
                "write-and-stage"
            } else {
                "write-only"
            }
        );
        // Not in the working tree, the index or the status.
        let status = repo.text(&[
            "status",
            "--porcelain",
            "--untracked-files=all",
            "--ignored",
        ]);
        assert!(!status.contains("gitmiro"), "{status}");
        assert!(!repo.text(&["ls-files", "--stage"]).contains("gitmiro"));
        // Putting it back in place is safe only while the file holds what GitMiro wrote.
        assert!(unchanged_since_written(&repo.path, "f.txt", backup));
        restore_to(&repo.path, backup, &repo.path.join("f.txt"));
        assert_eq!(read(&repo, "f.txt"), edited);
        assert!(!unchanged_since_written(&repo.path, "f.txt", backup) || edited == result);
    }
}

#[test]
fn keeps_one_backup_per_resolution_in_the_linked_worktree_git_directory() {
    let repo = TempRepo::new();
    repo.commit_file("f.txt", "a\nx\n", "base");
    repo.git(&["branch", "incoming"]);
    repo.commit_file("f.txt", "a\ncurrent\n", "current");
    repo.git(&["checkout", "--quiet", "incoming"]);
    repo.commit_file("f.txt", "a\nincoming\n", "incoming");
    repo.git(&["checkout", "--quiet", "main"]);
    let linked = repo.path.join("linked");
    repo.git(&[
        "worktree", "add", "--quiet", "-b", "other", "linked", "main",
    ]);
    let merge = crate::git_command()
        .arg("-C")
        .arg(&linked)
        .args(["merge", "--no-edit", "incoming"])
        .output()
        .unwrap();
    assert!(!merge.status.success(), "the merge must conflict");
    assert!(linked.join(".git").is_file(), "a linked worktree");
    for round in 0..2 {
        fs::write(linked.join("f.txt"), format!("edited by hand {round}\n")).unwrap();
        let ConflictBlocks::Ready { token, .. } = conflict_blocks(&linked, b"f.txt").unwrap()
        else {
            panic!("ready");
        };
        apply(
            &linked,
            b"f.txt",
            &token,
            &blocks(vec![keep(&[0], &[], false)]),
            false,
        )
        .unwrap();
    }
    let found = backups_of(&linked, b"f.txt");
    assert_eq!(found.len(), 2);
    // Canonical paths: Git prints the long form of a temp folder Windows may name 8.3 (RUNNER~1).
    let expected_dir = fs::canonicalize(
        repo.path
            .join(".git/worktrees/linked/gitmiro/conflict-backups"),
    )
    .unwrap();
    for (round, backup) in found.iter().enumerate() {
        assert_eq!(
            fs::canonicalize(backup.original.parent().expect("backup has a parent")).unwrap(),
            expected_dir,
            "backup must be in the linked worktree's Git directory: {}",
            backup.original.display()
        );
        let to = repo.path.join(format!(".git/restored-{round}"));
        restore_to(&linked, backup, &to);
        assert_eq!(
            fs::read(&to).unwrap(),
            format!("edited by hand {round}\n").as_bytes()
        );
    }
    assert!(
        !repo.path.join(".git/gitmiro").exists(),
        "nothing in the main worktree's folder"
    );
}

#[test]
fn refuses_when_the_backup_folder_cannot_be_created() {
    let (repo, token) = edited_conflict(EDITED);
    // A file where GitMiro's folder goes.
    fs::write(repo.path.join(".git/gitmiro"), b"in the way").unwrap();
    let error = refused(
        &repo,
        "f.txt",
        &token,
        blocks(vec![keep(&[0], &[], false)]),
        true,
    );
    assert!(
        error.contains("backup folder") && error.contains("nothing was written"),
        "{error}"
    );
    assert_eq!(read(&repo, "f.txt"), EDITED);
    fs::remove_file(repo.path.join(".git/gitmiro")).unwrap();
    apply(
        &repo.path,
        b"f.txt",
        &token,
        &blocks(vec![keep(&[0], &[], false)]),
        true,
    )
    .unwrap();
    assert_eq!(
        restored(&repo, &backups_of(&repo.path, b"f.txt")[0]),
        EDITED
    );
}

#[test]
fn refuses_when_the_backup_folder_cannot_be_written() {
    let (repo, token) = edited_conflict(EDITED);
    let dir = repo.path.join(".git/gitmiro/conflict-backups");
    fs::create_dir_all(&dir).unwrap();
    #[cfg(windows)]
    let (deny, allow) = {
        // Everyone (S-1-1-0) may not add a file or a folder.
        let icacls = |args: &[&str]| {
            assert!(
                std::process::Command::new("icacls")
                    .arg(&dir)
                    .args(args)
                    .output()
                    .unwrap()
                    .status
                    .success()
            )
        };
        (
            move || icacls(&["/deny", "*S-1-1-0:(WD,AD)"]),
            move || icacls(&["/remove:d", "*S-1-1-0"]),
        )
    };
    #[cfg(unix)]
    let (deny, allow) = {
        use std::os::unix::fs::PermissionsExt;
        let mode = |mode| fs::set_permissions(&dir, fs::Permissions::from_mode(mode)).unwrap();
        (move || mode(0o500), move || mode(0o700))
    };
    deny();
    if fs::write(dir.join("probe"), b"").is_ok() {
        allow();
        eprintln!("skipped: permissions are not enforced here (running as root)");
        return;
    }
    let error = refused(
        &repo,
        "f.txt",
        &token,
        blocks(vec![keep(&[0], &[], false)]),
        true,
    );
    allow();
    assert!(
        error.starts_with("Could not back up the file") && error.contains("nothing was written"),
        "{error}"
    );
    assert_eq!(read(&repo, "f.txt"), EDITED);
}

/// Unix only: a folder others can read is not private; GitMiro refuses rather than widen who sees the file.
#[cfg(unix)]
#[test]
fn refuses_a_backup_folder_others_can_read() {
    use std::os::unix::fs::PermissionsExt;
    let (repo, token) = edited_conflict(EDITED);
    let dir = repo.path.join(".git/gitmiro/conflict-backups");
    fs::create_dir_all(&dir).unwrap();
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
    let error = refused(
        &repo,
        "f.txt",
        &token,
        blocks(vec![keep(&[0], &[], false)]),
        true,
    );
    assert!(error.contains("not private"), "{error}");
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
    apply(
        &repo.path,
        b"f.txt",
        &token,
        &blocks(vec![keep(&[0], &[], false)]),
        true,
    )
    .unwrap();
    let backup = &backups_of(&repo.path, b"f.txt")[0];
    for file in [
        backup.original.clone(),
        backup.original.with_extension("txt"),
    ] {
        assert_eq!(
            fs::metadata(file).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
}

#[test]
fn a_failed_or_interrupted_backup_write_changes_nothing() {
    let (repo, token) = edited_conflict(EDITED);
    let choice = || blocks(vec![keep(&[0], &[], false)]);
    // Fails while the temporary file is half written: it is removed, nothing is published.
    let error = with_fault("backup-write", false, || {
        refused(&repo, "f.txt", &token, choice(), true)
    })
    .unwrap();
    assert!(error.starts_with("Could not back up the file"), "{error}");
    // Simulated crash at the same point: the incomplete temporary file stays, never under a published name.
    let before = state(&repo);
    assert!(
        with_fault("backup-write", true, || apply(
            &repo.path,
            b"f.txt",
            &token,
            &choice(),
            true
        ))
        .is_err()
    );
    let after = state(&repo);
    assert_eq!(after.backups.len(), 1);
    assert!(
        after.backups[0].ends_with(".orig.tmp"),
        "{:?}",
        after.backups
    );
    assert_eq!(
        State {
            backups: Vec::new(),
            ..after
        },
        before,
        "no change but the temporary file"
    );
    assert!(
        backups_of(&repo.path, b"f.txt").is_empty(),
        "an incomplete backup is never listed"
    );
    // The next resolution works and is backed up completely.
    apply(&repo.path, b"f.txt", &token, &choice(), true).unwrap();
    assert_eq!(
        restored(&repo, &backups_of(&repo.path, b"f.txt")[0]),
        EDITED
    );
}

#[test]
fn never_replaces_a_backup_with_the_same_name() {
    let repo = TempRepo::new();
    let dir = repo.path.join(".git");
    write_new(&dir, "same.orig", b"first").unwrap();
    let error = write_new(&dir, "same.orig", b"second").unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::AlreadyExists);
    assert_eq!(fs::read(dir.join("same.orig")).unwrap(), b"first");
    assert!(
        !dir.join("same.orig.tmp").exists(),
        "temporary file removed"
    );
}

#[test]
fn a_failure_after_the_backup_leaves_the_file_and_index_and_keeps_the_backup() {
    let (repo, token) = edited_conflict(EDITED);
    let before = state(&repo);
    let error = with_fault("before-write", false, || {
        apply(
            &repo.path,
            b"f.txt",
            &token,
            &blocks(vec![keep(&[0], &[], false)]),
            true,
        )
    })
    .unwrap()
    .err()
    .expect("must fail");
    assert!(
        error.contains("previous content was put back") && error.contains("backed up as"),
        "{error}"
    );
    let after = state(&repo);
    assert_eq!(
        State {
            backups: before.backups.clone(),
            ..after
        },
        before
    );
    assert_eq!(
        restored(&repo, &backups_of(&repo.path, b"f.txt")[0]),
        EDITED
    );
}

#[test]
fn a_write_that_fails_midway_puts_the_file_back_and_keeps_the_backup() {
    let (repo, token) = edited_conflict(EDITED);
    let before = state(&repo);
    let error = with_fault("mid-write", false, || {
        apply(
            &repo.path,
            b"f.txt",
            &token,
            &blocks(vec![keep(&[0], &[], false)]),
            true,
        )
    })
    .unwrap()
    .err()
    .expect("must fail");
    assert!(error.contains("previous content was put back"), "{error}");
    let after = state(&repo);
    assert_eq!(
        State {
            backups: before.backups.clone(),
            ..after
        },
        before
    );
    assert_eq!(
        restored(&repo, &backups_of(&repo.path, b"f.txt")[0]),
        EDITED
    );
}

/// A simulation, not an observed crash: a panic halfway through the write skips the code that puts the old bytes
/// back, leaving the file part new, part old, as a crash would (the index lock is still removed while unwinding).
#[test]
fn a_simulated_crash_while_writing_leaves_a_recoverable_backup() {
    let (repo, token) = edited_conflict(EDITED);
    let conflict = stages(&repo, "f.txt");
    assert!(
        with_fault("mid-write", true, || {
            apply(
                &repo.path,
                b"f.txt",
                &token,
                &blocks(vec![keep(&[0], &[], false)]),
                true,
            )
        })
        .is_err()
    );
    let partial = read(&repo, "f.txt");
    assert!(
        partial != EDITED && partial != b"a\ncurrent\nz\n",
        "the file is left partial"
    );
    assert_eq!(
        stages(&repo, "f.txt"),
        conflict,
        "the conflict is still in the index"
    );
    let backup = &backups_of(&repo.path, b"f.txt")[0];
    assert!(!unchanged_since_written(&repo.path, "f.txt", backup));
    assert_eq!(restored(&repo, backup), EDITED);
}

#[test]
fn a_failed_staging_keeps_the_written_file_and_the_backup() {
    let (repo, token) = edited_conflict(EDITED);
    let conflict = stages(&repo, "f.txt");
    let error = with_fault("stage", false, || {
        apply(
            &repo.path,
            b"f.txt",
            &token,
            &blocks(vec![keep(&[0], &[], false)]),
            true,
        )
    })
    .unwrap()
    .err()
    .expect("must fail");
    assert!(
        error.starts_with("The resolution was written to the file but not staged")
            && error.contains("backed up as"),
        "{error}"
    );
    assert_eq!(read(&repo, "f.txt"), b"a\ncurrent\nz\n");
    assert_eq!(stages(&repo, "f.txt"), conflict);
    assert!(!repo.path.join(".git/index.lock").exists());
    let backup = &backups_of(&repo.path, b"f.txt")[0];
    assert!(unchanged_since_written(&repo.path, "f.txt", backup));
    assert_eq!(restored(&repo, backup), EDITED);
}

/// Windows only: another program holding the file open for writing makes the open fail before any backup.
#[cfg(windows)]
#[test]
fn refuses_while_another_program_has_the_file_open_for_writing() {
    let (repo, token) = edited_conflict(EDITED);
    let holder = fs::OpenOptions::new()
        .write(true)
        .open(repo.path.join("f.txt"))
        .unwrap();
    let error = refused(
        &repo,
        "f.txt",
        &token,
        blocks(vec![keep(&[0], &[], false)]),
        false,
    );
    drop(holder);
    assert!(
        error.contains("Another program has the file open"),
        "{error}"
    );
}

#[test]
fn formats_backup_times_in_utc() {
    use std::time::Duration;
    assert_eq!(utc(Duration::ZERO), "19700101T000000.000Z");
    assert_eq!(
        utc(Duration::from_millis(951_782_400_250)),
        "20000229T000000.250Z"
    );
    assert_eq!(
        utc(Duration::from_secs(1_798_761_599)),
        "20261231T235959.000Z"
    );
}

#[test]
fn finds_conflict_markers_by_their_shape() {
    for (text, line) in [
        ("a\n<<<<<<< HEAD\n", Some(2)),
        ("a\r\n>>>>>>>\r\n", Some(2)),
        ("||||||| base\n", Some(1)),
        ("<<<<<<<<<< long marker size\n", Some(1)),
        ("Title\n=======\n", None),
        ("<<<<<<<x\n", None),
        ("a <<<<<<< b\n", None),
        ("<<<<<< six\n", None),
    ] {
        assert_eq!(conflict_marker_line(text.as_bytes()), line, "{text:?}");
    }
}

#[test]
fn merges_edits_that_overlap_touch_or_insert_at_the_same_place() {
    let lines = |text: &'static str| -> Vec<&'static [u8]> {
        text.as_bytes()
            .split_inclusive(|byte| *byte == b'\n')
            .collect()
    };
    let edit = |base: std::ops::Range<usize>, side: std::ops::Range<usize>| Edit { base, side };
    // base a b c; current inserts X after a; incoming inserts Y after a: one block.
    let (current, incoming) = (lines("a\nX\nb\nc\n"), lines("a\nY\nb\nc\n"));
    assert_eq!(
        merge(
            &current,
            &incoming,
            &[edit(1..1, 1..2)],
            &[edit(1..1, 1..2)]
        ),
        [
            Part::Common(lines("a\n")),
            Part::Conflict(lines("X\n"), lines("Y\n")),
            Part::Common(lines("b\nc\n"))
        ]
    );
    // Only one side changed b, the other c: separate changes with no line between them still conflict.
    let (current, incoming) = (lines("a\nB\nc\n"), lines("a\nb\nC\n"));
    assert_eq!(
        merge(
            &current,
            &incoming,
            &[edit(1..2, 1..2)],
            &[edit(2..3, 2..3)]
        ),
        [
            Part::Common(lines("a\n")),
            Part::Conflict(lines("B\nc\n"), lines("b\nC\n"))
        ]
    );
    // The same change on both sides is no conflict.
    let same = lines("a\nB\nc\n");
    assert_eq!(
        merge(&same, &same, &[edit(1..2, 1..2)], &[edit(1..2, 1..2)]),
        [Part::Common(same.clone())]
    );
}

#[test]
fn reads_hunk_ranges_and_joins_lines() {
    assert_eq!(hunk_range("3"), Some(2..3));
    assert_eq!(hunk_range("3,2"), Some(2..4));
    assert_eq!(hunk_range("3,0"), Some(3..3));
    assert_eq!(hunk_range("0,0"), Some(0..0));
    assert_eq!(hunk_range("0"), None);
    assert_eq!(join(&[b"a", b"b\r\n", b"c"], "\r\n"), b"a\r\nb\r\nc");
}

/// The fixtures of `docs/gm80/JGitBlocks.java`, printed in its format, plus the number of conflicts Git's own merge
/// left in the working tree. Run with `cargo test prints_blocks_for_the_jgit_comparison -- --ignored --nocapture`.
#[test]
#[ignore = "evidence for docs/gm80-conflict-resolution.md, not a check"]
fn prints_blocks_for_the_jgit_comparison() {
    const FIXTURES: [[&str; 4]; 11] = [
        [
            "two blocks",
            TEN,
            "1\n2 current\n3\n4\n5\n6\n7\n8 current\n9\n10\n",
            "1\n2 incoming\n3\n4\n5\n6\n7\n8 incoming\n9\n10\n",
        ],
        [
            "touching changes",
            "1\n2\n3\n4\n5\n6\n7\n",
            "1\n2c\n3\n4\n5c\n6\n7\n",
            "1\n2\n3i\n4\n5\n6i\n7\n",
        ],
        [
            "three blocks",
            "a\n-\nb\n-\nc\n",
            "a current\n-\nb current\n-\nc current\n",
            "a incoming\n-\nb incoming\n-\nc incoming\n",
        ],
        [
            "lines to pick",
            "a\nx\nb\n",
            "a\nc1\nc2\nc3\nb\n",
            "a\ni1\ni2\nb\n",
        ],
        ["no newline at end", "a\nb", "a\ncurrent", "a\nincoming"],
        [
            "one side without newline",
            "a\nb\n",
            "a\ncurrent",
            "a\nincoming\n",
        ],
        [
            "crlf",
            "a\r\nb\r\nc\r\n",
            "a\r\ncurrent\r\nc\r\n",
            "a\r\nincoming\r\nc\r\n",
        ],
        [
            "add/add, same ends",
            "",
            "same\ncurrent\nend\n",
            "same\nincoming\nend\n",
        ],
        ["add/add, same middle", "", "x\nmid\ny\n", "z\nmid\nw\n"],
        [
            "same first line in block",
            "a\nx\nb\n",
            "a\nk\nc1\nb\n",
            "a\nk\ni1\nb\n",
        ],
        [
            "same change and a conflict",
            "1\n2\n3\n4\n5\n",
            "1\nB\n3\n4\nc\n",
            "1\nB\n3\n4\ni\n",
        ],
    ];
    let show = |lines: &[String]| {
        let lines: Vec<_> = lines
            .iter()
            .map(|line| format!("\"{}\"", line.replace('\r', "\\r").replace('\n', "\\n")))
            .collect();
        format!("[{}]", lines.join(", "))
    };
    for [name, base, current, incoming] in FIXTURES {
        let base = (!base.is_empty()).then_some(base.as_bytes());
        let repo = conflicted(&[(
            "f.txt",
            base,
            Some(current.as_bytes()),
            Some(incoming.as_bytes()),
        )]);
        let markers = read(&repo, "f.txt")
            .split(|byte| *byte == b'\n')
            .filter(|line| line.starts_with(b"<<<<<<<"))
            .count();
        println!("# {name} (git merge: {markers} conflicts)");
        for chunk in ready(&repo, "f.txt").1 {
            match chunk {
                Chunk::Common { lines } => println!("C {}", show(&lines)),
                Chunk::Conflict { current, incoming } => {
                    println!("X {} | {}", show(&current), show(&incoming))
                }
            }
        }
    }
}

/// Unix only: a write in place would change the file's other names too (here one outside the working tree).
#[cfg(unix)]
#[test]
fn refuses_a_file_with_other_hard_links() {
    let repo = text_conflict("a\nx\n", "a\ncurrent\n", "a\nincoming\n");
    let (token, ..) = ready(&repo, "f.txt");
    let outside = repo.path.join(".git/outside-link");
    fs::hard_link(repo.path.join("f.txt"), &outside).unwrap();
    let before = fs::read(&outside).unwrap();
    let error = refused(
        &repo,
        "f.txt",
        &token,
        blocks(vec![keep(&[0], &[], false)]),
        true,
    );
    assert!(error.contains("hard links"), "{error}");
    assert_eq!(fs::read(&outside).unwrap(), before);
}
