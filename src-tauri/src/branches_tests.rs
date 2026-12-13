//! GM-87: branch listing, creation and checkout on throwaway repositories. Every refusal compares HEAD, every ref,
//! the config, the index (bytes and stages), the object count, every working tree file (ignored ones included) and the
//! status before and after.
use super::{
    Branch, Head, Setting, UpstreamConfig, check_new_name, checkout, create, create_tracking,
    delete, deleted, list, parse_branch_config, read, rename, set_upstream, upstream_changed,
    upstream_config,
};
use crate::conflict_blocks::tests::{State, state, with_fault};
use crate::regression_tests::TempRepo;
use std::{collections::BTreeMap, fs, path::Path};

#[derive(Debug, PartialEq)]
pub(crate) struct Everything {
    head: String,
    refs: String,
    config: Vec<u8>,
    state: State,
}

pub(crate) fn everything(repo: &TempRepo) -> Everything {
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
pub(crate) fn refused(repo: &TempRepo, action: impl FnOnce() -> Result<(), String>) -> String {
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
fn refuses_creating_a_branch_onto_settings_left_for_its_name() {
    let repo = with_remote();
    let token = token(&repo);
    let two = id(&repo, "main");
    // Left by an earlier branch (a delete whose config write failed, or by hand): the new branch would inherit them.
    repo.git(&["config", "branch.ghost.remote", "origin"]);
    repo.git(&["config", "branch.ghost.merge", "refs/heads/elsewhere"]);
    let error = refused(&repo, || create(&repo.path, "ghost", &two, &token));
    assert!(
        error.contains("branch.ghost.remote (local config)")
            && error.contains("git config --remove-section branch.ghost"),
        "{error}"
    );
    repo.git(&["config", "--remove-section", "branch.ghost"]);
    repo.git(&["config", "branch.ghost.rebase", "true"]);
    let error = refused(&repo, || {
        create_tracking(
            &repo.path,
            "refs/remotes/origin/feature/x",
            &two,
            "ghost",
            &token,
        )
    });
    assert!(error.contains("branch.ghost.rebase"), "{error}");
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
fn checks_out_a_branch_whose_name_reads_as_an_option() {
    // Valid refs Git itself only refuses to create with `git branch`: a crafted repository can hold them.
    let repo = two_commits();
    let old = id(&repo, "old");
    for name in ["--orphan=x", "--detach", "-cfoo"] {
        repo.git(&["update-ref", &format!("refs/heads/{name}"), &old]);
    }
    for name in ["--orphan=x", "--detach", "-cfoo"] {
        let refname = format!("refs/heads/{name}");
        checkout(&repo.path, &refname, &old, &token(&repo)).unwrap();
        assert_eq!(on(&repo), refname);
        assert_eq!(
            fs::read_to_string(repo.path.join("f.txt")).unwrap(),
            "one\n"
        );
    }
    assert_eq!(
        repo.text(&["for-each-ref", "--format=%(refname)", "refs/heads"]),
        "refs/heads/--detach\nrefs/heads/--orphan=x\nrefs/heads/-cfoo\nrefs/heads/main\nrefs/heads/old",
        "no branch created"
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
fn sets_the_upstream_when_the_switch_happened_before_git_failed() {
    let repo = with_remote();
    let two = id(&repo, "main");
    repo.git(&["switch", "--quiet", "old"]);
    let hook = repo.path.join(".git/hooks/post-checkout");
    fs::write(&hook, "#!/bin/sh\necho hook failed >&2\nexit 3\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let error = create_tracking(
        &repo.path,
        "refs/remotes/origin/feature/x",
        &two,
        "feature/x",
        &token(&repo),
    )
    .unwrap_err();
    assert!(
        error.contains("Switched to 'feature/x', but Git reported an error")
            && error.contains("hook failed")
            && error.contains("Its upstream was set to 'origin/feature/x'"),
        "{error}"
    );
    assert_eq!(on(&repo), "refs/heads/feature/x");
    assert_eq!(repo.text(&["config", "branch.feature/x.remote"]), "origin");
    assert_eq!(
        repo.text(&["config", "branch.feature/x.merge"]),
        "refs/heads/feature/x"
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

// GM-88: rename, safe delete and upstream. Besides `everything`, successes compare the reflogs and the config outside
// the branch's own settings, so that only the targeted ref, reflog and settings change.

/// Every reflog, by its path under `.git/logs`.
fn logs(repo: &TempRepo) -> BTreeMap<String, Vec<u8>> {
    fn walk(dir: &Path, prefix: &str, logs: &mut BTreeMap<String, Vec<u8>>) {
        for entry in fs::read_dir(dir).unwrap() {
            let entry = entry.unwrap();
            let name = format!("{prefix}{}", entry.file_name().to_string_lossy());
            if entry.file_type().unwrap().is_dir() {
                walk(&entry.path(), &format!("{name}/"), logs);
            } else {
                logs.insert(name, fs::read(entry.path()).unwrap());
            }
        }
    }
    let mut logs = BTreeMap::new();
    walk(&repo.path.join(".git/logs"), "", &mut logs);
    logs
}

fn sorted_lines(text: &str) -> Vec<String> {
    let mut lines: Vec<_> = text
        .lines()
        .map(|line| line.trim_end().to_owned())
        .collect();
    lines.sort();
    lines
}

/// The repository config, without the settings of the branches `names`.
fn config_except(repo: &TempRepo, names: &[&str]) -> Vec<String> {
    repo.text(&["config", "--local", "--list"])
        .lines()
        .filter(|line| {
            !names
                .iter()
                .any(|name| line.starts_with(&format!("branch.{name}.")))
        })
        .map(str::to_owned)
        .collect()
}

fn setting(repo: &TempRepo, key: &str) -> Option<String> {
    let output = repo.run(&["config", "--get-all", key]);
    output
        .status
        .success()
        .then(|| String::from_utf8(output.stdout).unwrap().trim().to_owned())
}

/// Holds `.git/config.lock` as another Git process would: every config write fails, reads still work.
fn lock_config(repo: &TempRepo) {
    fs::write(repo.path.join(".git/config.lock"), "").unwrap();
}

fn unlock_config(repo: &TempRepo) {
    fs::remove_file(repo.path.join(".git/config.lock")).unwrap();
}

#[test]
fn renames_a_branch_keeping_its_commits_reflog_and_upstream() {
    let repo = with_remote();
    repo.git(&["branch", "--set-upstream-to=origin/main", "old"]);
    repo.write("f.txt", "unsaved\n");
    repo.write("new.txt", "untracked\n");
    let branches = list(&repo.path).unwrap();
    let old = local(&branches.local, "old");
    assert_eq!(
        old.config,
        UpstreamConfig {
            remote: Some("origin".to_owned()),
            merge: Some("refs/heads/main".to_owned()),
        }
    );
    let (before, mut logs_before) = (everything(&repo), logs(&repo));
    let others = config_except(&repo, &["old"]);
    rename(
        &repo.path,
        "refs/heads/old",
        &old.id,
        "feature/renamed",
        &branches.token,
    )
    .unwrap();

    let after = everything(&repo);
    assert_eq!((&after.head, &after.state), (&before.head, &before.state));
    assert_eq!(
        sorted_lines(&after.refs),
        sorted_lines(
            &before
                .refs
                .replace("refs/heads/old ", "refs/heads/feature/renamed ")
        )
    );
    assert_eq!(config_except(&repo, &["feature/renamed"]), others);
    assert_eq!(setting(&repo, "branch.old.remote"), None);
    assert_eq!(
        setting(&repo, "branch.feature/renamed.merge").as_deref(),
        Some("refs/heads/main")
    );
    // The reflog moved with the branch, its entries kept; no other reflog changed.
    let mut logs_after = logs(&repo);
    let moved = logs_after.remove("refs/heads/feature/renamed").unwrap();
    let old_log = logs_before.remove("refs/heads/old").unwrap();
    assert!(moved.starts_with(&old_log) && moved.len() > old_log.len());
    assert_eq!(logs_after, logs_before);
    let renamed = list(&repo.path).unwrap();
    let renamed = local(&renamed.local, "feature/renamed");
    assert_eq!(renamed.id, old.id);
    assert_eq!(
        renamed.upstream.as_ref().unwrap().refname,
        "refs/remotes/origin/main"
    );
}

#[test]
fn renames_the_current_branch_and_head_follows() {
    let repo = two_commits();
    repo.write("f.txt", "unsaved\n");
    repo.write("staged.txt", "staged\n");
    repo.git(&["add", "staged.txt"]);
    repo.write("untracked.txt", "mine\n");
    let main = id(&repo, "main");
    let before = everything(&repo);
    rename(&repo.path, "refs/heads/main", &main, "trunk", &token(&repo)).unwrap();
    let after = everything(&repo);
    assert_eq!(after.head, "ref: refs/heads/trunk\n");
    assert_eq!(
        after.state, before.state,
        "index and working tree untouched"
    );
    let branches = list(&repo.path).unwrap();
    assert_eq!(
        branches.head,
        Head::Attached {
            refname: "refs/heads/trunk".to_owned(),
            name: "trunk".to_owned(),
            id: main,
        }
    );
    assert!(local(&branches.local, "trunk").current);
}

#[test]
fn refuses_unsafe_renames() {
    let repo = with_remote();
    repo.git(&["branch", "feature"]);
    repo.git(&["branch", "team/a"]);
    repo.git(&["symbolic-ref", "refs/heads/alias", "refs/heads/main"]);
    let token = token(&repo);
    let (one, two) = (id(&repo, "old"), id(&repo, "main"));
    let rename_old = |name: &str| rename(&repo.path, "refs/heads/old", &one, name, &token);
    for (name, expected) in [
        ("main", "already exists"),
        ("MAIN", "already exists"),
        ("Old", "already exists"),
        ("feature/x", "clashes"),
        ("team", "clashes"),
        ("old/sub", "clashes"),
        ("", "not a valid"),
        ("with space", "not a valid"),
        ("-x", "not a valid"),
        ("@{-1}", "not a valid"),
        ("a..b", "not a valid"),
    ] {
        let error = refused(&repo, || rename_old(name));
        assert!(error.contains(expected), "{name:?}: {error}");
    }
    // Settings left for the new name would merge into the renamed branch.
    repo.git(&["config", "branch.ghost.remote", "origin"]);
    let error = refused(&repo, || rename_old("ghost"));
    assert!(error.contains("left from an earlier branch"), "{error}");
    for (refname, id, expected) in [
        ("refs/remotes/origin/main", &one, "Choose a local branch"),
        ("refs/heads/alias", &two, "pointer"),
        ("refs/heads/missing", &one, "no longer exists"),
        ("refs/heads/old", &two, "moved since"),
    ] {
        let error = refused(&repo, || rename(&repo.path, refname, id, "x", &token));
        assert!(error.contains(expected), "{refname}: {error}");
    }
    repo.write("new.txt", "new\n");
    let error = refused(&repo, || rename_old("x"));
    assert!(
        error.contains("changed since the branches were shown"),
        "{error}"
    );
}

#[test]
fn refuses_renaming_or_deleting_a_branch_in_a_linked_worktree() {
    let repo = two_commits();
    let linked = crate::test_dirs::TempDir::new("gm88-linked");
    let linked_path = linked.0.join("wt");
    repo.git(&[
        "worktree",
        "add",
        "--quiet",
        linked_path.to_str().unwrap(),
        "old",
    ]);
    let token = token(&repo);
    let old = id(&repo, "old");
    let error = refused(&repo, || {
        rename(&repo.path, "refs/heads/old", &old, "renamed", &token)
    });
    assert!(error.contains("another worktree"), "{error}");
    let error = refused(&repo, || delete(&repo.path, "refs/heads/old", &old, &token));
    assert!(error.contains("another worktree"), "{error}");
    let linked_head = crate::regression_tests::git_in(&linked_path, &["symbolic-ref", "HEAD"]);
    assert_eq!(
        String::from_utf8(linked_head.stdout).unwrap().trim(),
        "refs/heads/old"
    );
    repo.git(&[
        "worktree",
        "remove",
        "--force",
        linked_path.to_str().unwrap(),
    ]);
}

#[test]
fn reports_a_rename_whose_upstream_settings_could_not_move() {
    let repo = with_remote();
    repo.git(&["branch", "--set-upstream-to=origin/main", "main"]);
    repo.git(&["config", "branch.main.rebase", "true"]);
    let main = id(&repo, "main");
    let token = token(&repo);
    lock_config(&repo);
    let error = rename(&repo.path, "refs/heads/main", &main, "trunk", &token).unwrap_err();
    unlock_config(&repo);
    assert!(
        error.contains("only partly renamed")
            && error.contains("'main' does not exist")
            && error.contains(&format!("'trunk' is on {main}"))
            && error.contains("still under 'main'")
            && error.contains("branch.main.rebase (local config)")
            && error.contains("git config --rename-section branch.main branch.trunk")
            && !error.contains("Nothing was changed"),
        "{error}"
    );
    assert_eq!(on(&repo), "refs/heads/trunk", "HEAD followed the ref");
    // The announced recovery completes the rename.
    repo.git(&["config", "--rename-section", "branch.main", "branch.trunk"]);
    let branches = list(&repo.path).unwrap();
    assert_eq!(
        local(&branches.local, "trunk")
            .upstream
            .as_ref()
            .unwrap()
            .refname,
        "refs/remotes/origin/main"
    );
    assert_eq!(
        setting(&repo, "branch.trunk.rebase").as_deref(),
        Some("true")
    );
}

#[test]
fn reports_a_rename_whose_outcome_was_lost() {
    let repo = two_commits();
    let old = id(&repo, "old");
    let error = with_fault("rename-output", false, || {
        rename(&repo.path, "refs/heads/old", &old, "new", &token(&repo))
    })
    .unwrap()
    .unwrap_err();
    assert!(
        error.contains("Renamed 'old' to 'new', but Git reported an error afterwards")
            && error.contains("injected fault"),
        "{error}"
    );
    assert_eq!(id(&repo, "refs/heads/new"), old);
}

#[test]
fn deletes_a_merged_branch_and_nothing_else() {
    let repo = with_remote();
    // old is on origin/main, its upstream, and an ancestor of main.
    repo.git(&["branch", "--set-upstream-to=origin/main", "old"]);
    repo.write("f.txt", "unsaved\n");
    let branches = list(&repo.path).unwrap();
    let old = local(&branches.local, "old");
    let (before, mut logs_before) = (everything(&repo), logs(&repo));
    let others = config_except(&repo, &["old"]);
    delete(&repo.path, "refs/heads/old", &old.id, &branches.token).unwrap();
    let after = everything(&repo);
    assert_eq!((&after.head, &after.state), (&before.head, &before.state));
    let mut refs = sorted_lines(&before.refs);
    refs.retain(|line| !line.starts_with("refs/heads/old "));
    assert_eq!(sorted_lines(&after.refs), refs);
    assert_eq!(config_except(&repo, &[]), others, "its settings removed");
    // Git removes the branch's own reflog; HEAD's and the others stay.
    logs_before.remove("refs/heads/old").unwrap();
    assert_eq!(logs(&repo), logs_before);
}

#[test]
fn refuses_deletes_that_could_lose_commits() {
    let repo = two_commits();
    // Unmerged: a commit only `side` holds.
    repo.git(&["switch", "--quiet", "-c", "side"]);
    repo.commit_file("s.txt", "side\n", "side");
    // Squash-merged: main got the change, not the commits.
    repo.git(&["switch", "--quiet", "-c", "feature", "main"]);
    repo.commit_file("g.txt", "g1\n", "g1");
    repo.commit_file("g.txt", "g2\n", "g2");
    repo.git(&["switch", "--quiet", "main"]);
    repo.git(&["merge", "--quiet", "--squash", "feature"]);
    repo.git(&["commit", "--quiet", "-m", "squash feature"]);
    // Also held by a detached HEAD, which does not count (nor does the reflog).
    repo.git(&["switch", "--quiet", "-c", "tmp"]);
    repo.commit_file("t.txt", "t\n", "tmp");
    repo.git(&["switch", "--quiet", "--detach"]);
    let token = token(&repo);
    for (name, count) in [("tmp", 1), ("feature", 2), ("side", 1)] {
        let refname = format!("refs/heads/{name}");
        let error = refused(&repo, || {
            delete(&repo.path, &refname, &id(&repo, name), &token)
        });
        assert!(
            error.contains(&format!("holds {count} commit(s)"))
                && error.contains("only in the reflog"),
            "{name}: {error}"
        );
    }
    repo.git(&["switch", "--quiet", "main"]);
    let token = self::token(&repo);
    let error = refused(&repo, || {
        delete(&repo.path, "refs/heads/main", &id(&repo, "main"), &token)
    });
    assert!(error.contains("current branch"), "{error}");
}

#[test]
fn refuses_deletes_of_stale_or_wrong_targets() {
    let repo = diverged();
    repo.git(&["branch", "copy", "old"]);
    let token = token(&repo);
    let (one, side) = (id(&repo, "old"), id(&repo, "side"));
    for (refname, id, expected) in [
        ("refs/tags/v1", &one, "Choose a local branch"),
        ("old", &one, "Choose a local branch"),
        ("refs/heads/old", &side, "moved since"),
        ("refs/heads/missing", &one, "no longer exists"),
    ] {
        let error = refused(&repo, || delete(&repo.path, refname, id, &token));
        assert!(error.contains(expected), "{refname}: {error}");
    }
    // Deleted since it was shown (refs alone do not change the token).
    repo.git(&["update-ref", "-d", "refs/heads/copy"]);
    let error = refused(&repo, || {
        delete(&repo.path, "refs/heads/copy", &one, &token)
    });
    assert!(error.contains("no longer exists"), "{error}");
    repo.write("new.txt", "new\n");
    let error = refused(&repo, || delete(&repo.path, "refs/heads/old", &one, &token));
    assert!(
        error.contains("changed since the branches were shown"),
        "{error}"
    );
    fs::remove_file(repo.path.join("new.txt")).unwrap();
    assert!(!repo.run(&["merge", "side"]).status.success());
    let token = self::token(&repo);
    let error = refused(&repo, || delete(&repo.path, "refs/heads/old", &one, &token));
    assert!(error.contains("A merge is in progress"), "{error}");
}

#[test]
fn deletes_a_squash_merged_branch_whose_commits_a_remote_tracking_branch_keeps() {
    let repo = with_remote();
    repo.git(&["switch", "--quiet", "-c", "topic"]);
    repo.commit_file("g.txt", "g\n", "g");
    repo.git(&[
        "update-ref",
        "refs/remotes/origin/topic",
        &id(&repo, "topic"),
    ]);
    repo.git(&["branch", "--set-upstream-to=origin/topic"]);
    repo.git(&["switch", "--quiet", "main"]);
    repo.git(&["merge", "--quiet", "--squash", "topic"]);
    repo.git(&["commit", "--quiet", "-m", "squash topic"]);
    let topic = id(&repo, "topic");
    delete(&repo.path, "refs/heads/topic", &topic, &token(&repo)).unwrap();
    assert_eq!(id(&repo, "refs/remotes/origin/topic"), topic);
    assert_eq!(setting(&repo, "branch.topic.merge"), None);
}

#[test]
fn deletes_a_gone_branch_only_when_its_commits_are_kept() {
    let repo = with_remote();
    let one = id(&repo, "old");
    repo.git(&["update-ref", "refs/remotes/origin/merged", &one]);
    repo.git(&["branch", "--track", "gone-merged", "origin/merged"]);
    repo.git(&["switch", "--quiet", "-c", "gone-unique"]);
    repo.commit_file("u.txt", "u\n", "unique");
    repo.git(&[
        "update-ref",
        "refs/remotes/origin/unique",
        &id(&repo, "HEAD"),
    ]);
    repo.git(&["branch", "--set-upstream-to=origin/unique"]);
    repo.git(&["switch", "--quiet", "main"]);
    // Deleted on the remote and pruned.
    repo.git(&["update-ref", "-d", "refs/remotes/origin/merged"]);
    repo.git(&["update-ref", "-d", "refs/remotes/origin/unique"]);
    let branches = list(&repo.path).unwrap();
    for name in ["gone-merged", "gone-unique"] {
        assert!(local(&branches.local, name).upstream.as_ref().unwrap().gone);
    }
    let unique = local(&branches.local, "gone-unique").id.clone();
    let error = refused(&repo, || {
        delete(
            &repo.path,
            "refs/heads/gone-unique",
            &unique,
            &branches.token,
        )
    });
    assert!(error.contains("holds 1 commit(s)"), "{error}");
    delete(&repo.path, "refs/heads/gone-merged", &one, &branches.token).unwrap();
    assert_eq!(setting(&repo, "branch.gone-merged.remote"), None);
}

#[test]
fn reports_gits_own_refusal_with_nothing_changed() {
    // Another branch keeps side's commit, but side is not merged into HEAD (Git's check without an upstream).
    let repo = diverged();
    repo.git(&["branch", "copy", "side"]);
    let side = id(&repo, "side");
    let token = token(&repo);
    let error = refused(&repo, || {
        delete(&repo.path, "refs/heads/side", &side, &token)
    });
    assert!(
        error.contains("Could not delete 'side'")
            && error.contains("not fully merged")
            && error.contains("Nothing was changed"),
        "{error}"
    );
}

#[test]
fn reports_upstream_settings_left_after_a_delete() {
    let repo = with_remote();
    repo.git(&["branch", "--set-upstream-to=origin/main", "old"]);
    let one = id(&repo, "old");
    let token = token(&repo);
    lock_config(&repo);
    let error = delete(&repo.path, "refs/heads/old", &one, &token).unwrap_err();
    unlock_config(&repo);
    assert!(
        error.contains(&format!("Deleted 'old' (it was on {one})"))
            && error.contains("settings remain in the repository config")
            && error.contains("git config --remove-section branch.old"),
        "{error}"
    );
    assert!(
        !repo
            .run(&["rev-parse", "--verify", "--quiet", "refs/heads/old"])
            .status
            .success()
    );
    repo.git(&["config", "--remove-section", "branch.old"]);
    assert_eq!(setting(&repo, "branch.old.remote"), None);
}

#[test]
fn reports_a_delete_whose_outcome_was_lost_or_unreadable() {
    let repo = two_commits();
    let one = id(&repo, "old");
    repo.git(&["branch", "copy", "old"]);
    let error = with_fault("delete-output", false, || {
        delete(&repo.path, "refs/heads/old", &one, &token(&repo))
    })
    .unwrap()
    .unwrap_err();
    assert!(
        error.contains(&format!(
            "Deleted 'old' (it was on {one}), but Git reported an error afterwards"
        )),
        "{error}"
    );
    let error = with_fault("read-after", false, || {
        delete(&repo.path, "refs/heads/copy", &one, &token(&repo))
    })
    .unwrap()
    .unwrap_err();
    assert!(
        error.contains("Could not tell whether 'copy' was deleted")
            && !error.contains("Nothing was changed"),
        "{error}"
    );
}

#[test]
fn sets_replaces_and_removes_an_upstream() {
    let repo = with_remote();
    repo.write("f.txt", "unsaved\n");
    let two = id(&repo, "main");
    let others = config_except(&repo, &["old"]);
    let before = everything(&repo);
    let unchanged = || {
        let after = everything(&repo);
        assert_eq!(
            (&after.head, &after.refs, &after.state),
            (&before.head, &before.refs, &before.state)
        );
        assert_eq!(config_except(&repo, &["old"]), others);
    };
    let change = |upstream: Option<(&str, &str)>| {
        let branches = list(&repo.path).unwrap();
        let old = local(&branches.local, "old");
        set_upstream(
            &repo.path,
            "refs/heads/old",
            &old.id,
            &old.config,
            old.upstream.as_ref().map(|shown| shown.refname.as_str()),
            upstream,
            &branches.token,
        )
    };
    change(Some(("refs/remotes/origin/feature/x", &two))).unwrap();
    unchanged();
    assert_eq!(
        setting(&repo, "branch.old.remote").as_deref(),
        Some("origin")
    );
    assert_eq!(
        setting(&repo, "branch.old.merge").as_deref(),
        Some("refs/heads/feature/x")
    );
    // Replaced by a local branch.
    change(Some(("refs/heads/main", &two))).unwrap();
    unchanged();
    assert_eq!(setting(&repo, "branch.old.remote").as_deref(), Some("."));
    assert_eq!(
        setting(&repo, "branch.old.merge").as_deref(),
        Some("refs/heads/main")
    );
    let branches = list(&repo.path).unwrap();
    let upstream = local(&branches.local, "old").upstream.as_ref().unwrap();
    assert_eq!(
        (upstream.refname.as_str(), upstream.behind),
        ("refs/heads/main", Some(1))
    );
    change(None).unwrap();
    unchanged();
    assert_eq!(setting(&repo, "branch.old.remote"), None);
    assert_eq!(setting(&repo, "branch.old.merge"), None);
    assert!(
        local(&list(&repo.path).unwrap().local, "old")
            .upstream
            .is_none()
    );
}

#[test]
fn refuses_unsafe_upstream_changes() {
    let repo = with_remote();
    repo.git(&["branch", "--set-upstream-to=origin/main", "old"]);
    let branches = list(&repo.path).unwrap();
    let token = branches.token.clone();
    let (one, two) = (id(&repo, "old"), id(&repo, "main"));
    let shown = local(&branches.local, "old").config.clone();
    // As the page sends it for `old` (shown tracking origin/main).
    let set_old = |config: &UpstreamConfig, upstream: Option<(&str, &str)>| {
        set_upstream(
            &repo.path,
            "refs/heads/old",
            &one,
            config,
            Some("refs/remotes/origin/main"),
            upstream,
            &token,
        )
    };
    for (target, id, expected) in [
        ("refs/remotes/origin/HEAD", &one, "Choose a remote-tracking"),
        ("refs/tags/v1", &one, "Choose a remote-tracking"),
        ("origin/main", &one, "Choose a remote-tracking"),
        ("refs/heads/old", &one, "Choose a remote-tracking"),
        ("refs/heads/missing", &one, "no longer exists"),
        ("refs/remotes/origin/feature/x", &one, "moved since"),
    ] {
        let error = refused(&repo, || set_old(&shown, Some((target, id))));
        assert!(error.contains(expected), "{target}: {error}");
    }
    let none = UpstreamConfig::default();
    let error = refused(&repo, || {
        set_upstream(
            &repo.path,
            "refs/heads/nope",
            &one,
            &none,
            None,
            Some(("refs/heads/main", &two)),
            &token,
        )
    });
    assert!(error.contains("no longer exists"), "{error}");
    // Shown without an upstream.
    let error = refused(&repo, || {
        set_upstream(
            &repo.path,
            "refs/heads/old",
            &one,
            &none,
            None,
            None,
            &token,
        )
    });
    assert!(error.contains("changed since it was shown"), "{error}");
    // Changed by another program since it was shown: the merge setting, then only the remote's mapping.
    repo.git(&["config", "branch.old.merge", "refs/heads/feature/x"]);
    let error = refused(&repo, || set_old(&shown, None));
    assert!(error.contains("changed since it was shown"), "{error}");
    repo.git(&["config", "branch.old.merge", "refs/heads/main"]);
    repo.git(&[
        "config",
        "remote.origin.fetch",
        "+refs/heads/*:refs/remotes/mirror/*",
    ]);
    assert_eq!(local(&list(&repo.path).unwrap().local, "old").config, shown);
    let error = refused(&repo, || set_old(&shown, None));
    assert!(error.contains("changed since it was shown"), "{error}");
    repo.git(&[
        "config",
        "remote.origin.fetch",
        "+refs/heads/*:refs/remotes/origin/*",
    ]);
    // Nothing to remove.
    let error = refused(&repo, || {
        set_upstream(
            &repo.path,
            "refs/heads/main",
            &two,
            &none,
            None,
            None,
            &token,
        )
    });
    assert!(error.contains("has no upstream"), "{error}");
    repo.write("new.txt", "new\n");
    let error = refused(&repo, || set_old(&shown, None));
    assert!(
        error.contains("changed since the branches were shown"),
        "{error}"
    );
}

#[test]
fn removes_a_gone_or_unmapped_upstream() {
    let repo = with_remote();
    let one = id(&repo, "old");
    repo.git(&["update-ref", "refs/remotes/origin/tmp", &one]);
    repo.git(&["branch", "--track", "tracked", "origin/tmp"]);
    repo.git(&["update-ref", "-d", "refs/remotes/origin/tmp"]);
    // Settings Git cannot map to a ref (no remote `nowhere`): no upstream, but shown.
    repo.git(&["config", "branch.old.remote", "nowhere"]);
    repo.git(&["config", "branch.old.merge", "refs/heads/x"]);
    let others = config_except(&repo, &["old", "tracked"]);
    let branches = list(&repo.path).unwrap();
    let tracked = local(&branches.local, "tracked");
    assert!(tracked.upstream.as_ref().unwrap().gone);
    let old = local(&branches.local, "old");
    assert!(old.upstream.is_none());
    assert_eq!(old.config.remote.as_deref(), Some("nowhere"));
    for branch in [tracked, old] {
        set_upstream(
            &repo.path,
            &branch.refname,
            &one,
            &branch.config,
            branch.upstream.as_ref().map(|shown| shown.refname.as_str()),
            None,
            &branches.token,
        )
        .unwrap();
    }
    assert_eq!(config_except(&repo, &[]), others);
}

#[test]
fn reports_gits_refusal_to_set_an_upstream_with_nothing_changed() {
    let repo = with_remote();
    let one = id(&repo, "old");
    // A remote-tracking ref of no configured remote.
    repo.git(&["update-ref", "refs/remotes/stale/x", &one]);
    let token = token(&repo);
    let none = UpstreamConfig::default();
    let set = |target: &str| {
        set_upstream(
            &repo.path,
            "refs/heads/old",
            &one,
            &none,
            None,
            Some((target, &one)),
            &token,
        )
    };
    let error = refused(&repo, || set("refs/remotes/stale/x"));
    assert!(
        error.contains("Could not change the upstream of 'old'")
            && error.contains("Nothing was changed"),
        "{error}"
    );
    lock_config(&repo);
    let error = refused(&repo, || set("refs/remotes/origin/main"));
    unlock_config(&repo);
    assert!(
        error.contains("Could not change the upstream of 'old'")
            && error.contains("Nothing was changed"),
        "{error}"
    );
}

#[test]
fn reports_an_upstream_change_whose_outcome_was_lost() {
    let repo = with_remote();
    let one = id(&repo, "old");
    let error = with_fault("upstream-output", false, || {
        set_upstream(
            &repo.path,
            "refs/heads/old",
            &one,
            &UpstreamConfig::default(),
            None,
            Some(("refs/remotes/origin/main", &one)),
            &token(&repo),
        )
    })
    .unwrap()
    .unwrap_err();
    assert!(
        error.contains("was set to 'origin/main', but Git reported an error afterwards"),
        "{error}"
    );
    assert_eq!(
        setting(&repo, "branch.old.remote").as_deref(),
        Some("origin")
    );
}

#[test]
fn reports_a_partly_changed_upstream() {
    // Git writes the remote, then the merge setting: a failure in between leaves only the first.
    let repo = with_remote();
    let before = read(&repo.path).unwrap();
    let old = local(&before.branches.local, "old");
    repo.git(&["config", "branch.old.remote", "origin"]);
    let now = read(&repo.path).unwrap();
    let error = upstream_changed(
        &before,
        &now,
        old,
        Some("refs/remotes/origin/main"),
        Some("injected".to_owned()),
    )
    .unwrap_err();
    assert!(
        error.contains("only partly changed (injected)")
            && error.contains("branch.old.remote is 'origin'")
            && error.contains("branch.old.merge is not set"),
        "{error}"
    );
}

// GM-88 validation fixes: every `branch.<name>.*` key, not only remote and merge.

/// The repository's own `branch.<name>.*` lines (`key value`), empty when there are none.
fn local_section(repo: &TempRepo, name: &str) -> String {
    let pattern = format!(r"^branch\.{}\.", name.replace('.', r"\."));
    let output = repo.run(&["config", "--local", "--get-regexp", &pattern]);
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

#[test]
fn refuses_renaming_onto_existing_settings_of_any_key() {
    for (key, value) in [
        ("rebase", "true"),
        ("pushRemote", "origin"),
        ("description", "notes of an earlier branch"),
    ] {
        let repo = two_commits();
        repo.git(&["branch", "side"]);
        repo.git(&["config", "branch.side.rebase", "false"]);
        repo.git(&["config", &format!("branch.new-side.{key}"), value]);
        let side = id(&repo, "side");
        let token = token(&repo);
        let logs_before = logs(&repo);
        // Refused before any change: HEAD, refs, config bytes, index, files (`refused`) and reflogs.
        let error = refused(&repo, || {
            rename(&repo.path, "refs/heads/side", &side, "new-side", &token)
        });
        assert!(
            error.contains(&format!(
                "branch.new-side.{} (local config)",
                key.to_lowercase()
            )) && error.contains("git config --remove-section branch.new-side")
                && error.contains("Nothing was changed"),
            "{key}: {error}"
        );
        assert_eq!(logs(&repo), logs_before, "{key}");
        // Once they are removed as told, the rename moves side's own settings only.
        repo.git(&["config", "--remove-section", "branch.new-side"]);
        rename(&repo.path, "refs/heads/side", &side, "new-side", &token).unwrap();
        assert_eq!(
            local_section(&repo, "new-side"),
            "branch.new-side.rebase false",
            "{key}"
        );
        assert_eq!(local_section(&repo, "side"), "", "{key}");
    }
}

#[test]
fn renames_a_branch_with_every_setting_of_its_section() {
    let repo = with_remote();
    repo.git(&["branch", "--set-upstream-to=origin/main", "old"]);
    for (key, value) in [
        ("rebase", "merges"),
        ("pushRemote", "origin"),
        ("description", "release notes"),
    ] {
        repo.git(&["config", &format!("branch.old.{key}"), value]);
    }
    let section = local_section(&repo, "old");
    assert_eq!(section.lines().count(), 5);
    let others = config_except(&repo, &["old"]);
    let old = id(&repo, "old");
    rename(&repo.path, "refs/heads/old", &old, "renamed", &token(&repo)).unwrap();
    assert_eq!(
        local_section(&repo, "renamed"),
        section.replace("branch.old.", "branch.renamed.")
    );
    assert_eq!(local_section(&repo, "old"), "");
    assert_eq!(config_except(&repo, &["renamed"]), others);
}

#[test]
fn reports_settings_left_after_deleting_a_branch_with_only_rebase() {
    let repo = two_commits();
    repo.git(&["branch", "side2"]); // on main: merged
    repo.git(&["config", "branch.side2.rebase", "true"]);
    repo.write("f.txt", "unsaved\n");
    let side2 = id(&repo, "side2");
    let token = token(&repo);
    let (before, mut logs_before) = (everything(&repo), logs(&repo));
    lock_config(&repo);
    let error = delete(&repo.path, "refs/heads/side2", &side2, &token).unwrap_err();
    unlock_config(&repo);
    assert!(
        error.contains(&format!(
            "Deleted 'side2' (it was on {side2}), but its settings remain in the repository config \
             (branch.side2.rebase (local config))"
        )) && error.contains("git config --remove-section branch.side2")
            && !error.contains("Nothing was changed"),
        "{error}"
    );
    // Only the ref and its reflog went; HEAD, index, files and the config bytes are as before.
    let after = everything(&repo);
    assert_eq!(
        (&after.head, &after.config, &after.state),
        (&before.head, &before.config, &before.state)
    );
    let mut refs = sorted_lines(&before.refs);
    refs.retain(|line| !line.starts_with("refs/heads/side2 "));
    assert_eq!(sorted_lines(&after.refs), refs);
    logs_before.remove("refs/heads/side2").unwrap();
    assert_eq!(logs(&repo), logs_before);
    // The announced recovery.
    let others = config_except(&repo, &["side2"]);
    repo.git(&["config", "--remove-section", "branch.side2"]);
    assert_eq!(local_section(&repo, "side2"), "");
    assert_eq!(config_except(&repo, &[]), others);
}

#[test]
fn reads_settings_of_every_scope_and_leaves_other_files_alone() {
    let repo = two_commits();
    repo.git(&["config", "branch.x.rebase", "true"]);
    repo.git(&["config", "branch.a.b.description", "two\nlines"]);
    repo.git(&["config", "branch.autoSetupMerge", "always"]); // no branch name
    let mut config = fs::read_to_string(repo.path.join(".git/config")).unwrap();
    config.push_str("[branch \"bare\"]\n\tflag\n");
    fs::write(repo.path.join(".git/config"), config).unwrap();
    let dir = crate::test_dirs::TempDir::new("gm88-global");
    let global = dir.0.join("gitconfig");
    fs::write(&global, "[branch \"x\"]\n\tpushRemote = origin\n").unwrap();
    // The scopes GitMiro cannot set from a test without changing the whole process's environment.
    let output = crate::git_command()
        .arg("-C")
        .arg(&repo.path)
        .args(["config", "-z", "--show-scope", "--get-regexp", r"^branch\."])
        .env("GIT_CONFIG_GLOBAL", &global)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_PARAMETERS", "'branch.x.merge=refs/heads/x'")
        .output()
        .unwrap();
    assert!(output.status.success());
    let parsed = parse_branch_config(&output.stdout);
    let setting = |scope: &str, variable: &str, value: Option<&str>| Setting {
        scope: scope.to_owned(),
        variable: variable.to_owned(),
        value: value.map(str::to_owned),
    };
    assert_eq!(
        parsed["x"],
        [
            setting("global", "pushremote", Some("origin")),
            setting("local", "rebase", Some("true")),
            setting("command", "merge", Some("refs/heads/x")),
        ]
    );
    assert_eq!(
        parsed["a.b"],
        [setting("local", "description", Some("two\nlines"))]
    );
    assert_eq!(parsed["bare"], [setting("local", "flag", None)]);
    assert_eq!(parsed.len(), 3, "branch.autoSetupMerge names no branch");
    assert_eq!(
        upstream_config(&parsed["x"]),
        UpstreamConfig {
            remote: None,
            merge: Some("refs/heads/x".to_owned()),
        }
    );

    // After a delete: settings from another file are not the branch's, Git leaves them, so does GitMiro (success);
    // any left in the repository's own config is a partial delete.
    let before = read(&repo.path).unwrap();
    let old = local(&before.branches.local, "old");
    repo.git(&["update-ref", "-d", "refs/heads/old"]);
    let mut now = read(&repo.path).unwrap();
    now.config.insert(
        "old".to_owned(),
        vec![setting("global", "description", Some("kept"))],
    );
    deleted(&before, &now, old, None).unwrap();
    now.config
        .get_mut("old")
        .unwrap()
        .push(setting("local", "rebase", Some("true")));
    let error = deleted(&before, &now, old, None).unwrap_err();
    assert!(
        error.contains("(branch.old.rebase (local config))") && !error.contains("description"),
        "{error}"
    );
}
