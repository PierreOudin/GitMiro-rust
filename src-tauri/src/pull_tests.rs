//! GM-97: pull fast-forward only on throwaway repositories: a bare "remote" and two clones, `ours` (the repository
//! GitMiro pulls into) and `other` (another user who pushes). Local bare repositories and HTTP servers on 127.0.0.1
//! only; never the network, never a credential helper. A refusal before the fetch must change nothing at all
//! (`everything`); after the fetch, the branch, every other local ref, the config, the index, the working tree, the
//! status and the reflogs must be as before (`Local`); every run requires the mutation lock to be free afterwards.
use super::{Outcome, Pending, Phase, Preview, Progress, Report, Request, confirm, preview, pull};
use crate::branches::Head;
use crate::branches::tests::everything;
use crate::clone_tests::{git_without_credential_helpers, local_server};
use crate::conflict_blocks::tests::state;
use crate::fetch::{Context, Outcome as FetchOutcome};
use crate::regression_tests::{TempRepo, git_in};
use crate::test_dirs::TempDir;
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

const STALL: Duration = Duration::from_secs(60);
const SECRET: &str = "s3cr3t";

struct Fx {
    bare: PathBuf,
    ours: TempRepo,
    other: TempRepo,
    _dir: TempDir,
}

impl Fx {
    /// `ours` and `other` on `main` at one commit, `ours` tracking `origin/main`.
    fn new() -> Self {
        let dir = TempDir::new("gm97");
        let bare = dir.0.join("remote été.git");
        git_in(
            &dir.0,
            &[
                "init",
                "--quiet",
                "--bare",
                "-b",
                "main",
                bare.to_str().unwrap(),
            ],
        );
        let ours = TempRepo::new();
        ours.commit_file("f.txt", "1\n", "c1");
        ours.git(&["remote", "add", "origin", bare.to_str().unwrap()]);
        ours.git(&["push", "--quiet", "-u", "origin", "main"]);
        let other = TempRepo::new();
        other.git(&["remote", "add", "origin", bare.to_str().unwrap()]);
        other.git(&["fetch", "--quiet", "origin"]);
        other.git(&["reset", "--quiet", "--hard", "origin/main"]);
        Self {
            bare,
            ours,
            other,
            _dir: dir,
        }
    }

    /// A commit of `other` adding or changing `name`, pushed to `main`.
    fn push(&self, name: &str, contents: &str) -> String {
        self.other
            .commit_file(name, contents, &format!("add {name}"));
        self.other.git(&["push", "--quiet", "origin", "main"]);
        id(&self.other, "HEAD")
    }

    fn bare(&self, args: &[&str]) -> String {
        String::from_utf8(git_in(&self.bare, args).stdout)
            .unwrap()
            .trim()
            .to_owned()
    }
}

fn id(repo: &TempRepo, revision: &str) -> String {
    repo.text(&["rev-parse", revision])
}

/// What a pull must not change outside the fast-forward. Objects, `FETCH_HEAD` and remote-tracking refs are not in
/// it: a fetch adds to them.
#[derive(Debug, PartialEq)]
struct Local {
    head: String,
    refs: String,
    config: Vec<u8>,
    index: Vec<u8>,
    files: BTreeMap<String, Vec<u8>>,
    status: String,
    reflogs: Vec<Option<Vec<u8>>>,
    orig_head: Option<Vec<u8>>,
}

fn local(repo: &TempRepo) -> Local {
    let state = state(repo);
    let git = |name: &str| fs::read(repo.path.join(".git").join(name)).ok();
    Local {
        head: fs::read_to_string(repo.path.join(".git/HEAD")).unwrap(),
        refs: repo.text(&[
            "for-each-ref",
            "--format=%(refname) %(objectname)",
            "refs/heads",
            "refs/tags",
            "refs/stash",
        ]),
        config: fs::read(repo.path.join(".git/config")).unwrap(),
        index: state.index,
        files: state.files,
        status: state.status,
        reflogs: vec![git("logs/HEAD"), git("logs/refs/heads/main")],
        orig_head: git("ORIG_HEAD"),
    }
}

/// The current branch and its id as the page sends them (any branch name when HEAD is not on one).
fn shown_head(shown: &Preview) -> (String, String) {
    match &shown.head {
        Head::Attached { refname, id, .. } => (refname.clone(), id.clone()),
        Head::Detached { id } => ("refs/heads/main".to_owned(), id.clone()),
        Head::Unborn { refname, .. } => (refname.clone(), "0".repeat(40)),
    }
}

fn context<'a>(mutation: &'a Mutex<()>, cancel: &'a AtomicBool) -> Context<'a> {
    Context {
        git: git_without_credential_helpers,
        mutation,
        cancel,
        stall: STALL,
    }
}

/// Pulls as the page would after showing `shown`, with its own mutation lock, which must be free afterwards.
fn run(
    root: &Path,
    shown: &Preview,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(Progress),
) -> (Report, Option<Pending>) {
    let mutation = Mutex::new(());
    let (refname, expected_id) = shown_head(shown);
    let result = pull(
        root,
        &Request {
            branches_token: &shown.branches_token,
            remotes_token: &shown.remotes_token,
            refname: &refname,
            expected_id: &expected_id,
            upstream_id: shown.tracking_id.as_deref(),
        },
        "op-1",
        &context(&mutation, cancel),
        progress,
    );
    assert!(mutation.try_lock().is_ok(), "the mutation lock is released");
    result
}

fn pulled(root: &Path) -> (Report, Option<Pending>) {
    let shown = preview(root).unwrap();
    run(root, &shown, &AtomicBool::new(false), &mut |_| {})
}

fn confirmed(root: &Path, pending: Pending, upstream_id: &str) -> Report {
    let mutation = Mutex::new(());
    let cancel = AtomicBool::new(false);
    let report = confirm(
        root,
        pending,
        upstream_id,
        &context(&mutation, &cancel),
        &mut |_| {},
    );
    assert!(mutation.try_lock().is_ok(), "the mutation lock is released");
    report
}

fn message(report: &Report) -> &str {
    report.message.as_deref().unwrap_or_default()
}

fn write_hook(repo: &TempRepo, name: &str, script: &str) {
    let path = repo.path.join(".git/hooks").join(name);
    fs::write(&path, script).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    }
}

#[test]
fn fast_forwards_exactly_to_the_fetched_id_and_touches_nothing_else() {
    let fx = Fx::new();
    let old = id(&fx.ours, "HEAD");
    fx.ours.git(&["branch", "side"]);
    fx.ours.git(&["tag", "v1"]);
    fx.bare(&["tag", "remote-tag", "main"]);
    fx.ours.write("f.txt", "stashed\n");
    fx.ours.git(&["stash", "--quiet"]);
    fx.ours.write("mine.txt", "untracked, kept\n");
    fx.push("a.txt", "a\n");
    let new = fx.push("b.txt", "b\n");
    fx.ours.git(&["fetch", "--quiet", "--no-tags", "origin"]);
    let shown = preview(&fx.ours.path).unwrap();
    assert_eq!(
        (shown.blocked.as_deref(), shown.tracking_id.as_deref()),
        (None, Some(new.as_str()))
    );
    assert_eq!(
        (shown.ahead, shown.behind, shown.incoming_count),
        (Some(0), Some(2), Some(2))
    );
    assert_eq!(shown.incoming[0].id, new);
    assert_eq!(shown.incoming[0].subject, "add b.txt");
    assert_eq!(shown.untracked, 1);
    assert_eq!(shown.upstream.as_deref(), Some("refs/remotes/origin/main"));
    assert_eq!(shown.merge.as_deref(), Some("refs/heads/main"));
    let before = local(&fx.ours);
    let mut phases = Vec::new();

    let (report, pending) = run(
        &fx.ours.path,
        &shown,
        &AtomicBool::new(false),
        &mut |event| {
            phases.push((event.phase, event.cancellable));
        },
    );

    assert_eq!(report.outcome, Outcome::FastForwarded, "{report:?}");
    assert!(pending.is_none());
    assert_eq!(
        phases,
        [
            (Phase::Fetching, true),
            (Phase::Verifying, true),
            (Phase::FastForwarding, false)
        ]
    );
    assert_eq!(
        (report.old_id.as_str(), report.new_id.as_deref()),
        (old.as_str(), Some(new.as_str()))
    );
    assert_eq!(report.fetched_id.as_deref(), Some(new.as_str()));
    assert_eq!(report.tracking_before.as_deref(), Some(new.as_str()));
    assert_eq!(report.orig_head.as_deref(), Some(old.as_str()));
    assert_eq!(report.incoming_count, Some(2));
    assert_eq!(report.clean, Some(true));
    assert_eq!(
        report.fetch.as_ref().unwrap().outcome,
        FetchOutcome::Fetched
    );
    let changes = report.ref_changes.as_ref().unwrap();
    assert_eq!(changes.len(), 1, "only the branch moved: {changes:?}");
    assert_eq!(changes[0].refname, "refs/heads/main");
    assert_eq!(id(&fx.ours, "HEAD"), new);
    assert_eq!(
        fs::read_to_string(fx.ours.path.join("b.txt")).unwrap(),
        "b\n"
    );
    let after = local(&fx.ours);
    assert_eq!(
        (after.index == before.index, after.status.as_str()),
        (false, "? mine.txt")
    );
    assert_eq!(after.files["mine.txt"], b"untracked, kept\n");
    assert_eq!(
        after.refs.replace(&new, &old),
        before.refs,
        "only main moved"
    );
    assert!(
        fx.ours
            .text(&["reflog", "-1", "--format=%gs", "main"])
            .ends_with(": Fast-forward"),
        "a fast-forward reflog entry"
    );
    assert_eq!(
        fx.ours.text(&["stash", "list"]).lines().count(),
        1,
        "the stash kept"
    );
    assert!(
        fx.ours.text(&["tag"]).lines().eq(["v1"]),
        "no remote tag fetched"
    );
    assert_eq!(after.config, before.config);
}

#[test]
fn reports_up_to_date_and_ahead_without_running_git_merge() {
    let fx = Fx::new();
    let before = local(&fx.ours);
    let (report, _) = pulled(&fx.ours.path);
    assert_eq!(report.outcome, Outcome::UpToDate, "{report:?}");
    assert_eq!(local(&fx.ours), before, "no ORIG_HEAD, no reflog entry");
    assert_eq!((report.head, report.orig_head), (None, None));

    fx.ours.commit_file("mine.txt", "local\n", "local");
    let before = local(&fx.ours);
    let (report, _) = pulled(&fx.ours.path);
    assert_eq!(report.outcome, Outcome::Ahead, "{report:?}");
    assert_eq!((report.ahead, report.behind), (Some(1), Some(0)));
    assert!(message(&report).contains("GitMiro did not change"));
    assert_eq!(local(&fx.ours), before);
}

#[test]
fn refuses_diverged_histories_but_reports_the_fetch() {
    let fx = Fx::new();
    fx.ours.commit_file("mine.txt", "local\n", "local");
    let theirs = fx.push("theirs.txt", "remote\n");
    let before = local(&fx.ours);
    let (report, pending) = pulled(&fx.ours.path);
    assert_eq!(report.outcome, Outcome::Diverged, "{report:?}");
    assert!(pending.is_none());
    assert_eq!((report.ahead, report.behind), (Some(1), Some(1)));
    assert!(message(&report).contains("merge or rebase"));
    assert_eq!(local(&fx.ours), before);
    // The fetch moved the remote-tracking ref, and says so.
    assert_eq!(id(&fx.ours, "origin/main"), theirs);
    assert_eq!(report.fetch.unwrap().changes.unwrap().len(), 1);
}

/// Separate from the diverged case (GM-105), so that a failure there does not hide this one.
#[test]
fn refuses_unrelated_histories() {
    let fx = Fx::new();
    let tree = format!("{}^{{tree}}", fx.bare(&["rev-parse", "main"]));
    let orphan = fx.bare(&[
        "-c",
        "user.name=t",
        "-c",
        "user.email=t@example.invalid",
        "commit-tree",
        "-m",
        "orphan",
        &tree,
    ]);
    fx.bare(&["update-ref", "refs/heads/main", &orphan]);
    let before = local(&fx.ours);
    let (report, _) = pulled(&fx.ours.path);
    assert_eq!(report.outcome, Outcome::Unrelated, "{report:?}");
    assert_eq!(local(&fx.ours), before);
}

/// Each setup makes `ours` a repository GitMiro must not pull: the preview says why, a pull is refused before Git
/// runs and changes nothing at all (no fetch, no object).
#[test]
fn refuses_before_the_fetch_what_it_cannot_pull_safely() {
    type Setup = fn(&Fx);
    let cases: [(&str, Setup, &str); 21] = [
        (
            "detached",
            |fx| drop(fx.ours.git(&["checkout", "--quiet", "--detach"])),
            "detached",
        ),
        (
            "unborn",
            |fx| drop(fx.ours.git(&["checkout", "--quiet", "--orphan", "new"])),
            "no commit yet",
        ),
        (
            "no upstream",
            |fx| drop(fx.ours.git(&["branch", "--unset-upstream"])),
            "has no upstream",
        ),
        (
            "local upstream",
            |fx| {
                fx.ours.git(&["branch", "side"]);
                fx.ours.git(&["branch", "--set-upstream-to=side"]);
            },
            "local branch",
        ),
        (
            "ambiguous merge",
            |fx| {
                drop(
                    fx.ours
                        .git(&["config", "--add", "branch.main.merge", "refs/heads/other"]),
                )
            },
            "ambiguous",
        ),
        (
            "unknown remote",
            |fx| drop(fx.ours.git(&["config", "branch.main.remote", "nowhere"])),
            "not a configured remote",
        ),
        (
            "merge not a branch",
            |fx| {
                drop(
                    fx.ours
                        .git(&["config", "branch.main.merge", "refs/heads/*"]),
                )
            },
            "not a remote branch",
        ),
        (
            "negative refspec",
            |fx| {
                drop(
                    fx.ours
                        .git(&["config", "--add", "remote.origin.fetch", "^refs/heads/main"]),
                )
            },
            "do not fetch",
        ),
        (
            "two destinations",
            |fx| {
                fx.ours.git(&[
                    "config",
                    "--add",
                    "remote.origin.fetch",
                    "+refs/heads/main:refs/remotes/origin/copy",
                ]);
            },
            "several refs",
        ),
        (
            "refspec into refs/heads",
            |fx| {
                drop(fx.ours.git(&[
                    "config",
                    "--add",
                    "remote.origin.fetch",
                    "+refs/heads/*:refs/heads/*",
                ]))
            },
            "may write outside",
        ),
        (
            "remote helper URL",
            |fx| {
                drop(
                    fx.ours
                        .git(&["remote", "set-url", "origin", "ext::sh -c touch% /tmp/x"]),
                )
            },
            "remote helper",
        ),
        (
            "rewritten URL",
            |fx| {
                let url = fx.ours.text(&["remote", "get-url", "origin"]);
                fx.ours.git(&["config", "url.ext::sh -c x.insteadOf", &url]);
            },
            "remote helper",
        ),
        (
            "staged change",
            |fx| {
                fx.ours.write("f.txt", "staged\n");
                fx.ours.git(&["add", "f.txt"]);
            },
            "tracked files",
        ),
        (
            "unstaged change",
            |fx| fx.ours.write("f.txt", "edited\n"),
            "tracked files",
        ),
        (
            "merge in progress",
            |fx| {
                fs::write(
                    fx.ours.path.join(".git/MERGE_HEAD"),
                    id(&fx.ours, "HEAD") + "\n",
                )
                .unwrap()
            },
            "merge is in progress",
        ),
        (
            "cherry-pick in progress",
            |fx| {
                fs::write(
                    fx.ours.path.join(".git/CHERRY_PICK_HEAD"),
                    id(&fx.ours, "HEAD") + "\n",
                )
                .unwrap()
            },
            "cherry-pick is in progress",
        ),
        (
            "rebase stopped",
            |fx| {
                assert!(
                    !fx.ours
                        .run(&["rebase", "--root", "--exec", "exit 1"])
                        .status
                        .success()
                )
            },
            "rebase",
        ),
        (
            "unresolved conflict",
            |fx| {
                fx.ours.git(&["checkout", "--quiet", "-b", "side"]);
                fx.ours.commit_file("f.txt", "side\n", "side");
                fx.ours.git(&["checkout", "--quiet", "main"]);
                fx.ours.commit_file("f.txt", "main\n", "main");
                assert!(!fx.ours.run(&["merge", "side"]).status.success());
                for marker in ["MERGE_HEAD", "MERGE_MSG", "MERGE_MODE"] {
                    let _ = fs::remove_file(fx.ours.path.join(".git").join(marker));
                }
            },
            "unresolved conflicts",
        ),
        (
            "checked out twice",
            |fx| {
                let path = fx._dir.0.join("twice");
                fx.ours.git(&[
                    "worktree",
                    "add",
                    "--quiet",
                    "--force",
                    path.to_str().unwrap(),
                    "main",
                ]);
            },
            "another worktree",
        ),
        (
            "assume-unchanged",
            |fx| {
                drop(
                    fx.ours
                        .git(&["update-index", "--assume-unchanged", "f.txt"]),
                )
            },
            "assume-unchanged",
        ),
        (
            "sparse checkout",
            |fx| drop(fx.ours.git(&["config", "core.sparseCheckout", "true"])),
            "sparse checkout",
        ),
    ];
    for (label, setup, reason) in cases {
        let fx = Fx::new();
        fx.push("incoming.txt", "remote\n");
        setup(&fx);
        let shown = preview(&fx.ours.path).unwrap();
        let blocked = shown.blocked.clone().unwrap_or_default();
        assert!(blocked.contains(reason), "{label}: preview {blocked:?}");
        let before = everything(&fx.ours);
        let (report, pending) = run(&fx.ours.path, &shown, &AtomicBool::new(false), &mut |_| {});
        assert_eq!(report.outcome, Outcome::Refused, "{label}: {report:?}");
        assert!(pending.is_none() && report.fetch.is_none(), "{label}");
        assert!(message(&report).contains(reason), "{label}: {report:?}");
        assert!(message(&report).contains("Nothing was changed"), "{label}");
        assert_eq!(everything(&fx.ours), before, "{label}: nothing changed");
    }
}

#[test]
fn refuses_a_page_whose_tokens_or_upstream_changed_since_shown() {
    let fx = Fx::new();
    fx.push("incoming.txt", "remote\n");
    let shown = preview(&fx.ours.path).unwrap();
    // The upstream setting changed: the remotes token covers `branch.*`.
    fx.ours.git(&["branch", "side"]);
    fx.ours
        .git(&["config", "branch.main.merge", "refs/heads/side"]);
    let before = everything(&fx.ours);
    let (report, _) = run(&fx.ours.path, &shown, &AtomicBool::new(false), &mut |_| {});
    assert_eq!(report.outcome, Outcome::Refused);
    assert!(message(&report).contains("remotes changed"), "{report:?}");
    assert_eq!(everything(&fx.ours), before);

    // The branch moved.
    let fx = Fx::new();
    let shown = preview(&fx.ours.path).unwrap();
    fx.ours.commit_file("mine.txt", "local\n", "local");
    let before = everything(&fx.ours);
    let (report, _) = run(&fx.ours.path, &shown, &AtomicBool::new(false), &mut |_| {});
    assert_eq!(report.outcome, Outcome::Refused);
    assert!(
        message(&report).contains("changed since the branches were shown"),
        "{report:?}"
    );
    assert_eq!(everything(&fx.ours), before);
}

#[test]
fn refuses_an_upstream_deleted_on_the_remote_even_with_its_tracking_ref_left() {
    let fx = Fx::new();
    fx.bare(&["branch", "keep", "main"]);
    fx.ours.git(&["fetch", "--quiet", "origin"]);
    let kept = id(&fx.ours, "origin/main");
    fx.bare(&["update-ref", "-d", "refs/heads/main"]);
    fx.bare(&["update-ref", "refs/heads/keep", &fx.push_free_commit()]);
    let shown = preview(&fx.ours.path).unwrap();
    assert_eq!(shown.blocked, None, "the local refs cannot tell");
    let before = local(&fx.ours);
    let tracking = fx.ours.text(&["for-each-ref", "refs/remotes"]);

    let (report, _) = run(&fx.ours.path, &shown, &AtomicBool::new(false), &mut |_| {});

    assert_eq!(report.outcome, Outcome::UpstreamGone, "{report:?}");
    assert!(message(&report).contains("no longer exists"), "{report:?}");
    assert_eq!(report.fetch.as_ref().unwrap().outcome, FetchOutcome::Failed);
    assert_eq!(
        fx.ours.text(&["for-each-ref", "refs/remotes"]),
        tracking,
        "nothing fetched, not even the other branch; the stale ref is kept, not used"
    );
    assert_eq!(id(&fx.ours, "origin/main"), kept);
    assert_eq!(local(&fx.ours), before);
}

impl Fx {
    /// A commit made in the bare repository itself, on top of `main`'s tree, without a branch.
    fn push_free_commit(&self) -> String {
        let tree = format!("{}^{{tree}}", self.bare(&["rev-parse", "keep"]));
        let parent = self.bare(&["rev-parse", "keep"]);
        self.bare(&[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@example.invalid",
            "commit-tree",
            "-p",
            &parent,
            "-m",
            "free",
            &tree,
        ])
    }
}

#[test]
fn keeps_untracked_and_ignored_files_git_would_overwrite() {
    for ignored in [false, true] {
        let fx = Fx::new();
        fx.push("new.txt", "theirs\n");
        fx.ours.git(&["fetch", "--quiet", "origin"]);
        if ignored {
            fs::write(fx.ours.path.join(".git/info/exclude"), "new.txt\n").unwrap();
        }
        fx.ours.write("new.txt", "mine\n");
        let old = id(&fx.ours, "HEAD");
        let before = local(&fx.ours);
        let (report, _) = pulled(&fx.ours.path);
        assert_eq!(
            report.outcome,
            Outcome::Refused,
            "ignored={ignored}: {report:?}"
        );
        assert!(
            message(&report).contains("would be overwritten"),
            "{report:?}"
        );
        assert!(message(&report).contains("GitMiro did not change"));
        // Git writes ORIG_HEAD before its overwrite check refuses (measured): reported, not hidden.
        assert_eq!(report.orig_head.as_deref(), Some(old.as_str()));
        assert!(message(&report).contains("ORIG_HEAD"), "{report:?}");
        let after = local(&fx.ours);
        assert_eq!(after.files["new.txt"], b"mine\n", "ignored={ignored}");
        assert_eq!(
            Local {
                orig_head: None,
                ..after
            },
            Local {
                orig_head: None,
                ..before
            }
        );
    }
}

#[test]
fn asks_for_a_new_confirmation_when_the_remote_moved_since_shown() {
    let fx = Fx::new();
    let old = id(&fx.ours, "HEAD");
    let shown = preview(&fx.ours.path).unwrap();
    assert_eq!(shown.tracking_id.as_deref(), Some(old.as_str()));
    let new = fx.push("a.txt", "a\n");
    let before = local(&fx.ours);

    let (report, pending) = run(&fx.ours.path, &shown, &AtomicBool::new(false), &mut |_| {});

    assert_eq!(report.outcome, Outcome::NeedsConfirmation, "{report:?}");
    assert_eq!(report.fetched_id.as_deref(), Some(new.as_str()));
    assert_eq!((report.incoming_count, report.incoming.len()), (Some(1), 1));
    assert_eq!(
        local(&fx.ours),
        before,
        "nothing merged before the new confirmation"
    );
    let pending = pending.expect("a confirmation to wait for");

    // The remote moves again: the confirmation goes to the id shown, without fetching.
    let newer = fx.push("b.txt", "b\n");
    let report = confirmed(&fx.ours.path, pending, &new);
    assert_eq!(report.outcome, Outcome::FastForwarded, "{report:?}");
    assert!(report.fetch.is_none(), "no second fetch");
    assert_eq!(id(&fx.ours, "HEAD"), new);
    assert_eq!(id(&fx.ours, "origin/main"), new, "not {newer}");
}

#[test]
fn refuses_a_confirmation_of_another_id_or_after_the_repository_changed() {
    type Change = fn(&Fx);
    let changes: [(&str, Change); 4] = [
        ("another id", |_| {}),
        ("staged", |fx| {
            fx.ours.write("f.txt", "staged\n");
            fx.ours.git(&["add", "f.txt"]);
        }),
        ("fetched again", |fx| {
            fx.push("b.txt", "b\n");
            fx.ours.git(&["fetch", "--quiet", "origin"]);
        }),
        ("upstream changed", |fx| {
            drop(
                fx.ours
                    .git(&["config", "branch.main.merge", "refs/heads/x"]),
            )
        }),
    ];
    for (label, change) in changes {
        let fx = Fx::new();
        let shown = preview(&fx.ours.path).unwrap();
        let new = fx.push("a.txt", "a\n");
        let (_, pending) = run(&fx.ours.path, &shown, &AtomicBool::new(false), &mut |_| {});
        change(&fx);
        let head = id(&fx.ours, "HEAD");
        let index = state(&fx.ours).index;
        let confirmed_id = if label == "another id" {
            head.clone()
        } else {
            new
        };
        let report = confirmed(&fx.ours.path, pending.unwrap(), &confirmed_id);
        assert_eq!(report.outcome, Outcome::Refused, "{label}: {report:?}");
        assert!(
            message(&report).contains("GitMiro did not change"),
            "{label}: {report:?}"
        );
        assert_eq!(
            (id(&fx.ours, "HEAD"), state(&fx.ours).index),
            (head, index),
            "{label}"
        );
    }
}

#[test]
fn overrides_pull_and_merge_settings_that_would_widen_the_fast_forward() {
    let fx = Fx::new();
    for (key, value) in [
        ("pull.rebase", "true"),
        ("pull.ff", "false"),
        ("pull.autostash", "true"),
        ("rebase.autostash", "true"),
        ("merge.ff", "false"),
        ("merge.autostash", "true"),
        ("branch.main.rebase", "true"),
        ("branch.main.mergeOptions", "--no-ff --squash --no-commit"),
        ("submodule.recurse", "true"),
    ] {
        fx.ours.git(&["config", key, value]);
    }
    let new = fx.push("a.txt", "a\n");
    fx.ours.git(&["fetch", "--quiet", "origin"]);
    fx.ours.write("mine.txt", "untracked\n");
    let (report, _) = pulled(&fx.ours.path);
    assert_eq!(report.outcome, Outcome::FastForwarded, "{report:?}");
    assert_eq!(id(&fx.ours, "HEAD"), new, "no merge commit, no squash");
    assert_eq!(report.clean, Some(true), "nothing staged");
    assert!(fx.ours.text(&["stash", "list"]).is_empty(), "no stash");
}

#[test]
fn honours_the_signature_policy_and_reports_git_refusing() {
    for (key, value) in [
        ("merge.verifySignatures", "true"),
        ("branch.main.mergeOptions", "--verify-signatures"),
    ] {
        let fx = Fx::new();
        fx.ours.git(&["config", key, value]);
        fx.push("a.txt", "a\n");
        fx.ours.git(&["fetch", "--quiet", "origin"]);
        let before = local(&fx.ours);
        let (report, _) = pulled(&fx.ours.path);
        assert_eq!(report.outcome, Outcome::Refused, "{key}: {report:?}");
        assert!(
            message(&report).contains("GPG signature"),
            "{key}: {report:?}"
        );
        assert_eq!(local(&fx.ours), before, "{key}");
    }
}

#[test]
fn never_updates_submodules_even_when_configured_to() {
    let sub = TempRepo::new();
    sub.commit_file("s.txt", "1\n", "s1");
    let first = id(&sub, "HEAD");
    sub.commit_file("s.txt", "2\n", "s2");
    let second = id(&sub, "HEAD");
    let fx = Fx::new();
    let url = sub.path.to_str().unwrap();
    fx.ours.git(&[
        "-c",
        "protocol.file.allow=always",
        "submodule",
        "--quiet",
        "add",
        url,
        "sm",
    ]);
    git_in(&fx.ours.path.join("sm"), &["checkout", "--quiet", &first]);
    fx.ours.git(&["add", "sm"]);
    fx.ours.git(&["commit", "--quiet", "-m", "add sm"]);
    fx.ours.git(&["push", "--quiet", "origin", "main"]);
    fx.other
        .git(&["pull", "--quiet", "--ff-only", "origin", "main"]);
    fx.other.git(&[
        "update-index",
        "--cacheinfo",
        &format!("160000,{second},sm"),
    ]);
    fx.other.git(&["commit", "--quiet", "-m", "bump sm"]);
    fx.other.git(&["push", "--quiet", "origin", "main"]);
    fx.ours.git(&["config", "submodule.recurse", "true"]);
    fx.ours.git(&["fetch", "--quiet", "origin"]);
    let (report, _) = pulled(&fx.ours.path);
    assert_eq!(report.outcome, Outcome::FastForwarded, "{report:?}");
    assert_eq!(id(&fx.ours, "HEAD"), id(&fx.other, "HEAD"));
    assert_eq!(
        git_in(&fx.ours.path.join("sm"), &["rev-parse", "HEAD"]).stdout,
        format!("{first}\n").into_bytes(),
        "the submodule's working tree is never touched"
    );
    assert_eq!(report.clean, Some(false), "the submodule shows as changed");
}

#[test]
fn keeps_configured_prune_off_and_other_branches_and_tags_untouched() {
    let fx = Fx::new();
    fx.bare(&["branch", "gone", "main"]);
    fx.ours.git(&["fetch", "--quiet", "--no-prune", "origin"]);
    fx.bare(&["branch", "-D", "gone"]);
    fx.bare(&["tag", "t1", "main"]);
    fx.ours.git(&["config", "fetch.prune", "true"]);
    fx.ours.git(&["config", "remote.origin.prune", "true"]);
    fx.ours.git(&["config", "remote.origin.tagOpt", "--tags"]);
    let new = fx.push("a.txt", "a\n");
    fx.ours
        .git(&["fetch", "--quiet", "--no-prune", "--no-tags", "origin"]);
    let (report, _) = pulled(&fx.ours.path);
    assert_eq!(report.outcome, Outcome::FastForwarded, "{report:?}");
    assert_eq!(id(&fx.ours, "HEAD"), new);
    assert!(
        fx.ours
            .text(&["for-each-ref", "refs/remotes/origin/gone"])
            .contains("gone")
    );
    assert!(fx.ours.text(&["tag"]).is_empty());
}

#[test]
fn pulls_the_branch_of_a_linked_worktree() {
    let fx = Fx::new();
    fx.ours.git(&["push", "--quiet", "origin", "main:feature"]);
    fx.ours.git(&["fetch", "--quiet", "origin"]);
    let path = fx._dir.0.join("linked");
    fx.ours.git(&[
        "worktree",
        "add",
        "--quiet",
        "-b",
        "feature",
        path.to_str().unwrap(),
        "origin/feature",
    ]);
    fx.other.git(&["fetch", "--quiet", "origin"]);
    fx.other
        .git(&["checkout", "--quiet", "-b", "feature", "origin/feature"]);
    fx.other.commit_file("w.txt", "w\n", "w");
    fx.other.git(&["push", "--quiet", "origin", "feature"]);
    let new = id(&fx.other, "HEAD");
    fx.ours.git(&["fetch", "--quiet", "origin"]);
    let main = id(&fx.ours, "main");
    let (report, _) = pulled(&path);
    assert_eq!(report.outcome, Outcome::FastForwarded, "{report:?}");
    let head = String::from_utf8(git_in(&path, &["rev-parse", "HEAD"]).stdout).unwrap();
    assert_eq!(
        (head.trim(), id(&fx.ours, "main")),
        (new.as_str(), main),
        "main kept"
    );
}

#[test]
fn pulls_through_a_custom_single_refspec() {
    let fx = Fx::new();
    fx.ours.git(&[
        "config",
        "remote.origin.fetch",
        "+refs/heads/main:refs/remotes/origin/main",
    ]);
    let new = fx.push("a.txt", "a\n");
    fx.ours.git(&["fetch", "--quiet", "origin"]);
    let (report, _) = pulled(&fx.ours.path);
    assert_eq!(report.outcome, Outcome::FastForwarded, "{report:?}");
    assert_eq!(id(&fx.ours, "HEAD"), new);
}

#[test]
fn runs_hooks_and_reports_what_git_reached() {
    // post-merge cannot change the outcome.
    let fx = Fx::new();
    let new = fx.push("a.txt", "a\n");
    fx.ours.git(&["fetch", "--quiet", "origin"]);
    write_hook(
        &fx.ours,
        "post-merge",
        "#!/bin/sh\necho ran > .git/post-merge-ran\nexit 3\n",
    );
    let (report, _) = pulled(&fx.ours.path);
    assert_eq!(report.outcome, Outcome::FastForwarded, "{report:?}");
    assert_eq!(id(&fx.ours, "HEAD"), new);
    assert!(fx.ours.path.join(".git/post-merge-ran").exists());

    // reference-transaction can abort the ref update: whatever Git left is reported, never a rollback.
    let fx = Fx::new();
    let old = id(&fx.ours, "HEAD");
    fx.push("a.txt", "a\n");
    fx.ours.git(&["fetch", "--quiet", "origin"]);
    let shown = preview(&fx.ours.path).unwrap();
    // Installed once the fetch is done: the fetch's own ref updates run the hook too.
    let (report, _) = run(
        &fx.ours.path,
        &shown,
        &AtomicBool::new(false),
        &mut |event| {
            if event.phase == Phase::FastForwarding {
                write_hook(
                    &fx.ours,
                    "reference-transaction",
                    "#!/bin/sh\n[ \"$1\" = prepared ] && exit 1\nexit 0\n",
                );
            }
        },
    );
    assert!(
        matches!(report.outcome, Outcome::Refused | Outcome::MergeFailed),
        "{report:?}"
    );
    let hook_message = message(&report);
    assert!(
        hook_message.contains("aborted") && hook_message.contains("hook"),
        "{report:?}"
    );
    assert_eq!(id(&fx.ours, "HEAD"), old);
    assert_eq!(report.new_id.as_deref(), Some(old.as_str()));
    if report.outcome == Outcome::MergeFailed {
        assert!(message(&report).contains("nothing was rolled back"));
    }
}

#[test]
fn cancels_only_before_the_fast_forward_starts() {
    // Before the fetch.
    let fx = Fx::new();
    fx.push("a.txt", "a\n");
    fx.ours.git(&["fetch", "--quiet", "origin"]);
    let shown = preview(&fx.ours.path).unwrap();
    let before = everything(&fx.ours);
    let (report, _) = run(&fx.ours.path, &shown, &AtomicBool::new(true), &mut |_| {});
    assert_eq!(
        (report.outcome, report.fetch.is_none()),
        (Outcome::FetchCancelled, true)
    );
    assert_eq!(everything(&fx.ours), before);

    // After the fetch, before the fast-forward.
    let before = local(&fx.ours);
    let cancel = AtomicBool::new(false);
    let (report, _) = run(&fx.ours.path, &shown, &cancel, &mut |event| {
        if event.phase == Phase::Verifying {
            cancel.store(true, Ordering::Relaxed);
        }
    });
    assert_eq!(report.outcome, Outcome::Cancelled, "{report:?}");
    assert_eq!(local(&fx.ours), before);

    // Once the fast-forward runs: not applied, Git's real result reported.
    let new = id(&fx.ours, "origin/main");
    let cancel = AtomicBool::new(false);
    let (report, _) = run(&fx.ours.path, &shown, &cancel, &mut |event| {
        if event.phase == Phase::FastForwarding {
            assert!(!event.cancellable);
            cancel.store(true, Ordering::Relaxed);
        }
    });
    assert_eq!(report.outcome, Outcome::FastForwarded, "{report:?}");
    assert!(message(&report).contains("it was not applied"));
    assert_eq!(id(&fx.ours, "HEAD"), new);
}

#[test]
fn cancels_a_hanging_fetch_and_leaves_the_branch() {
    let fx = Fx::new();
    let port = local_server(None);
    fx.ours.git(&[
        "remote",
        "set-url",
        "origin",
        &format!("http://127.0.0.1:{port}/r.git"),
    ]);
    let shown = preview(&fx.ours.path).unwrap();
    assert_eq!(shown.blocked, None);
    let before = local(&fx.ours);
    let cancel = Arc::new(AtomicBool::new(false));
    let started = Instant::now();
    let (report, _) = run(&fx.ours.path, &shown, &cancel.clone(), &mut |event| {
        if event.phase == Phase::Fetching {
            let cancel = Arc::clone(&cancel);
            thread::spawn(move || {
                thread::sleep(Duration::from_millis(500));
                cancel.store(true, Ordering::Relaxed);
            });
        }
    });
    assert_eq!(report.outcome, Outcome::FetchCancelled, "{report:?}");
    assert_eq!(
        report.fetch.as_ref().unwrap().outcome,
        FetchOutcome::Cancelled
    );
    assert!(started.elapsed() < Duration::from_secs(20));
    assert_eq!(local(&fx.ours), before);
}

#[test]
fn reports_an_authentication_failure_without_any_secret() {
    let port = local_server(Some(
        "HTTP/1.1 401 Unauthorized\r\nWWW-Authenticate: Basic realm=\"GitMiro\"\r\n\
         Content-Length: 0\r\nConnection: close\r\n\r\n",
    ));
    let fx = Fx::new();
    let url = format!("http://user:{SECRET}-u@127.0.0.1:{port}/r.git?token={SECRET}-q");
    fx.ours.git(&["remote", "set-url", "origin", &url]);
    let shown = preview(&fx.ours.path).unwrap();
    let before = local(&fx.ours);
    let (report, _) = run(&fx.ours.path, &shown, &AtomicBool::new(false), &mut |_| {});
    assert_eq!(report.outcome, Outcome::FetchFailed, "{report:?}");
    assert!(
        message(&report).contains("Authentication failed"),
        "{report:?}"
    );
    let shown_text = format!("{shown:?} {report:?}");
    assert!(!shown_text.contains(SECRET), "{shown_text}");
    assert!(shown.url.unwrap().contains("***"));
    assert_eq!(local(&fx.ours), before);
}

#[test]
fn refuses_after_the_fetch_when_the_repository_changed_meanwhile() {
    type Change = fn(&Path);
    let changes: [(&str, Change, &str); 3] = [
        (
            "commit",
            |root| {
                fs::write(root.join("mine.txt"), "x\n").unwrap();
                git_in(root, &["add", "mine.txt"]);
                git_in(root, &["commit", "--quiet", "-m", "concurrent"]);
            },
            "changed since the branches were shown",
        ),
        (
            "upstream",
            |root| {
                drop(git_in(
                    root,
                    &["config", "branch.main.merge", "refs/heads/x"],
                ))
            },
            "upstream changed",
        ),
        (
            "remote URL",
            |root| {
                drop(git_in(
                    root,
                    &[
                        "remote",
                        "set-url",
                        "origin",
                        "https://example.invalid/r.git",
                    ],
                ))
            },
            "remote settings changed",
        ),
    ];
    for (label, change, reason) in changes {
        let fx = Fx::new();
        let new = fx.push("a.txt", "a\n");
        fx.ours.git(&["fetch", "--quiet", "origin"]);
        let shown = preview(&fx.ours.path).unwrap();
        fx.push("b.txt", "b\n");
        let root = fx.ours.path.clone();
        let (report, _) = run(
            &fx.ours.path,
            &shown,
            &AtomicBool::new(false),
            &mut |event| {
                if event.phase == Phase::Verifying {
                    change(&root);
                }
            },
        );
        assert_eq!(report.outcome, Outcome::Refused, "{label}: {report:?}");
        let text = message(&report);
        assert!(
            text.contains(reason) && text.starts_with("Fetched, but not"),
            "{label}: {text}"
        );
        assert!(
            !text.contains("Nothing was changed"),
            "{label}: the fetch did change refs"
        );
        assert_ne!(id(&fx.ours, "origin/main"), new, "{label}: fetched");
        assert_ne!(id(&fx.ours, "main"), id(&fx.ours, "origin/main"), "{label}");
    }
}

#[test]
fn blocks_index_and_branch_writers_only_while_a_pull_runs() {
    let state = crate::AppState::default();
    assert!(crate::no_pull_running(&state).is_ok());
    let fetch = state.0.fetches.start("fetch-1").unwrap();
    assert!(
        crate::no_pull_running(&state).is_ok(),
        "a fetch does not block them"
    );
    assert!(
        state.0.fetches.start_pull("pull-1").is_err(),
        "one network operation at a time"
    );
    drop(fetch);
    let pull = state.0.fetches.start_pull("pull-1").unwrap();
    assert!(
        crate::no_pull_running(&state)
            .err()
            .is_some_and(|error| error.contains("A pull is running"))
    );
    assert!(state.0.fetches.cancel("pull-1"), "cancel_fetch names it");
    drop(pull);
    assert!(
        crate::no_pull_running(&state).is_ok(),
        "released whatever the way it ended"
    );
}
