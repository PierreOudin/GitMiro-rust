//! GM-80: block resolution on throwaway repositories holding real merge conflicts. Every refusal compares the index
//! file, the stages, the object count, every working tree file and the status before and after.
use super::{
    BlockChoice, Chunk, ConflictBlocks, Edit, Part, Resolution, apply, conflict_blocks,
    conflict_marker_line, hunk_range, join, merge,
};
use crate::regression_tests::TempRepo;
use crate::{ConflictSide, StatusKind, repository_status, resolve_conflict_side};
use std::{collections::BTreeMap, fs, path::Path};

/// A file name with its base, current and incoming content.
type Sides<'a> = (
    &'a str,
    Option<&'a [u8]>,
    Option<&'a [u8]>,
    Option<&'a [u8]>,
);

/// Merges `incoming` into `current` over `base` for every file (`None`: absent on that side); `keep.txt` is a
/// neighbour no side changes.
fn conflicted(files: &[Sides]) -> TempRepo {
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

fn stages(repo: &TempRepo, name: &str) -> String {
    repo.text(&["ls-files", "--stage", "--", name])
}

/// Everything a refused resolution must leave as it was. `ls-files`, `count-objects` and `--no-optional-locks status`
/// never write the index, so its bytes compare exactly.
#[derive(Debug, PartialEq)]
struct State {
    index: Vec<u8>,
    stages: String,
    objects: String,
    files: BTreeMap<String, Vec<u8>>,
    status: String,
}

fn state(repo: &TempRepo) -> State {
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

fn read(repo: &TempRepo, name: &str) -> Vec<u8> {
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
