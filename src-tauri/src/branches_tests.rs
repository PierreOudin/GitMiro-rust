//! GM-87: branch listing, creation and checkout on throwaway repositories. Every refusal compares HEAD, every ref,
//! the config, the index (bytes and stages), the object count, every working tree file (ignored ones included) and the
//! status before and after.
use super::{Branch, Head, check_new_name, checkout, create, create_tracking, list, read};
use crate::conflict_blocks::tests::{State, state, with_fault};
use crate::regression_tests::TempRepo;
use std::fs;

#[derive(Debug, PartialEq)]
struct Everything {
    head: String,
    refs: String,
    config: Vec<u8>,
    state: State,
}

fn everything(repo: &TempRepo) -> Everything {
    Everything {
        head: fs::read_to_string(repo.path.join(".git/HEAD")).unwrap(),
        refs: repo.text(&[
            "for-each-ref",
            "--format=%(refname) %(objectname) %(symref)",
        ]),
        config: fs::read(repo.path.join(".git/config")).unwrap(),
        state: state(repo),
    }
}

/// Runs `action`, requires it to be refused and to change nothing; returns the error.
fn refused(repo: &TempRepo, action: impl FnOnce() -> Result<(), String>) -> String {
    let before = everything(repo);
    let error = action().expect_err("the action must be refused");
    assert_eq!(
        everything(repo),
        before,
        "a refusal must change nothing ({error})"
    );
    error
}

fn id(repo: &TempRepo, revision: &str) -> String {
    repo.text(&["rev-parse", revision])
}

fn token(repo: &TempRepo) -> String {
    list(&repo.path).unwrap().token
}

fn local<'a>(branches: &'a [Branch], name: &str) -> &'a Branch {
    branches
        .iter()
        .find(|branch| branch.name == name)
        .unwrap_or_else(|| panic!("no branch {name}"))
}

fn on(repo: &TempRepo) -> String {
    repo.text(&["symbolic-ref", "HEAD"])
}

/// `main` with two commits (`f.txt`: one, then two), `old` on the first.
fn two_commits() -> TempRepo {
    let repo = TempRepo::new();
    repo.commit_file("f.txt", "one\n", "one");
    repo.git(&["branch", "old"]);
    repo.commit_file("f.txt", "two\n", "two");
    repo
}

/// `two_commits` with a remote `origin` (never fetched) whose remote-tracking refs are written by hand.
fn with_remote() -> TempRepo {
    let repo = two_commits();
    repo.git(&[
        "remote",
        "add",
        "origin",
        "https://example.invalid/repo.git",
    ]);
    let (one, two) = (id(&repo, "old"), id(&repo, "main"));
    repo.git(&["update-ref", "refs/remotes/origin/main", &one]);
    repo.git(&["update-ref", "refs/remotes/origin/feature/x", &two]);
    repo.git(&[
        "symbolic-ref",
        "refs/remotes/origin/HEAD",
        "refs/remotes/origin/main",
    ]);
    repo
}

#[test]
fn lists_branches_with_head_upstreams_and_counts() {
    let repo = with_remote();
    let one = id(&repo, "old");
    // main is one commit ahead of origin/main; old is one behind origin/feature/x.
    repo.git(&["branch", "--set-upstream-to=origin/main", "main"]);
    repo.git(&["branch", "--set-upstream-to=origin/feature/x", "old"]);
    repo.git(&["branch", "feature/équipe", &one]);
    repo.git(&["update-ref", "refs/remotes/origin/gone", &one]);
    repo.git(&["branch", "--track", "orphaned", "origin/gone"]);
    repo.git(&["update-ref", "-d", "refs/remotes/origin/gone"]);

    let branches = list(&repo.path).unwrap();
    assert_eq!(
        branches.head,
        Head::Attached {
            refname: "refs/heads/main".to_owned(),
            name: "main".to_owned(),
            id: id(&repo, "main"),
        }
    );
    let names: Vec<_> = branches.local.iter().map(|b| b.name.as_str()).collect();
    assert_eq!(names, ["feature/équipe", "main", "old", "orphaned"]);
    let main = local(&branches.local, "main");
    assert!(main.current && main.worktree.is_none() && main.id.len() == 40);
    let upstream = main.upstream.as_ref().unwrap();
    assert_eq!(
        (upstream.refname.as_str(), upstream.name.as_str()),
        ("refs/remotes/origin/main", "origin/main")
    );
    assert_eq!(
        (upstream.gone, upstream.ahead, upstream.behind),
        (false, Some(1), Some(0))
    );
    let old = local(&branches.local, "old").upstream.as_ref().unwrap();
    assert_eq!((old.ahead, old.behind), (Some(0), Some(1)));
    let orphaned = local(&branches.local, "orphaned")
        .upstream
        .as_ref()
        .unwrap();
    assert_eq!(
        (orphaned.gone, orphaned.ahead, orphaned.behind),
        (true, None, None),
        "unknown, never 0/0"
    );
    let unicode = local(&branches.local, "feature/équipe");
    assert!(
        !unicode.current && unicode.upstream.is_none(),
        "no upstream is not 'in sync'"
    );
    assert_eq!(unicode.refname, "refs/heads/feature/équipe");

    let remote: Vec<_> = branches
        .remote
        .iter()
        .map(|b| (b.name.as_str(), b.symbolic_target.as_deref()))
        .collect();
    assert_eq!(
        remote,
        [
            ("origin/HEAD", Some("refs/remotes/origin/main")),
            ("origin/feature/x", None),
            ("origin/main", None)
        ]
    );
}

#[test]
fn lists_a_diverged_branch() {
    let repo = with_remote();
    repo.git(&["update-ref", "refs/remotes/origin/main", &id(&repo, "old")]);
    repo.git(&["switch", "--quiet", "old"]);
    repo.commit_file("g.txt", "g\n", "local only");
    repo.git(&["update-ref", "refs/remotes/origin/main", &id(&repo, "main")]);
    repo.git(&["branch", "--set-upstream-to=origin/main"]);
    let branches = list(&repo.path).unwrap();
    let upstream = local(&branches.local, "old").upstream.as_ref().unwrap();
    assert_eq!((upstream.ahead, upstream.behind), (Some(1), Some(1)));
}

#[test]
fn lists_a_detached_head() {
    let repo = two_commits();
    repo.git(&["switch", "--quiet", "--detach", "old"]);
    let branches = list(&repo.path).unwrap();
    assert_eq!(
        branches.head,
        Head::Detached {
            id: id(&repo, "old")
        }
    );
    assert!(branches.local.iter().all(|branch| !branch.current));
}

#[test]
fn an_unborn_branch_is_not_an_existing_branch() {
    let repo = TempRepo::new();
    let branches = list(&repo.path).unwrap();
    assert_eq!(
        branches.head,
        Head::Unborn {
            refname: "refs/heads/main".to_owned(),
            name: "main".to_owned(),
        }
    );
    assert!(branches.local.is_empty() && branches.remote.is_empty());
    // Staged work before the first commit (it also creates the index the comparison reads).
    repo.write("a.txt", "first\n");
    repo.git(&["add", "a.txt"]);
    let token = self::token(&repo);
    let error = refused(&repo, || {
        create(&repo.path, "topic", &"0".repeat(40), &token)
    });
    assert!(error.contains("starting commit does not exist"), "{error}");

    // An orphan branch in a repository with commits: its name is taken, though no ref exists yet.
    let repo = two_commits();
    repo.git(&["switch", "--quiet", "--orphan", "fresh"]);
    let token = self::token(&repo);
    let start = id(&repo, "main");
    let error = refused(&repo, || create(&repo.path, "Fresh", &start, &token));
    assert!(error.contains("already exists"), "{error}");
}

#[test]
fn reads_and_creates_in_a_sha256_repository() {
    let repo = TempRepo::new();
    fs::remove_dir_all(repo.path.join(".git")).unwrap();
    repo.git(&["init", "--quiet", "--object-format=sha256", "-b", "main"]);
    for (key, value) in [
        ("user.name", "GitMiro Test"),
        ("user.email", "gitmiro-test@example.invalid"),
    ] {
        repo.git(&["config", key, value]);
    }
    repo.commit_file("f.txt", "one\n", "one");
    let branches = list(&repo.path).unwrap();
    let head = id(&repo, "HEAD");
    assert_eq!(head.len(), 64);
    assert_eq!(local(&branches.local, "main").id, head);
    create(&repo.path, "topic", &head, &branches.token).unwrap();
    assert_eq!(on(&repo), "refs/heads/topic");
    // A SHA-1 sized prefix is not the commit.
    let token = token(&repo);
    let error = refused(&repo, || create(&repo.path, "short", &head[..40], &token));
    assert!(error.contains("starting commit does not exist"), "{error}");
}

#[test]
fn creates_from_head_and_switches() {
    let repo = two_commits();
    repo.write("wip.txt", "unsaved work\n");
    let token = token(&repo);
    let head = id(&repo, "HEAD");
    create(&repo.path, "feature/équipe", &head, &token).unwrap();
    assert_eq!(on(&repo), "refs/heads/feature/équipe");
    assert_eq!(id(&repo, "HEAD"), head);
    assert_eq!(
        fs::read_to_string(repo.path.join("wip.txt")).unwrap(),
        "unsaved work\n"
    );
    let branches = list(&repo.path).unwrap();
    let created = local(&branches.local, "feature/équipe");
    assert!(created.current && created.upstream.is_none());
}

#[test]
fn creates_from_a_chosen_commit_and_switches() {
    let repo = two_commits();
    let one = id(&repo, "old");
    create(&repo.path, "from-one", &one, &token(&repo)).unwrap();
    assert_eq!(on(&repo), "refs/heads/from-one");
    assert_eq!(id(&repo, "HEAD"), one);
    assert_eq!(
        fs::read_to_string(repo.path.join("f.txt")).unwrap(),
        "one\n"
    );
    assert_eq!(repo.text(&["status", "--porcelain"]), "");
}

#[test]
fn refuses_invalid_names() {
    let repo = two_commits();
    repo.git(&["switch", "--quiet", "-c", "previous"]);
    repo.git(&["switch", "--quiet", "main"]);
    let token = token(&repo);
    let head = id(&repo, "HEAD");
    for name in [
        "",
        "with space",
        "a..b",
        "-x",
        "--force",
        "x.lock",
        "@",
        "HEAD",
        "@{-1}",
        "a~1",
        "a:b",
        "a\tb",
        "a/",
        "/a",
        "refs/heads/../x",
    ] {
        let error = refused(&repo, || create(&repo.path, name, &head, &token));
        assert!(
            error.contains("not a valid branch name"),
            "{name:?}: {error}"
        );
    }
}

#[test]
fn refuses_name_collisions() {
    let repo = two_commits();
    repo.git(&["branch", "feature"]);
    repo.git(&["branch", "team/a"]);
    let token = token(&repo);
    let head = id(&repo, "HEAD");
    for (name, expected) in [
        ("old", "already exists"),
        ("OLD", "already exists"),
        ("feature/x", "clashes"),
        ("Feature/x", "clashes"),
        ("team", "clashes"),
    ] {
        let error = refused(&repo, || create(&repo.path, name, &head, &token));
        assert!(error.contains(expected), "{name}: {error}");
    }
}

#[test]
fn checks_out_a_local_branch() {
    let repo = two_commits();
    let old = id(&repo, "old");
    checkout(&repo.path, "refs/heads/old", &old, &token(&repo)).unwrap();
    assert_eq!(on(&repo), "refs/heads/old");
    assert_eq!(
        fs::read_to_string(repo.path.join("f.txt")).unwrap(),
        "one\n"
    );
}

#[test]
fn refuses_a_checkout_that_is_not_a_local_branch() {
    let repo = with_remote();
    let token = token(&repo);
    let two = id(&repo, "main");
    for refname in [
        "refs/remotes/origin/feature/x",
        "refs/tags/v1",
        "old",
        "refs/heads/missing",
    ] {
        refused(&repo, || checkout(&repo.path, refname, &two, &token));
    }
}

#[test]
fn creates_a_tracking_branch_from_a_remote_branch() {
    let repo = with_remote();
    let two = id(&repo, "main");
    repo.git(&["switch", "--quiet", "old"]);
    create_tracking(
        &repo.path,
        "refs/remotes/origin/feature/x",
        &two,
        "feature/x",
        &token(&repo),
    )
    .unwrap();
    assert_eq!(on(&repo), "refs/heads/feature/x");
    assert_eq!(id(&repo, "HEAD"), two);
    let branches = list(&repo.path).unwrap();
    let upstream = local(&branches.local, "feature/x")
        .upstream
        .as_ref()
        .unwrap();
    assert_eq!(upstream.refname, "refs/remotes/origin/feature/x");
    assert_eq!((upstream.ahead, upstream.behind), (Some(0), Some(0)));
    assert_eq!(repo.text(&["config", "branch.feature/x.remote"]), "origin");
    assert_eq!(
        repo.text(&["config", "branch.feature/x.merge"]),
        "refs/heads/feature/x"
    );
}

#[test]
fn refuses_unsafe_tracking_branch_requests() {
    let repo = with_remote();
    let (one, two) = (id(&repo, "old"), id(&repo, "main"));
    let token = token(&repo);
    // The symbolic remote HEAD is not a branch.
    let error = refused(&repo, || {
        create_tracking(
            &repo.path,
            "refs/remotes/origin/HEAD",
            &one,
            "HEAD2",
            &token,
        )
    });
    assert!(error.contains("remote-tracking branch"), "{error}");
    // A local branch is never overwritten.
    let error = refused(&repo, || {
        create_tracking(&repo.path, "refs/remotes/origin/main", &one, "main", &token)
    });
    assert!(error.contains("already exists"), "{error}");
    // Not a remote-tracking ref.
    refused(&repo, || {
        create_tracking(&repo.path, "refs/heads/old", &one, "copy", &token)
    });
    // The remote branch moved since it was shown.
    let error = refused(&repo, || {
        create_tracking(
            &repo.path,
            "refs/remotes/origin/feature/x",
            &one,
            "x",
            &token,
        )
    });
    assert!(error.contains("moved since"), "{error}");
    // The remote branch was deleted since it was shown (refs alone do not change the token).
    repo.git(&["update-ref", "-d", "refs/remotes/origin/feature/x"]);
    let error = refused(&repo, || {
        create_tracking(
            &repo.path,
            "refs/remotes/origin/feature/x",
            &two,
            "x",
            &token,
        )
    });
    assert!(error.contains("no longer exists"), "{error}");
}

#[test]
fn refuses_a_target_that_moved_since_it_was_shown() {
    let repo = two_commits();
    let branches = list(&repo.path).unwrap();
    let old = local(&branches.local, "old").id.clone();
    repo.git(&["update-ref", "refs/heads/old", &id(&repo, "main")]);
    let error = refused(&repo, || {
        checkout(&repo.path, "refs/heads/old", &old, &branches.token)
    });
    assert!(error.contains("moved since"), "{error}");
}

#[test]
fn refuses_a_stale_snapshot() {
    let repo = two_commits();
    let old = id(&repo, "old");
    let token = token(&repo);
    // HEAD moved.
    repo.commit_file("f.txt", "three\n", "three");
    let error = refused(&repo, || {
        checkout(&repo.path, "refs/heads/old", &old, &token)
    });
    assert!(
        error.contains("changed since the branches were shown"),
        "{error}"
    );
    // The working tree changed.
    let token = self::token(&repo);
    repo.write("new.txt", "new\n");
    refused(&repo, || {
        checkout(&repo.path, "refs/heads/old", &old, &token)
    });
    // The index changed.
    let token = self::token(&repo);
    repo.git(&["add", "new.txt"]);
    refused(&repo, || {
        checkout(&repo.path, "refs/heads/old", &old, &token)
    });
    // Another repository with the same history and state.
    let other = two_commits();
    let main = id(&other, "main");
    let error = refused(&repo, || {
        checkout(&repo.path, "refs/heads/main", &main, &self::token(&other))
    });
    assert!(
        error.contains("changed since the branches were shown"),
        "{error}"
    );
}

/// Rewrites `name`, keeping its modification time.
fn rewrite(repo: &TempRepo, name: &str, contents: &str) {
    let path = repo.path.join(name);
    let modified = fs::metadata(&path).unwrap().modified().unwrap();
    fs::write(&path, contents).unwrap();
    fs::File::options()
        .write(true)
        .open(&path)
        .unwrap()
        .set_modified(modified)
        .unwrap();
}

/// The status the GM-87 v1 token was made of.
fn porcelain(repo: &TempRepo) -> Vec<u8> {
    repo.git(&[
        "--no-optional-locks",
        "status",
        "--porcelain=v2",
        "-z",
        "--untracked-files=all",
    ])
    .stdout
}

/// Requires `change` to leave the status as it was but not the token, and a confirmation shown before it to be refused
/// as stale.
fn stale_after(repo: &TempRepo, what: &str, change: impl FnOnce()) {
    let side = id(repo, "side");
    let token = token(repo);
    let status = porcelain(repo);
    change();
    assert_eq!(
        porcelain(repo),
        status,
        "{what}: the status does not show it"
    );
    assert_ne!(self::token(repo), token, "{what}: the token shows it");
    let error = refused(repo, || {
        checkout(&repo.path, "refs/heads/side", &side, &token)
    });
    assert!(
        error.contains("changed since the branches were shown"),
        "{what}: {error}"
    );
}

#[test]
fn refuses_a_stale_snapshot_when_only_file_bytes_changed() {
    let repo = two_commits();
    // Same commit as main: the switch carries every local change.
    repo.git(&["branch", "side"]);
    repo.write("f.txt", "unsaved A\n");
    repo.write("untracked.txt", "private A\n");
    repo.write("intent.txt", "intent A\n");
    repo.git(&["add", "--intent-to-add", "intent.txt"]);
    // Same length, same modification time.
    let edits = [
        ("f.txt", "unsaved B\n"),
        ("untracked.txt", "private B\n"),
        ("intent.txt", "intent B\n"),
    ];
    for (name, contents) in edits {
        stale_after(&repo, name, || rewrite(&repo, name, contents));
    }
    // A fresh confirmation goes through and carries the latest bytes.
    let side = id(&repo, "side");
    checkout(&repo.path, "refs/heads/side", &side, &token(&repo)).unwrap();
    assert_eq!(on(&repo), "refs/heads/side");
    for (name, contents) in edits {
        assert_eq!(fs::read_to_string(repo.path.join(name)).unwrap(), contents);
    }
}

#[cfg(unix)]
#[test]
fn refuses_a_stale_snapshot_when_a_link_a_mode_or_an_odd_name_changed() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let repo = two_commits();
    repo.git(&["branch", "side"]);
    let link = repo.path.join("link");
    symlink("aaaa", &link).unwrap(); // dangling, as hash-object could not read it
    repo.write("script.sh", "echo\n");
    // Would end a --stdin-paths line, or start Git's own quoting, unless quoted.
    let odd = "\"quoted\nname\r";
    repo.write(odd, "odd A\n");
    stale_after(&repo, "link target", || {
        fs::remove_file(&link).unwrap();
        symlink("bbbb", &link).unwrap();
    });
    stale_after(&repo, "executable bit", || {
        fs::set_permissions(
            repo.path.join("script.sh"),
            fs::Permissions::from_mode(0o755),
        )
        .unwrap();
    });
    stale_after(&repo, "odd name", || rewrite(&repo, odd, "odd B\n"));
    let side = id(&repo, "side");
    checkout(&repo.path, "refs/heads/side", &side, &token(&repo)).unwrap();
    assert_eq!(fs::read_link(&link).unwrap().to_str(), Some("bbbb"));
    assert_eq!(fs::read_to_string(repo.path.join(odd)).unwrap(), "odd B\n");
}

#[cfg(unix)]
#[test]
fn refuses_a_stale_snapshot_when_a_non_utf8_link_target_changed() {
    use std::{
        ffi::OsStr,
        os::unix::{ffi::OsStrExt, fs::symlink},
    };
    let repo = two_commits();
    symlink("committed", repo.path.join("tracked")).unwrap();
    repo.git(&["add", "tracked"]);
    repo.git(&["commit", "--quiet", "-m", "link"]);
    repo.git(&["branch", "side"]);
    // Two targets that read the same once made UTF-8 (`x\u{fffd}`).
    let target = |byte: u8| OsStr::from_bytes(&[b'x', byte]).to_owned();
    assert_eq!(
        target(0xfd).to_string_lossy(),
        target(0xfe).to_string_lossy()
    );
    let retarget = |name: &str, byte: u8| {
        let link = repo.path.join(name);
        let _ = fs::remove_file(&link);
        symlink(target(byte), &link).unwrap();
    };
    retarget("tracked", 0xfd); // already modified: `.M`
    retarget("untracked", 0xfd);
    for name in ["tracked", "untracked"] {
        stale_after(&repo, name, || retarget(name, 0xfe));
        assert_eq!(fs::read_link(repo.path.join(name)).unwrap(), target(0xfe));
    }
}

#[test]
fn refuses_when_the_local_changes_cannot_be_read() {
    let repo = two_commits();
    repo.git(&["branch", "side"]);
    let side = id(&repo, "side");
    let file = repo.path.join("private.txt");
    fs::write(&file, "private\n").unwrap();
    let token = token(&repo);
    let before = everything(&repo);
    // Locked by another program (Windows) or unreadable (Unix).
    #[cfg(windows)]
    let lock = {
        use std::os::windows::fs::OpenOptionsExt;
        fs::File::options()
            .read(true)
            .share_mode(0)
            .open(&file)
            .unwrap()
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&file, fs::Permissions::from_mode(0o000)).unwrap();
        if fs::read(&file).is_ok() {
            eprintln!("skipped: permissions do not apply (root)");
            return;
        }
    }
    let listed = list(&repo.path).expect("listing still works");
    for token in [&token, &listed.token] {
        let error = checkout(&repo.path, "refs/heads/side", &side, token).unwrap_err();
        assert!(
            error.contains("could not be checked")
                && error.contains("private.txt")
                && error.contains("Nothing was changed"),
            "{error}"
        );
    }
    #[cfg(windows)]
    drop(lock);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&file, fs::Permissions::from_mode(0o644)).unwrap();
    }
    assert_eq!(everything(&repo), before);
}

#[test]
fn carries_local_changes_that_do_not_collide() {
    let repo = two_commits();
    repo.commit_file("g.txt", "g\n", "g");
    repo.git(&["branch", "side"]);
    repo.write("g.txt", "g edited\n");
    repo.write("staged.txt", "staged\n");
    repo.git(&["add", "staged.txt"]);
    repo.write("untracked.txt", "mine\n");
    let side = id(&repo, "side");
    checkout(&repo.path, "refs/heads/side", &side, &token(&repo)).unwrap();
    assert_eq!(on(&repo), "refs/heads/side");
    assert_eq!(
        fs::read_to_string(repo.path.join("g.txt")).unwrap(),
        "g edited\n"
    );
    assert_eq!(
        repo.text(&["diff", "--cached", "--name-only"]),
        "staged.txt"
    );
    assert_eq!(
        fs::read_to_string(repo.path.join("untracked.txt")).unwrap(),
        "mine\n"
    );
}

#[test]
fn refuses_changes_that_the_switch_would_overwrite() {
    let repo = two_commits();
    let old = id(&repo, "old");
    // Unstaged edit of a file that differs on the target.
    repo.write("f.txt", "unstaged\n");
    let token = token(&repo);
    refused(&repo, || {
        checkout(&repo.path, "refs/heads/old", &old, &token)
    });
    let token = self::token(&repo);
    let error = refused(&repo, || create(&repo.path, "new", &old, &token));
    assert!(error.contains("Nothing was changed"), "{error}");
    // Staged edit.
    repo.git(&["add", "f.txt"]);
    let token = self::token(&repo);
    refused(&repo, || {
        checkout(&repo.path, "refs/heads/old", &old, &token)
    });
    refused(&repo, || create(&repo.path, "new", &old, &token));
}

#[test]
fn refuses_untracked_and_ignored_files_the_switch_would_overwrite() {
    let repo = two_commits();
    repo.git(&["switch", "--quiet", "-c", "with-secret"]);
    repo.commit_file("secret.env", "from the branch\n", "secret");
    repo.git(&["switch", "--quiet", "main"]);
    let target = id(&repo, "with-secret");
    repo.write("secret.env", "personal\n");
    let token = token(&repo);
    refused(&repo, || {
        checkout(&repo.path, "refs/heads/with-secret", &target, &token)
    });
    refused(&repo, || create(&repo.path, "copy", &target, &token));
    // Ignored: plain `git switch` would replace it silently.
    fs::write(repo.path.join(".git/info/exclude"), "secret.env\n").unwrap();
    let token = self::token(&repo);
    let error = refused(&repo, || {
        checkout(&repo.path, "refs/heads/with-secret", &target, &token)
    });
    assert!(error.contains("secret.env"), "{error}");
    refused(&repo, || create(&repo.path, "copy", &target, &token));
    assert_eq!(
        fs::read_to_string(repo.path.join("secret.env")).unwrap(),
        "personal\n"
    );
}

/// `main` and `side` both changed `f.txt`.
fn diverged() -> TempRepo {
    let repo = two_commits();
    repo.git(&["switch", "--quiet", "-c", "side", "old"]);
    repo.commit_file("f.txt", "side\n", "side");
    repo.git(&["switch", "--quiet", "main"]);
    repo
}

#[test]
fn refuses_operations_in_progress_and_conflicts() {
    let repo = diverged();
    let old = id(&repo, "old");
    let merge = repo.run(&["merge", "side"]);
    assert!(!merge.status.success());
    let token = token(&repo);
    let error = refused(&repo, || {
        checkout(&repo.path, "refs/heads/old", &old, &token)
    });
    assert!(error.contains("A merge is in progress"), "{error}");
    // Unmerged entries without a merge in progress (as `stash pop` leaves them).
    fs::remove_file(repo.path.join(".git/MERGE_HEAD")).unwrap();
    let token = self::token(&repo);
    let error = refused(&repo, || create(&repo.path, "x", &old, &token));
    assert!(error.contains("unresolved conflicts"), "{error}");
    repo.git(&["reset", "--quiet", "--hard"]);

    let side = id(&repo, "side");
    assert!(!repo.run(&["cherry-pick", &side]).status.success());
    let token = self::token(&repo);
    let error = refused(&repo, || {
        checkout(&repo.path, "refs/heads/old", &old, &token)
    });
    assert!(error.contains("A cherry-pick is in progress"), "{error}");
    repo.git(&["cherry-pick", "--abort"]);

    assert!(!repo.run(&["rebase", "side"]).status.success());
    let token = self::token(&repo);
    let error = refused(&repo, || {
        checkout(&repo.path, "refs/heads/old", &old, &token)
    });
    assert!(error.contains("A rebase"), "{error}");
}

#[test]
fn refuses_a_branch_checked_out_in_a_linked_worktree() {
    let repo = two_commits();
    let linked = crate::test_dirs::TempDir::new("gm87-linked");
    let linked_path = linked.0.join("wt");
    repo.git(&[
        "worktree",
        "add",
        "--quiet",
        linked_path.to_str().unwrap(),
        "old",
    ]);
    let branches = list(&repo.path).unwrap();
    let old = local(&branches.local, "old");
    let shown = fs::canonicalize(old.worktree.as_deref().expect("linked worktree shown")).unwrap();
    assert_eq!(shown, fs::canonicalize(&linked_path).unwrap());
    assert!(
        local(&branches.local, "main").worktree.is_none(),
        "this worktree's branch"
    );
    let error = refused(&repo, || {
        checkout(&repo.path, "refs/heads/old", &old.id, &branches.token)
    });
    assert!(error.contains("another worktree"), "{error}");

    // From the linked worktree, main is the one checked out elsewhere.
    let linked_branches = list(&linked_path).unwrap();
    assert!(local(&linked_branches.local, "main").worktree.is_some());
    assert!(local(&linked_branches.local, "old").current);
    repo.git(&[
        "worktree",
        "remove",
        "--force",
        linked_path.to_str().unwrap(),
    ]);
}

#[test]
fn refuses_leaving_commits_only_a_detached_head_holds() {
    let repo = two_commits();
    repo.git(&["switch", "--quiet", "--detach"]);
    repo.commit_file("f.txt", "detached work\n", "detached");
    let old = id(&repo, "old");
    let token = token(&repo);
    let error = refused(&repo, || {
        checkout(&repo.path, "refs/heads/old", &old, &token)
    });
    assert!(error.contains("no branch holds"), "{error}");
    refused(&repo, || create(&repo.path, "elsewhere", &old, &token));
    // Branching on HEAD keeps them.
    let head = id(&repo, "HEAD");
    create(&repo.path, "keep", &head, &token).unwrap();
    assert_eq!(on(&repo), "refs/heads/keep");

    // A detached HEAD on a commit a branch holds may be left.
    repo.git(&["switch", "--quiet", "--detach", "main"]);
    checkout(&repo.path, "refs/heads/old", &old, &self::token(&repo)).unwrap();
}

#[test]
fn removes_the_new_branch_when_the_switch_fails() {
    let repo = two_commits();
    let old = id(&repo, "old");
    let token = token(&repo);
    let error = refused(&repo, || {
        with_fault("switch", false, || create(&repo.path, "new", &old, &token)).unwrap()
    });
    assert!(
        error.contains("injected fault") && error.contains("Nothing was changed"),
        "{error}"
    );
}

#[test]
fn keeps_the_new_branch_when_git_switched_but_its_outcome_was_lost() {
    let repo = two_commits();
    let old = id(&repo, "old");
    let token = token(&repo);
    let error = with_fault("switch-output", false, || {
        create(&repo.path, "new", &old, &token)
    })
    .unwrap()
    .unwrap_err();
    assert!(
        error.contains("Switched to 'new'") && error.contains("injected fault"),
        "{error}"
    );
    assert_eq!(on(&repo), "refs/heads/new");
    assert_eq!(id(&repo, "HEAD"), old);
}

#[test]
fn removes_the_new_branch_when_git_did_not_switch_and_its_outcome_was_lost() {
    let repo = two_commits();
    let old = id(&repo, "old");
    repo.write("f.txt", "unstaged\n"); // Git refuses the switch to old
    let token = token(&repo);
    let error = refused(&repo, || {
        with_fault("switch-output", false, || {
            create(&repo.path, "new", &old, &token)
        })
        .unwrap()
    });
    assert!(
        error.contains("injected fault") && error.contains("Nothing was changed"),
        "{error}"
    );
}

#[test]
fn keeps_the_new_branch_when_head_cannot_be_read_after_the_switch() {
    // Git switched.
    let repo = two_commits();
    let (old, main) = (id(&repo, "old"), id(&repo, "main"));
    let error = with_fault("switch-head", false, || {
        create(&repo.path, "new", &old, &token(&repo))
    })
    .unwrap()
    .unwrap_err();
    assert!(
        error.contains("Could not tell whether the switch to 'new' happened")
            && error.contains("'new' was kept")
            && !error.contains("Nothing was changed"),
        "{error}"
    );
    assert_eq!(on(&repo), "refs/heads/new");
    // Git refused (f.txt would be overwritten): the branch is kept all the same, as it cannot be told apart from a
    // checked-out one; nothing else changed.
    repo.write("f.txt", "unstaged\n");
    let token = token(&repo);
    let before = everything(&repo);
    let error = with_fault("switch-head", false, || {
        create(&repo.path, "other", &main, &token)
    })
    .unwrap()
    .unwrap_err();
    assert!(
        error.contains("'other' was kept") && !error.contains("Nothing was changed"),
        "{error}"
    );
    assert_eq!(id(&repo, "refs/heads/other"), main);
    repo.git(&["update-ref", "-d", "refs/heads/other"]);
    assert_eq!(everything(&repo), before);
}

#[test]
fn reports_a_switch_that_happened_before_git_failed() {
    let repo = two_commits();
    let hook = repo.path.join(".git/hooks/post-checkout");
    fs::write(&hook, "#!/bin/sh\necho hook failed >&2\nexit 3\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let old = id(&repo, "old");
    let error = checkout(&repo.path, "refs/heads/old", &old, &token(&repo)).unwrap_err();
    assert!(
        error.contains("Switched to 'old', but Git reported an error")
            && error.contains("hook failed"),
        "{error}"
    );
    assert_eq!(on(&repo), "refs/heads/old");
    let error = create(&repo.path, "new", &id(&repo, "main"), &token(&repo)).unwrap_err();
    assert!(error.contains("Switched to 'new'"), "{error}");
    assert_eq!(
        on(&repo),
        "refs/heads/new",
        "the branch the switch reached is kept"
    );
}

#[test]
fn reports_an_upstream_that_could_not_be_set() {
    let repo = with_remote();
    let two = id(&repo, "main");
    repo.git(&["switch", "--quiet", "old"]);
    let token = token(&repo);
    let error = with_fault("set-upstream", false, || {
        create_tracking(
            &repo.path,
            "refs/remotes/origin/feature/x",
            &two,
            "feature/x",
            &token,
        )
    })
    .unwrap()
    .unwrap_err();
    assert!(error.contains("upstream could not be set"), "{error}");
    let branches = list(&repo.path).unwrap();
    let created = local(&branches.local, "feature/x");
    assert!(created.current && created.upstream.is_none());
}

#[test]
fn listing_writes_nothing() {
    let repo = with_remote();
    repo.write("f.txt", "edited\n");
    repo.write("new.txt", "new\n");
    let before = everything(&repo);
    list(&repo.path).unwrap();
    read(&repo.path).unwrap();
    assert_eq!(everything(&repo), before);
}

#[test]
fn name_check_runs_no_option() {
    // `--branch` must not swallow a name that looks like an option of check-ref-format.
    let repo = two_commits();
    let state = read(&repo.path).unwrap();
    assert!(check_new_name(&repo.path, "--normalize", &state).is_err());
    assert!(check_new_name(&repo.path, "feature/équipe", &state).is_ok());
}
