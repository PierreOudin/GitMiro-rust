//! GM-81: Keep current / Keep incoming on throwaway repositories holding real conflicts. Every refusal compares the
//! index file, the stages, the object count, every working tree file, the status and the backup folder before and
//! after (GM-80's `state`).
use super::{keep_side, token};
use crate::conflict_blocks::tests::{
    Backup, State, backups_of, conflicted, read, restored, stages, state, unchanged_since_written,
    with_fault,
};
use crate::regression_tests::TempRepo;
use crate::{ConflictSide, StatusGroup, file_diff};
use std::fs;

const EDITED: &[u8] = b"a\n<<<<<<< HEAD\ncurrent\nmy own fix, kept by hand\n>>>>>>> incoming\nz\n";

/// A text conflict on `f.txt` whose file the user already edited by hand.
fn edited_conflict() -> TempRepo {
    let repo = conflicted(&[(
        "f.txt",
        Some(b"a\nx\nz\n"),
        Some(b"a\ncurrent\nz\n"),
        Some(b"a\nincoming\nz\n"),
    )]);
    fs::write(repo.path.join("f.txt"), EDITED).unwrap();
    repo
}

/// Asserts the refusal and that nothing changed; returns the error.
fn refused(repo: &TempRepo, name: &str, side: ConflictSide, token: &str) -> String {
    let before = state(repo);
    let error = keep_side(&repo.path, name.as_bytes(), side, token)
        .err()
        .expect("keeping the side must be refused");
    assert_eq!(
        state(repo),
        before,
        "a refusal must change nothing ({error})"
    );
    error
}

fn keep(repo: &TempRepo, name: &str, side: ConflictSide) {
    let token = token(&repo.path, name.as_bytes()).unwrap();
    keep_side(&repo.path, name.as_bytes(), side, &token).unwrap();
}

/// The only backup of `name`, checked: complete, `kind` and `action` as given.
fn backup(repo: &TempRepo, name: &str, kind: &str, action: &str) -> Backup {
    let mut backups = backups_of(&repo.path, name.as_bytes());
    assert_eq!(backups.len(), 1, "one backup per resolution");
    let backup = backups.remove(0);
    assert_eq!(backup.description["kind"], kind);
    assert_eq!(backup.description["action"], action);
    backup
}

/// Writes index entries (`mode id stage\tpath` lines), as a merge would.
fn index_info(repo: &TempRepo, entries: &str) {
    let mut child = crate::git_command()
        .arg("-C")
        .arg(&repo.path)
        .args(["update-index", "--index-info"])
        .stdin(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    std::io::Write::write_all(child.stdin.as_mut().unwrap(), entries.as_bytes()).unwrap();
    assert!(child.wait().unwrap().success());
}

fn blob(repo: &TempRepo, content: &str) -> String {
    let mut child = crate::git_command()
        .arg("-C")
        .arg(&repo.path)
        .args(["hash-object", "-w", "--stdin"])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    std::io::Write::write_all(child.stdin.as_mut().unwrap(), content.as_bytes()).unwrap();
    String::from_utf8(child.wait_with_output().unwrap().stdout)
        .unwrap()
        .trim()
        .to_owned()
}

#[test]
fn reads_without_changing_anything_and_backs_up_edits_made_before_opening() {
    let repo = edited_conflict();
    let before = state(&repo);
    // The diff the page shows carries the token; reading it changes nothing (no stage, no write, no backup).
    let diff = file_diff(&repo.path, b"f.txt", StatusGroup::Unstaged).unwrap();
    let token = diff.snapshot.expect("a conflict diff carries its token");
    assert_eq!(token, super::token(&repo.path, b"f.txt").unwrap());
    assert_eq!(state(&repo), before);
    keep_side(&repo.path, b"f.txt", ConflictSide::Incoming, &token).unwrap();
    assert_eq!(read(&repo, "f.txt"), b"a\nincoming\nz\n");
    assert_eq!(
        stages(&repo, "f.txt"),
        format!(
            "100644 {} 0\tf.txt",
            repo.text(&["rev-parse", "incoming:f.txt"])
        )
    );
    assert!(
        repo.text(&["status", "--porcelain"])
            .starts_with("M  f.txt")
    );
    assert!(!repo.path.join(".git/index.lock").exists());
    let backup = backup(&repo, "f.txt", "file", "keep-incoming");
    assert_eq!(backup.description["mode"], "100644");
    assert_eq!(backup.description["size"], EDITED.len().to_string());
    assert!(unchanged_since_written(&repo.path, "f.txt", &backup));
    assert_eq!(restored(&repo, &backup), EDITED, "restored byte for byte");
    assert!(
        repo.text(&[
            "status",
            "--porcelain",
            "--ignored",
            "--untracked-files=all"
        ])
        .lines()
        .all(|line| !line.contains("gitmiro")),
        "backups are never listed by Git"
    );
    // Restoring in place: move the backup back while the file still holds what GitMiro wrote.
    fs::remove_file(repo.path.join("f.txt")).unwrap();
    fs::rename(&backup.original, repo.path.join("f.txt")).unwrap();
    assert_eq!(read(&repo, "f.txt"), EDITED);
}

#[test]
fn keeps_the_current_side_of_one_file_and_leaves_its_neighbours() {
    let repo = conflicted(&[
        (
            "f.txt",
            Some(b"x\n"),
            Some(b"current\n"),
            Some(b"incoming\n"),
        ),
        (
            "g.txt",
            Some(b"x\n"),
            Some(b"g current\n"),
            Some(b"g incoming\n"),
        ),
    ]);
    let other = stages(&repo, "g.txt");
    let g = read(&repo, "g.txt");
    keep(&repo, "f.txt", ConflictSide::Current);
    assert_eq!(read(&repo, "f.txt"), b"current\n");
    assert!(stages(&repo, "f.txt").ends_with(" 0\tf.txt"));
    assert_eq!(stages(&repo, "g.txt"), other);
    assert_eq!(read(&repo, "g.txt"), g);
    assert_eq!(read(&repo, "keep.txt"), b"neighbour\n");
    // Git's own merge result is backed up too: the markers may hold nothing personal, but GitMiro cannot know.
    backup(&repo, "f.txt", "file", "keep-current");
}

#[test]
fn refuses_when_the_file_changed_after_opening() {
    let repo = edited_conflict();
    let token = token(&repo.path, b"f.txt").unwrap();
    fs::write(repo.path.join("f.txt"), b"edited again after opening\n").unwrap();
    let error = refused(&repo, "f.txt", ConflictSide::Current, &token);
    assert!(
        error.starts_with("The conflict changed since it was shown"),
        "{error}"
    );
    fs::remove_file(repo.path.join("f.txt")).unwrap();
    refused(&repo, "f.txt", ConflictSide::Current, &token);
    fs::create_dir(repo.path.join("f.txt")).unwrap();
    refused(&repo, "f.txt", ConflictSide::Current, &token);
    refused(&repo, "f.txt", ConflictSide::Current, "forged");
}

#[test]
fn refuses_when_the_index_changed_after_opening() {
    let repo = edited_conflict();
    let token = token(&repo.path, b"f.txt").unwrap();
    let other = blob(&repo, "staged elsewhere\n");
    index_info(&repo, &format!("100644 {other} 3\tf.txt\n"));
    let error = refused(&repo, "f.txt", ConflictSide::Incoming, &token);
    assert!(
        error.starts_with("The conflict changed since it was shown"),
        "{error}"
    );
    repo.git(&["add", "f.txt"]);
    let error = refused(&repo, "f.txt", ConflictSide::Incoming, &token);
    assert!(error.contains("no longer in conflict"), "{error}");
}

#[test]
fn keeps_a_binary_side_byte_for_byte() {
    let repo = conflicted(&[(
        "b.bin",
        Some(b"\0base\xff"),
        Some(b"\0current\xff"),
        Some(b"\0incoming\xff"),
    )]);
    let edited = b"\0my own bytes\r\n\xfe";
    fs::write(repo.path.join("b.bin"), edited).unwrap();
    keep(&repo, "b.bin", ConflictSide::Current);
    assert_eq!(read(&repo, "b.bin"), b"\0current\xff");
    assert_eq!(
        repo.git(&["cat-file", "blob", ":0:b.bin"]).stdout,
        b"\0current\xff"
    );
    assert_eq!(
        restored(&repo, &backup(&repo, "b.bin", "file", "keep-current")),
        edited
    );
}

#[test]
fn keeps_a_deletion_and_backs_up_the_modified_file() {
    let repo = conflicted(&[
        ("gone.txt", Some(b"base\n"), Some(b"current\n"), None),
        ("kept.txt", Some(b"base\n"), Some(b"current\n"), None),
    ]);
    fs::write(
        repo.path.join("gone.txt"),
        b"current\nand a personal line\n",
    )
    .unwrap();
    keep(&repo, "gone.txt", ConflictSide::Incoming);
    assert!(!repo.path.join("gone.txt").exists());
    assert_eq!(stages(&repo, "gone.txt"), "");
    let backup = backup(&repo, "gone.txt", "file", "keep-incoming");
    assert_eq!(backup.description["written-object"], "-");
    assert_eq!(restored(&repo, &backup), b"current\nand a personal line\n");
    // The other side keeps the file.
    keep(&repo, "kept.txt", ConflictSide::Current);
    assert_eq!(read(&repo, "kept.txt"), b"current\n");
    assert!(stages(&repo, "kept.txt").ends_with(" 0\tkept.txt"));
}

#[test]
fn resolves_a_both_deleted_conflict_without_a_backup() {
    let repo = TempRepo::new();
    repo.commit_file("keep.txt", "neighbour\n", "base");
    let id = blob(&repo, "base\n");
    index_info(&repo, &format!("100644 {id} 1\tgone.txt\n"));
    let before = state(&repo);
    keep(&repo, "gone.txt", ConflictSide::Current);
    assert_eq!(stages(&repo, "gone.txt"), "");
    assert!(!repo.path.join("gone.txt").exists());
    assert_eq!(state(&repo).files, before.files);
    assert!(backups_of(&repo.path, b"gone.txt").is_empty());
}

#[test]
fn keeps_a_symbolic_link_side_and_backs_up_the_file_in_its_place() {
    let repo = TempRepo::new();
    repo.commit_file("keep.txt", "neighbour\n", "base");
    let [base, current, incoming] =
        ["base-target", "current-target", "incoming-target"].map(|target| blob(&repo, target));
    index_info(
        &repo,
        &format!("120000 {base} 1\tlink\n120000 {current} 2\tlink\n120000 {incoming} 3\tlink\n"),
    );
    fs::write(
        repo.path.join("link"),
        b"personal notes where the link was\n",
    )
    .unwrap();
    keep(&repo, "link", ConflictSide::Incoming);
    assert_eq!(stages(&repo, "link"), format!("120000 {incoming} 0\tlink"));
    // As Git checks a link out: a link, or with core.symlinks=false (Windows by default) a file holding its target.
    let file = repo.path.join("link");
    let written = match fs::read_link(&file) {
        Ok(target) => target.to_string_lossy().into_owned().into_bytes(),
        Err(_) => fs::read(&file).unwrap(),
    };
    assert_eq!(written, b"incoming-target");
    let backup = backup(&repo, "link", "file", "keep-incoming");
    assert_eq!(backup.description["written-object"], incoming);
    assert_eq!(
        restored(&repo, &backup),
        b"personal notes where the link was\n"
    );
}

/// Where symbolic links can be created: a link in the working tree is moved as a link, never followed.
#[test]
fn moves_a_symbolic_link_in_the_working_tree_as_a_link() {
    let repo = conflicted(&[(
        "f.txt",
        Some(b"x\n"),
        Some(b"current\n"),
        Some(b"incoming\n"),
    )]);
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
    keep(&repo, "f.txt", ConflictSide::Current);
    assert_eq!(read(&repo, "f.txt"), b"current\n");
    assert!(
        !fs::symlink_metadata(repo.path.join("f.txt"))
            .unwrap()
            .is_symlink()
    );
    assert_eq!(
        read(&repo, "keep.txt"),
        b"neighbour\n",
        "the link's target is untouched"
    );
    let backup = backup(&repo, "f.txt", "symlink", "keep-current");
    assert_eq!(
        fs::read_link(&backup.original).unwrap(),
        std::path::Path::new("keep.txt")
    );
}

#[test]
fn stages_a_submodule_side_without_touching_its_folder() {
    let repo = TempRepo::new();
    repo.commit_file("keep.txt", "base\n", "base");
    let base = repo.text(&["rev-parse", "HEAD"]);
    repo.commit_file("keep.txt", "current\n", "current");
    let current = repo.text(&["rev-parse", "HEAD"]);
    repo.commit_file("keep.txt", "incoming\n", "incoming");
    let incoming = repo.text(&["rev-parse", "HEAD"]);
    index_info(
        &repo,
        &format!(
            "160000 {base} 1\tmodule\n160000 {current} 2\tmodule\n160000 {incoming} 3\tmodule\n\
             160000 {base} 1\tdropped\n160000 {current} 2\tdropped\n"
        ),
    );
    for folder in ["module", "dropped"] {
        fs::create_dir(repo.path.join(folder)).unwrap();
        fs::write(repo.path.join(folder).join("work.txt"), b"submodule work\n").unwrap();
    }
    keep(&repo, "module", ConflictSide::Incoming);
    assert_eq!(
        stages(&repo, "module"),
        format!("160000 {incoming} 0\tmodule")
    );
    keep(&repo, "dropped", ConflictSide::Incoming);
    assert_eq!(stages(&repo, "dropped"), "");
    for folder in ["module", "dropped"] {
        assert_eq!(
            read(&repo, &format!("{folder}/work.txt")),
            b"submodule work\n"
        );
        assert!(backups_of(&repo.path, folder.as_bytes()).is_empty());
    }
}

#[test]
fn refuses_to_replace_a_folder() {
    let repo = conflicted(&[(
        "f.txt",
        Some(b"x\n"),
        Some(b"current\n"),
        Some(b"incoming\n"),
    )]);
    fs::remove_file(repo.path.join("f.txt")).unwrap();
    fs::create_dir(repo.path.join("f.txt")).unwrap();
    fs::write(repo.path.join("f.txt/inside.txt"), b"mine\n").unwrap();
    let token = token(&repo.path, b"f.txt").unwrap();
    let error = refused(&repo, "f.txt", ConflictSide::Current, &token);
    assert!(
        error.contains("never replaces or deletes a folder"),
        "{error}"
    );
}

#[test]
fn refuses_while_another_git_holds_the_index_lock() {
    let repo = edited_conflict();
    let token = token(&repo.path, b"f.txt").unwrap();
    let lock = repo.path.join(".git/index.lock");
    fs::write(&lock, b"").unwrap();
    let error = refused(&repo, "f.txt", ConflictSide::Current, &token);
    assert!(error.contains("index.lock"), "{error}");
    assert!(lock.exists(), "another process's lock is never removed");
    fs::remove_file(&lock).unwrap();
    keep_side(&repo.path, b"f.txt", ConflictSide::Current, &token).unwrap();
}

#[test]
fn a_failed_backup_changes_nothing() {
    let repo = edited_conflict();
    let token = token(&repo.path, b"f.txt").unwrap();
    // A file where GitMiro's folder goes.
    fs::write(repo.path.join(".git/gitmiro"), b"in the way").unwrap();
    let error = refused(&repo, "f.txt", ConflictSide::Incoming, &token);
    assert!(
        error.contains("backup folder") && error.contains("nothing was"),
        "{error}"
    );
    fs::remove_file(repo.path.join(".git/gitmiro")).unwrap();
    // Writing the description fails after the file was moved: it is put back.
    let error = with_fault("backup-write", false, || {
        refused(&repo, "f.txt", ConflictSide::Incoming, &token)
    })
    .unwrap();
    assert!(
        error.starts_with("Could not back up the file") && error.ends_with("nothing was changed"),
        "{error}"
    );
    assert_eq!(read(&repo, "f.txt"), EDITED);
    keep_side(&repo.path, b"f.txt", ConflictSide::Incoming, &token).unwrap();
    assert_eq!(
        restored(&repo, &backup(&repo, "f.txt", "file", "keep-incoming")),
        EDITED
    );
}

#[test]
fn a_crash_while_backing_up_leaves_the_file_complete_in_the_backup_folder() {
    let repo = edited_conflict();
    let token = token(&repo.path, b"f.txt").unwrap();
    let conflict = stages(&repo, "f.txt");
    assert!(
        with_fault("backup-write", true, || keep_side(
            &repo.path,
            b"f.txt",
            ConflictSide::Incoming,
            &token
        ))
        .is_err()
    );
    // Moved, not copied: the whole file is there under `<id>.orig`; no description was published.
    let State { backups, .. } = state(&repo);
    let original = backups
        .iter()
        .find(|name| name.ends_with(".orig"))
        .expect("the moved file");
    assert_eq!(
        fs::read(
            repo.path
                .join(".git/gitmiro/conflict-backups")
                .join(original)
        )
        .unwrap(),
        EDITED
    );
    assert!(backups_of(&repo.path, b"f.txt").is_empty());
    assert!(!repo.path.join("f.txt").exists());
    assert_eq!(
        stages(&repo, "f.txt"),
        conflict,
        "the conflict is still in the index"
    );
}

#[test]
fn a_failed_checkout_puts_the_file_back() {
    let repo = edited_conflict();
    let token = token(&repo.path, b"f.txt").unwrap();
    let error = with_fault("checkout", false, || {
        refused(&repo, "f.txt", ConflictSide::Current, &token)
    })
    .unwrap();
    assert!(
        error.contains("the file was put back. Nothing was changed"),
        "{error}"
    );
}

#[test]
fn a_failed_staging_keeps_the_kept_side_and_the_backup() {
    let repo = edited_conflict();
    let token = token(&repo.path, b"f.txt").unwrap();
    let conflict = stages(&repo, "f.txt");
    let error = with_fault("stage", false, || {
        keep_side(&repo.path, b"f.txt", ConflictSide::Incoming, &token)
    })
    .unwrap()
    .err()
    .expect("must fail");
    assert!(
        error.starts_with("The working tree now holds the incoming side, but it was not staged")
            && error.contains("backed up as"),
        "{error}"
    );
    assert_eq!(read(&repo, "f.txt"), b"a\nincoming\nz\n");
    assert_eq!(stages(&repo, "f.txt"), conflict);
    assert!(!repo.path.join(".git/index.lock").exists());
    let backup = backup(&repo, "f.txt", "file", "keep-incoming");
    assert!(unchanged_since_written(&repo.path, "f.txt", &backup));
    assert_eq!(restored(&repo, &backup), EDITED);
}

/// Windows only: a program holding the file open without delete sharing makes the move fail before anything changes.
#[cfg(windows)]
#[test]
fn refuses_while_another_program_has_the_file_open() {
    use std::os::windows::fs::OpenOptionsExt;
    let repo = edited_conflict();
    let token = token(&repo.path, b"f.txt").unwrap();
    // FILE_SHARE_READ | FILE_SHARE_WRITE, as most editors open a file.
    let holder = fs::OpenOptions::new()
        .read(true)
        .share_mode(0x3)
        .open(repo.path.join("f.txt"))
        .unwrap();
    let error = refused(&repo, "f.txt", ConflictSide::Current, &token);
    drop(holder);
    assert!(
        error.contains("Another program has the file open"),
        "{error}"
    );
}

#[test]
fn keeps_a_deletion_in_a_sha256_repository() {
    let repo = TempRepo::new();
    fs::remove_dir_all(repo.path.join(".git")).unwrap();
    repo.git(&["init", "--quiet", "--object-format=sha256", "-b", "main"]);
    for (key, value) in [
        ("user.name", "GitMiro Test"),
        ("user.email", "gitmiro-test@example.invalid"),
        ("core.autocrlf", "false"),
    ] {
        repo.git(&["config", key, value]);
    }
    repo.commit_file("keep.txt", "neighbour\n", "base");
    let id = blob(&repo, "base\n");
    assert_eq!(id.len(), 64);
    index_info(&repo, &format!("100644 {id} 1\tgone.txt\n"));
    keep(&repo, "gone.txt", ConflictSide::Incoming);
    assert_eq!(stages(&repo, "gone.txt"), "");
}

/// Windows only: a file another program holds without read sharing has no token; the diff still shows the sides and
/// Keep is refused.
#[cfg(windows)]
#[test]
fn shows_the_sides_of_a_file_it_cannot_read_and_refuses_to_keep_one() {
    use std::os::windows::fs::OpenOptionsExt;
    let repo = edited_conflict();
    let holder = fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(repo.path.join("f.txt"))
        .unwrap();
    let diff = file_diff(&repo.path, b"f.txt", StatusGroup::Unstaged).unwrap();
    assert!(diff.snapshot.is_none() && diff.current.is_some() && diff.incoming.is_some());
    assert!(keep_side(&repo.path, b"f.txt", ConflictSide::Current, "").is_err());
    drop(holder);
    assert_eq!(read(&repo, "f.txt"), EDITED);
}
