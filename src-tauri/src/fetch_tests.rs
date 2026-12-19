//! GM-93: fetch and prune on throwaway repositories, local bare repositories and HTTP servers on 127.0.0.1; never the
//! network, never a credential helper. Every fetch checks that HEAD, local branches, tags, the stash, the config, the
//! index, the working tree and the status are unchanged (`Kept`), and that the mutation lock is free afterwards.
use super::{
    Context, FetchProgress, FetchReport, Fetches, Outcome, RefChange, RemoteFetch, check_fetch_url,
    fetch,
};
use crate::clone_tests::{git_without_credential_helpers, local_server};
use crate::conflict_blocks::tests::state;
use crate::regression_tests::TempRepo;
use crate::remotes::list;
use crate::test_dirs::TempDir;
use std::{
    collections::BTreeMap,
    fs,
    net::TcpListener,
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

const SECRET: &str = "s3cr3t";
const STALL: Duration = Duration::from_secs(60);

/// A bare repository in a folder whose name has spaces and non-ASCII characters.
struct Upstream {
    bare: PathBuf,
    _dir: TempDir,
}

impl Upstream {
    /// `main`, `gone`, `keep`, `tmp/x` and the tag `up1`.
    fn new() -> Self {
        let work = TempRepo::new();
        work.commit_file("u.txt", "1\n", "u1");
        for branch in ["gone", "keep", "tmp/x"] {
            work.git(&["branch", branch]);
        }
        work.git(&["tag", "up1"]);
        let dir = TempDir::new("gm93");
        let bare = dir.0.join("up stream été.git");
        work.git(&[
            "clone",
            "--quiet",
            "--bare",
            "--",
            ".",
            bare.to_str().unwrap(),
        ]);
        Self { bare, _dir: dir }
    }

    fn url(&self) -> &str {
        self.bare.to_str().unwrap()
    }

    /// Runs Git in the bare repository.
    fn git(&self, args: &[&str]) {
        crate::regression_tests::git_in(&self.bare, args);
    }

    fn id(&self, revision: &str) -> String {
        let output = crate::regression_tests::git_in(&self.bare, &["rev-parse", revision]);
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    }

    /// A new commit on `branch` in the bare repository, on top of it (`forced`: on its parent's tree, unrelated).
    fn advance(&self, branch: &str, forced: bool) -> String {
        let parent = self.id(branch);
        let tree = format!("{branch}^{{tree}}");
        // A bare repository has no identity of its own on a machine without a global one.
        let mut args = vec![
            "-c",
            "user.name=GitMiro Test",
            "-c",
            "user.email=gitmiro-test@example.invalid",
            "commit-tree",
            "-m",
            "next",
            &tree,
        ];
        if !forced {
            args.extend(["-p", &parent]);
        }
        let output = crate::regression_tests::git_in(&self.bare, &args);
        let id = String::from_utf8(output.stdout).unwrap().trim().to_owned();
        self.git(&["update-ref", &format!("refs/heads/{branch}"), &id]);
        id
    }
}

/// `main`, `side`, two tags, a stash and local changes: staged, unstaged and untracked.
fn repo_with_work() -> TempRepo {
    let repo = TempRepo::new();
    repo.commit_file("f.txt", "one\n", "one");
    repo.git(&["branch", "side"]);
    repo.git(&["tag", "v1"]);
    repo.git(&["tag", "-a", "-m", "annotated", "v2"]);
    repo.write("f.txt", "stashed\n");
    repo.git(&["stash", "--quiet"]);
    repo.write("staged.txt", "staged\n");
    repo.git(&["add", "staged.txt"]);
    repo.write("f.txt", "edited\n");
    repo.write("untracked.txt", "untracked\n");
    repo
}

/// What a fetch must never change. Objects and FETCH_HEAD are not in it: a fetch adds to them.
#[derive(Debug, PartialEq)]
struct Kept {
    head: String,
    refs: String,
    config: Vec<u8>,
    index: Vec<u8>,
    files: BTreeMap<String, Vec<u8>>,
    status: String,
}

fn kept(repo: &TempRepo) -> Kept {
    let state = state(repo);
    Kept {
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
    }
}

fn remote_refs(repo: &TempRepo, name: &str) -> String {
    repo.text(&[
        "for-each-ref",
        "--format=%(refname) %(objectname)",
        &format!("refs/remotes/{name}/"),
    ])
}

fn token(repo: &TempRepo) -> String {
    list(&repo.path).unwrap().token
}

/// Runs a fetch with its own mutation lock and requires the lock to be free afterwards.
fn run(
    repo: &TempRepo,
    remote: Option<&str>,
    prune: bool,
    cancel: &AtomicBool,
    stall: Duration,
    progress: &mut dyn FnMut(FetchProgress),
) -> Result<FetchReport, String> {
    let mutation = Mutex::new(());
    let report = fetch(
        &repo.path,
        &token(repo),
        remote,
        prune,
        "op-1",
        &Context {
            git: git_without_credential_helpers,
            mutation: &mutation,
            cancel,
            stall,
        },
        progress,
    );
    assert!(mutation.try_lock().is_ok(), "the mutation lock is released");
    report
}

fn fetched(repo: &TempRepo, remote: Option<&str>, prune: bool) -> FetchReport {
    run(
        repo,
        remote,
        prune,
        &AtomicBool::new(false),
        STALL,
        &mut |_| {},
    )
    .unwrap_or_else(|error| panic!("{error}"))
}

fn one<'a>(report: &'a FetchReport, name: &str) -> &'a RemoteFetch {
    report
        .remotes
        .iter()
        .find(|remote| remote.remote == name)
        .unwrap_or_else(|| panic!("no result for {name}: {report:?}"))
}

fn change(refname: &str, old: Option<&str>, new: Option<&str>) -> RefChange {
    RefChange {
        refname: refname.to_owned(),
        old_id: old.map(str::to_owned),
        new_id: new.map(str::to_owned),
    }
}

fn outcomes(report: &FetchReport) -> Vec<(&str, Outcome)> {
    report
        .remotes
        .iter()
        .map(|remote| (remote.remote.as_str(), remote.outcome))
        .collect()
}

/// A local port nothing listens on.
fn closed_port() -> u16 {
    TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

#[test]
fn fetches_one_remote_and_reports_each_ref_change() {
    let up = Upstream::new();
    let other = Upstream::new();
    let repo = repo_with_work();
    repo.git(&["remote", "add", "origin", up.url()]);
    repo.git(&["remote", "add", "other", other.url()]);
    let before = kept(&repo);
    let mut events = Vec::new();

    let report = run(
        &repo,
        Some("origin"),
        false,
        &AtomicBool::new(false),
        STALL,
        &mut |event| events.push(event),
    )
    .unwrap();

    let main = up.id("main");
    let origin = one(&report, "origin");
    assert_eq!((origin.outcome, &origin.message), (Outcome::Fetched, &None));
    assert_eq!(
        origin.changes.as_deref().unwrap(),
        [
            change("refs/remotes/origin/gone", None, Some(&main)),
            change("refs/remotes/origin/keep", None, Some(&main)),
            change("refs/remotes/origin/main", None, Some(&main)),
            change("refs/remotes/origin/tmp/x", None, Some(&main)),
        ]
    );
    assert_eq!(origin.other_changes.as_deref(), Some(&[][..]));
    assert_eq!(report.remotes.len(), 1, "only the remote asked for");
    assert!(remote_refs(&repo, "other").is_empty());
    assert!((!report.prune) && report.operation_id == "op-1");
    let seen: Vec<_> = events
        .iter()
        .map(|event| {
            (
                event.operation_id.as_str(),
                event.remote.as_str(),
                event.index,
                event.total,
                event.outcome,
            )
        })
        .collect();
    assert_eq!(
        seen,
        [
            ("op-1", "origin", 1, 1, Outcome::Running),
            ("op-1", "origin", 1, 1, Outcome::Fetched)
        ]
    );
    assert_eq!(
        kept(&repo),
        before,
        "no local branch, tag, stash, index or file change"
    );

    // The upstream moves on: an update with both ids.
    let next = up.advance("main", false);
    let report = fetched(&repo, Some("origin"), false);
    assert_eq!(
        one(&report, "origin").changes.as_deref().unwrap(),
        [change("refs/remotes/origin/main", Some(&main), Some(&next))]
    );
    // Nothing new: nothing reported.
    let report = fetched(&repo, Some("origin"), false);
    assert_eq!(one(&report, "origin").changes.as_deref(), Some(&[][..]));
    assert_eq!(kept(&repo), before);
}

#[test]
fn fetches_every_remote_and_goes_on_after_a_failing_one() {
    let (a, b) = (Upstream::new(), Upstream::new());
    let repo = repo_with_work();
    let missing = a._dir.0.join("missing.git");
    repo.git(&["remote", "add", "a", a.url()]);
    repo.git(&[
        "remote",
        "add",
        "down",
        &format!("http://127.0.0.1:{}/r.git", closed_port()),
    ]);
    repo.git(&["remote", "add", "missing", missing.to_str().unwrap()]);
    repo.git(&["remote", "add", "b", b.url()]);
    let before = kept(&repo);
    let mut events = Vec::new();

    let report = run(
        &repo,
        None,
        false,
        &AtomicBool::new(false),
        STALL,
        &mut |event| events.push((event.remote, event.index, event.total, event.outcome)),
    )
    .unwrap();

    assert_eq!(
        outcomes(&report),
        [
            ("a", Outcome::Fetched),
            ("down", Outcome::Failed),
            ("missing", Outcome::Failed),
            ("b", Outcome::Fetched)
        ]
    );
    let down = one(&report, "down");
    assert!(
        down.message
            .as_deref()
            .unwrap()
            .contains("unable to access"),
        "{down:?}"
    );
    assert_eq!(
        down.changes.as_deref(),
        Some(&[][..]),
        "read again: nothing changed"
    );
    assert!(!remote_refs(&repo, "a").is_empty() && !remote_refs(&repo, "b").is_empty());
    assert_eq!(events.len(), 8);
    assert_eq!(events[2], ("down".to_owned(), 2, 4, Outcome::Running));
    assert_eq!(events[7], ("b".to_owned(), 4, 4, Outcome::Fetched));
    assert_eq!(kept(&repo), before);
}

#[test]
fn a_repository_without_remotes_has_nothing_to_fetch() {
    let repo = repo_with_work();
    let before = kept(&repo);
    assert!(fetched(&repo, None, true).remotes.is_empty());
    let error = run(
        &repo,
        Some("origin"),
        false,
        &AtomicBool::new(false),
        STALL,
        &mut |_| {},
    )
    .unwrap_err();
    assert!(
        error.contains("There is no remote named 'origin'"),
        "{error}"
    );
    assert_eq!(kept(&repo), before);
}

#[test]
fn refuses_remotes_changed_since_they_were_shown() {
    let (a, b) = (Upstream::new(), Upstream::new());
    let repo = repo_with_work();
    repo.git(&["remote", "add", "a", a.url()]);
    repo.git(&["remote", "add", "b", b.url()]);
    let shown = token(&repo);
    repo.git(&["config", "remote.a.url", b.url()]);
    let before = kept(&repo);
    let mutation = Mutex::new(());
    let context = Context {
        git: git_without_credential_helpers,
        mutation: &mutation,
        cancel: &AtomicBool::new(false),
        stall: STALL,
    };

    let error = fetch(&repo.path, &shown, None, false, "op", &context, &mut |_| {}).unwrap_err();
    assert!(
        error.starts_with("The remotes changed since they were shown"),
        "{error}"
    );
    assert!(remote_refs(&repo, "a").is_empty() && remote_refs(&repo, "b").is_empty());

    // Changed by another program once the first remote is fetched: the second is not fetched.
    let path = repo.path.clone();
    let report = fetch(
        &repo.path,
        &token(&repo),
        None,
        false,
        "op",
        &context,
        &mut |event| {
            if event.remote == "a" && event.outcome == Outcome::Fetched {
                crate::regression_tests::git_in(
                    &path,
                    &["config", "remote.b.url", "/elsewhere.git"],
                );
            }
        },
    )
    .unwrap();
    assert_eq!(
        outcomes(&report),
        [("a", Outcome::Fetched), ("b", Outcome::Refused)]
    );
    let b_result = one(&report, "b");
    assert!(
        b_result
            .message
            .as_deref()
            .unwrap()
            .contains("changed since they were shown")
    );
    assert_eq!(b_result.changes, None, "Git did not run for it");
    assert!(remote_refs(&repo, "b").is_empty());
    assert!(mutation.try_lock().is_ok());
    let mut config = before;
    config.config = fs::read(repo.path.join(".git/config")).unwrap();
    assert_eq!(kept(&repo), config);
}

#[test]
fn refuses_refspecs_and_remotes_that_write_outside_their_namespace() {
    let up = Upstream::new();
    let repo = repo_with_work();
    for (name, refspec) in [
        ("victim", "+refs/heads/main:refs/heads/side"),
        ("tags", "+refs/tags/*:refs/tags/*"),
        ("mirror", "+refs/*:refs/*"),
        ("sneaky", "+refs/heads/*:refs/remotes/origin/*"),
        ("origin", "+refs/heads/*:refs/remotes/origin/*"),
    ] {
        repo.git(&["config", &format!("remote.{name}.url"), up.url()]);
        repo.git(&["config", &format!("remote.{name}.fetch"), refspec]);
    }
    repo.git(&["config", "remote.mirror.mirror", "fetch"]);
    // Nested namespaces, and a name that is one folder with another on Windows and macOS.
    // Written with git config: recent Git refuses `git remote add` for them.
    for name in ["team", "team/a", "Origin"] {
        repo.git(&["config", &format!("remote.{name}.url"), up.url()]);
        repo.git(&[
            "config",
            &format!("remote.{name}.fetch"),
            &format!("+refs/heads/*:refs/remotes/{name}/*"),
        ]);
    }
    let before = kept(&repo);

    let report = fetched(&repo, None, true);

    for result in &report.remotes {
        assert_eq!(result.outcome, Outcome::Refused, "{result:?}");
        assert_eq!(result.changes, None);
        let message = result.message.as_deref().unwrap();
        assert!(
            message.starts_with(&format!("GitMiro does not fetch '{}'", result.remote)),
            "{message}"
        );
    }
    assert!(
        one(&report, "victim")
            .message
            .as_deref()
            .unwrap()
            .contains("may write outside")
    );
    assert!(
        one(&report, "team")
            .message
            .as_deref()
            .unwrap()
            .contains("overlap")
    );
    assert!(
        one(&report, "origin")
            .message
            .as_deref()
            .unwrap()
            .contains("'sneaky'")
    );
    assert!(repo.text(&["for-each-ref", "refs/remotes"]).is_empty());
    assert_eq!(
        kept(&repo),
        before,
        "side, tags and every local state unchanged"
    );
}

#[test]
fn honours_custom_negative_and_forced_refspecs_atomically() {
    let up = Upstream::new();
    let repo = repo_with_work();
    repo.git(&["remote", "add", "origin", up.url()]);
    repo.git(&[
        "config",
        "--add",
        "remote.origin.fetch",
        "^refs/heads/tmp/*",
    ]);
    // Not forced: a rewritten `keep` is refused.
    repo.git(&[
        "config",
        "--add",
        "remote.origin.fetch",
        "refs/heads/keep:refs/remotes/origin/pinned",
    ]);
    let before = kept(&repo);
    let main = up.id("main");

    let report = fetched(&repo, Some("origin"), false);
    let names: Vec<_> = one(&report, "origin")
        .changes
        .as_deref()
        .unwrap()
        .iter()
        .map(|change| change.refname.as_str())
        .collect();
    assert_eq!(
        names,
        [
            "refs/remotes/origin/gone",
            "refs/remotes/origin/keep",
            "refs/remotes/origin/main",
            "refs/remotes/origin/pinned"
        ],
        "tmp/x excluded by the negative refspec"
    );

    // A rewritten `main` (not a fast-forward): the `+` refspec allows it.
    let rewritten = up.advance("main", true);
    let report = fetched(&repo, Some("origin"), false);
    assert_eq!(
        one(&report, "origin").changes.as_deref().unwrap(),
        [change(
            "refs/remotes/origin/main",
            Some(&main),
            Some(&rewritten)
        )]
    );

    // A rewritten `keep`: `pinned` refuses it, so with --atomic nothing at all is written, not even the forced ones.
    up.advance("keep", true);
    up.advance("main", true);
    let report = fetched(&repo, Some("origin"), false);
    let origin = one(&report, "origin");
    assert_eq!(origin.outcome, Outcome::Failed, "{origin:?}");
    assert!(
        origin.message.as_deref().unwrap().contains("rejected"),
        "{origin:?}"
    );
    assert_eq!(origin.changes.as_deref(), Some(&[][..]));
    assert_eq!(kept(&repo), before);
}

/// GM-105: with the refspecs on the command line, Git 2.48 and 2.49 create, and with followRemoteHEAD=always move,
/// refs/remotes/<name>/HEAD. GitMiro runs every fetch with remote.<name>.followRemoteHEAD=never, whatever the config
/// and the remote name. The hook records the setting Git ran with, so the fix is checked on every Git version, not only
/// on those that would write the ref.
#[test]
fn never_creates_or_moves_the_remote_head_whatever_follow_remote_head_says() {
    let up = Upstream::new();
    let repo = repo_with_work();
    repo.git(&["remote", "add", "origin", up.url()]);
    // '.' and '=' in a remote name: `-c` would split the key at the '='.
    repo.git(&["config", "remote.x.y=z.url", up.url()]);
    repo.git(&[
        "config",
        "remote.x.y=z.fetch",
        "+refs/heads/*:refs/remotes/x.y=z/*",
    ]);
    fetched(&repo, Some("origin"), false);
    repo.git(&[
        "symbolic-ref",
        "refs/remotes/origin/HEAD",
        "refs/remotes/origin/keep",
    ]);
    for name in ["origin", "x.y=z"] {
        repo.git(&[
            "config",
            &format!("remote.{name}.followRemoteHEAD"),
            "always",
        ]);
    }
    // A global core.hooksPath would otherwise keep Git from running the hook below.
    repo.git(&["config", "core.hooksPath", ".git/hooks"]);
    let hook = repo.path.join(".git/hooks/reference-transaction");
    fs::write(
        &hook,
        "#!/bin/sh\ncat >/dev/null\nif [ \"$1\" = prepared ]; then git config --show-scope --get-regexp \
         'followremotehead$' >> \"$(git rev-parse --git-dir)/follow-remote-head\"; fi\n",
    )
    .unwrap();
    #[cfg(unix)]
    fs::set_permissions(
        &hook,
        <fs::Permissions as std::os::unix::fs::PermissionsExt>::from_mode(0o755),
    )
    .unwrap();
    let main = up.id("main");
    let next = up.advance("main", false);
    let before = kept(&repo);

    let report = fetched(&repo, None, false);

    assert_eq!(
        outcomes(&report),
        [("origin", Outcome::Fetched), ("x.y=z", Outcome::Fetched)],
        "{report:?}"
    );
    assert_eq!(
        one(&report, "origin").changes.as_deref().unwrap(),
        [change("refs/remotes/origin/main", Some(&main), Some(&next))]
    );
    assert_eq!(
        one(&report, "x.y=z").changes.as_deref().unwrap(),
        [
            change("refs/remotes/x.y=z/gone", None, Some(&main)),
            change("refs/remotes/x.y=z/keep", None, Some(&main)),
            change("refs/remotes/x.y=z/main", None, Some(&next)),
            change("refs/remotes/x.y=z/tmp/x", None, Some(&main)),
        ]
    );
    assert_eq!(
        repo.text(&["symbolic-ref", "refs/remotes/origin/HEAD"]),
        "refs/remotes/origin/keep"
    );
    assert!(
        repo.text(&["for-each-ref", "refs/remotes/x.y=z/HEAD"])
            .is_empty()
    );
    let seen = fs::read_to_string(repo.path.join(".git/follow-remote-head")).unwrap();
    for name in ["origin", "x.y=z"] {
        assert!(
            seen.contains(&format!("command\tremote.{name}.followremotehead never")),
            "{seen}"
        );
    }
    assert_eq!(kept(&repo), before);
}

#[test]
fn prunes_only_when_asked_whatever_the_config_and_never_tags() {
    let up = Upstream::new();
    let other = Upstream::new();
    let repo = repo_with_work();
    repo.git(&["remote", "add", "origin", up.url()]);
    repo.git(&["remote", "add", "other", other.url()]);
    repo.git(&[
        "config",
        "--add",
        "remote.origin.fetch",
        "^refs/heads/tmp/*",
    ]);
    fetched(&repo, None, false);
    let main = up.id("main");
    // Left by an earlier refspec, now excluded: prune leaves it (docs/gm93 probe 5).
    repo.git(&["update-ref", "refs/remotes/origin/tmp/old", &main]);
    // Every setting that would prune or move tags on a plain `git fetch`.
    for (key, value) in [
        ("fetch.prune", "true"),
        ("remote.origin.prune", "true"),
        ("fetch.pruneTags", "true"),
        ("remote.origin.pruneTags", "true"),
        ("remote.origin.tagOpt", "--tags"),
    ] {
        repo.git(&["config", key, value]);
    }
    up.git(&["branch", "-D", "gone"]);
    up.git(&["tag", "-d", "up1"]);
    up.git(&["tag", "new-tag", "main"]);
    let other_refs = remote_refs(&repo, "other");
    let before = kept(&repo);

    let report = fetched(&repo, Some("origin"), false);
    assert_eq!(
        one(&report, "origin").changes.as_deref(),
        Some(&[][..]),
        "no prune unless asked"
    );
    assert!(remote_refs(&repo, "origin").contains("refs/remotes/origin/gone"));

    let report = fetched(&repo, Some("origin"), true);
    assert!(report.prune);
    assert_eq!(
        one(&report, "origin").changes.as_deref().unwrap(),
        [change("refs/remotes/origin/gone", Some(&main), None)],
        "the old id is what recreates it"
    );
    let left = remote_refs(&repo, "origin");
    assert!(
        left.contains("refs/remotes/origin/tmp/old") && left.contains("origin/main"),
        "{left}"
    );
    assert_eq!(
        remote_refs(&repo, "other"),
        other_refs,
        "another remote's refs"
    );
    assert_eq!(
        kept(&repo),
        before,
        "no tag created, moved or pruned; branches kept"
    );
}

#[test]
fn refuses_urls_transports_and_names_it_cannot_bound() {
    let up = Upstream::new();
    let repo = repo_with_work();
    let marker = repo.path.join(".git").join("pwned");
    let touch = format!("touch '{}'", marker.to_str().unwrap().replace('\\', "/"));
    // Rewritten to a remote helper that runs a command, and to a refused transport.
    repo.git(&[
        "config",
        "url.ext::sh -c touch% pwned.insteadOf",
        "https://helper.invalid/",
    ]);
    repo.git(&["remote", "add", "helper", "https://helper.invalid/r.git"]);
    repo.git(&[
        "config",
        "url.git://example.invalid/.insteadOf",
        "https://plain.invalid/",
    ]);
    repo.git(&["remote", "add", "plain", "https://plain.invalid/r.git"]);
    for (name, key, value) in [
        ("vcs", "vcs", "foo"),
        ("dash", "url", "-oProxyCommand=touch pwned"),
        ("drive", "url", "C:relative"),
    ] {
        repo.git(&[
            "config",
            &format!("remote.{name}.fetch"),
            &format!("+refs/heads/*:refs/remotes/{name}/*"),
        ]);
        repo.git(&["config", &format!("remote.{name}.{key}"), value]);
    }
    repo.git(&["config", "remote.vcs.url", up.url()]);
    // No URL: Git would fetch from the folder `nourl` of the working tree (docs/gm93 probe 8).
    repo.git(&[
        "config",
        "remote.nourl.fetch",
        "+refs/heads/*:refs/remotes/nourl/*",
    ]);
    // A name Windows cannot store as a ref folder.
    repo.git(&["remote", "add", "nul", up.url()]);
    // An upload-pack command from the config is overridden.
    repo.git(&["remote", "add", "pack", up.url()]);
    repo.git(&[
        "config",
        "remote.pack.uploadpack",
        &format!("{touch}; git-upload-pack"),
    ]);
    let before = kept(&repo);

    let report = fetched(&repo, None, false);

    assert_eq!(
        outcomes(&report),
        [
            ("helper", Outcome::Refused),
            ("plain", Outcome::Refused),
            ("vcs", Outcome::Refused),
            ("dash", Outcome::Refused),
            ("drive", Outcome::Refused),
            ("nourl", Outcome::Refused),
            ("nul", Outcome::Refused),
            ("pack", Outcome::Fetched),
        ]
    );
    let message = |name| one(&report, name).message.clone().unwrap();
    assert!(
        message("helper").contains("remote helper"),
        "{}",
        message("helper")
    );
    assert!(
        message("plain").contains("'git://'"),
        "{}",
        message("plain")
    );
    assert!(
        message("vcs").contains("remote helper 'foo'"),
        "{}",
        message("vcs")
    );
    assert!(message("nourl").contains("no URL"), "{}", message("nourl"));
    assert!(
        message("nul").contains("folder name on Windows"),
        "{}",
        message("nul")
    );
    assert!(!marker.exists() && !repo.path.join("pwned").exists());
    assert_eq!(kept(&repo), before);
}

#[test]
fn checks_fetch_urls() {
    for url in [
        "https://h/r.git",
        "https://user:token@h/r.git?x=1",
        "ssh://git@h:2222/r.git",
        "git@host:team/r.git",
        "file:///srv/r.git",
        "../relative.git",
        "relative",
    ] {
        assert_eq!(check_fetch_url(url), Ok(()), "{url}");
    }
    for url in [
        "",
        "ext::sh -c x",
        "fd::3",
        "git://h/r.git",
        "ftp://h/r.git",
        "-u",
        "ssh://-oProxyCommand=x/r",
        "ssh://%2dx@h/r",
        "-x@host:r",
        "u@-x:r",
        "C:relative",
        "https://h/r\n",
    ] {
        assert!(check_fetch_url(url).is_err(), "{url:?}");
    }
}

#[test]
fn reports_an_authentication_failure_without_any_secret() {
    let port = local_server(Some(
        "HTTP/1.1 401 Unauthorized\r\nWWW-Authenticate: Basic realm=\"GitMiro\"\r\n\
         Content-Length: 0\r\nConnection: close\r\n\r\n",
    ));
    let repo = repo_with_work();
    repo.git(&[
        "remote",
        "add",
        "direct",
        &format!("http://user:{SECRET}-u@127.0.0.1:{port}/r.git?token={SECRET}-q"),
    ]);
    repo.git(&[
        "config",
        &format!(
            "url.http://tok:{SECRET}-w@127.0.0.1:{port}/w.git?k={SECRET}-k#{SECRET}-f.insteadOf"
        ),
        "https://example.invalid/w",
    ]);
    repo.git(&["remote", "add", "rewritten", "https://example.invalid/w"]);
    let before = kept(&repo);
    let mut events = Vec::new();

    let report = run(
        &repo,
        None,
        false,
        &AtomicBool::new(false),
        STALL,
        &mut |event| events.push(event),
    )
    .unwrap();

    for result in &report.remotes {
        assert_eq!(result.outcome, Outcome::Failed, "{result:?}");
        assert!(
            result
                .message
                .as_deref()
                .unwrap()
                .starts_with("Authentication failed"),
            "{result:?}"
        );
    }
    let shown = format!(
        "{report:?} {events:?} {}",
        serde_json::to_string(&report).unwrap()
    );
    assert!(!shown.contains(SECRET), "{shown}");
    assert!(
        shown.contains("127.0.0.1"),
        "the redacted URL is still named"
    );
    assert_eq!(kept(&repo), before);
}

#[test]
fn stops_a_stalled_transfer_as_timed_out() {
    let port = local_server(None);
    let up = Upstream::new();
    let repo = repo_with_work();
    repo.git(&[
        "remote",
        "add",
        "slow",
        &format!("http://127.0.0.1:{port}/r.git"),
    ]);
    repo.git(&["remote", "add", "origin", up.url()]);
    let before = kept(&repo);
    let started = Instant::now();

    let report = run(
        &repo,
        None,
        false,
        &AtomicBool::new(false),
        Duration::from_secs(2),
        &mut |_| {},
    )
    .unwrap();

    assert_eq!(
        outcomes(&report),
        [("slow", Outcome::TimedOut), ("origin", Outcome::Fetched)]
    );
    assert!(
        one(&report, "slow")
            .message
            .as_deref()
            .unwrap()
            .contains("Operation too slow"),
        "{report:?}"
    );
    assert!(started.elapsed() < Duration::from_secs(30));
    assert_eq!(kept(&repo), before);
}

#[test]
fn cancels_the_running_fetch_and_starts_no_other() {
    let port = local_server(None);
    let up = Upstream::new();
    let repo = repo_with_work();
    repo.git(&["remote", "add", "first", up.url()]);
    repo.git(&[
        "remote",
        "add",
        "hangs",
        &format!("http://127.0.0.1:{port}/r.git"),
    ]);
    repo.git(&["remote", "add", "last", up.url()]);
    let before = kept(&repo);
    let cancel = Arc::new(AtomicBool::new(false));
    let started = Instant::now();

    let report = run(&repo, None, false, &cancel.clone(), STALL, &mut |event| {
        if event.remote == "hangs" && event.outcome == Outcome::Running {
            let cancel = Arc::clone(&cancel);
            thread::spawn(move || {
                thread::sleep(Duration::from_millis(500));
                cancel.store(true, Ordering::Relaxed);
            });
        }
    })
    .unwrap();

    assert_eq!(
        outcomes(&report),
        [
            ("first", Outcome::Fetched),
            ("hangs", Outcome::Cancelled),
            ("last", Outcome::NotStarted)
        ]
    );
    assert!(started.elapsed() < Duration::from_secs(20));
    assert_eq!(one(&report, "hangs").changes.as_deref(), Some(&[][..]));
    assert_eq!(one(&report, "last").changes, None);
    // What the first remote fetched stays, and is reported.
    assert_eq!(one(&report, "first").changes.as_deref().unwrap().len(), 4);
    assert!(!remote_refs(&repo, "first").is_empty() && remote_refs(&repo, "last").is_empty());
    assert_eq!(kept(&repo), before);
}

#[test]
fn reports_the_refs_git_wrote_before_it_was_cancelled() {
    let up = Upstream::new();
    let repo = repo_with_work();
    repo.git(&["remote", "add", "origin", up.url()]);
    // Holds Git right after its ref transaction is committed, until the cancel kills it.
    let hook = repo.path.join(".git/hooks/reference-transaction");
    fs::write(
        &hook,
        "#!/bin/sh\nif [ \"$1\" = committed ]; then touch \"$(git rev-parse --git-dir)/committed\"; sleep 60; fi\n",
    )
    .unwrap();
    #[cfg(unix)]
    fs::set_permissions(
        &hook,
        <fs::Permissions as std::os::unix::fs::PermissionsExt>::from_mode(0o755),
    )
    .unwrap();
    let before = kept(&repo);
    let cancel = Arc::new(AtomicBool::new(false));
    let watcher = {
        let (cancel, marker) = (Arc::clone(&cancel), repo.path.join(".git/committed"));
        thread::spawn(move || {
            while !marker.exists() {
                thread::sleep(Duration::from_millis(20));
            }
            cancel.store(true, Ordering::Relaxed);
        })
    };
    let started = Instant::now();

    let report = run(
        &repo,
        Some("origin"),
        false,
        &cancel.clone(),
        STALL,
        &mut |_| {},
    )
    .unwrap();
    watcher.join().unwrap();

    let origin = one(&report, "origin");
    assert_eq!(origin.outcome, Outcome::Cancelled, "{origin:?}");
    assert_eq!(
        origin.changes.as_deref().unwrap().len(),
        4,
        "written before the cancel: {origin:?}"
    );
    assert_eq!(remote_refs(&repo, "origin").lines().count(), 4);
    assert!(started.elapsed() < Duration::from_secs(30));
    assert_eq!(kept(&repo), before);
}

#[test]
fn a_cancel_sent_before_the_fetch_starts_still_applies() {
    let up = Upstream::new();
    let repo = repo_with_work();
    repo.git(&["remote", "add", "a", up.url()]);
    repo.git(&["remote", "add", "b", up.url()]);
    let fetches = Fetches::default();
    let before = kept(&repo);

    assert!(!fetches.cancel("op-early"), "nothing running yet");
    let running = fetches.start("op-early").unwrap();
    let report = run(&repo, None, false, &running.cancel, STALL, &mut |_| {}).unwrap();
    drop(running);

    assert_eq!(
        outcomes(&report),
        [("a", Outcome::NotStarted), ("b", Outcome::NotStarted)]
    );
    assert!(repo.text(&["for-each-ref", "refs/remotes"]).is_empty());
    assert_eq!(kept(&repo), before);
}

#[test]
fn runs_one_fetch_at_a_time_and_cancels_only_the_one_named() {
    let fetches = Fetches::default();
    for bad in ["", "a b", "x;y", &"x".repeat(65)] {
        assert!(fetches.start(bad).is_err(), "{bad:?}");
    }
    let first = fetches.start("op-1").unwrap();
    assert!(fetches.is_running());
    assert!(
        fetches
            .start("op-2")
            .err()
            .is_some_and(|error| error.contains("already running"))
    );
    assert!(!fetches.cancel("op-2"), "another id does nothing to op-1");
    assert!(!first.cancel.load(Ordering::Relaxed));
    assert!(
        fetches.cancel("op-1") && fetches.cancel("op-1"),
        "idempotent"
    );
    assert!(first.cancel.load(Ordering::Relaxed));
    drop(first);
    assert!(
        !fetches.is_running(),
        "the slot is freed whatever the way the fetch ended"
    );
    // A cancel for a finished operation never reaches the next one (ids are unique: the page draws them).
    assert!(!fetches.cancel("op-1"));
    let third = fetches.start("op-3").unwrap();
    assert!(!third.cancel.load(Ordering::Relaxed));
    drop(third);
    assert!(fetches.start("op-2").is_ok());
}

#[test]
fn waits_for_the_mutation_lock_and_blocks_remote_changes_while_it_runs() {
    let up = Upstream::new();
    let repo = repo_with_work();
    repo.git(&["remote", "add", "origin", up.url()]);
    let shown = token(&repo);
    let mutation = Arc::new(Mutex::new(()));
    let held = mutation.lock().unwrap();
    let worker = {
        let (path, mutation, shown) = (repo.path.clone(), Arc::clone(&mutation), shown.clone());
        thread::spawn(move || {
            fetch(
                &path,
                &shown,
                None,
                false,
                "op",
                &Context {
                    git: git_without_credential_helpers,
                    mutation: &mutation,
                    cancel: &AtomicBool::new(false),
                    stall: STALL,
                },
                &mut |_| {},
            )
        })
    };
    thread::sleep(Duration::from_millis(500));
    assert!(
        !worker.is_finished(),
        "a remote change in progress holds the lock"
    );
    assert!(remote_refs(&repo, "origin").is_empty());
    drop(held);
    let report = worker.join().unwrap().unwrap();
    assert_eq!(outcomes(&report), [("origin", Outcome::Fetched)]);

    // While a fetch holds its slot, add, edit and remove are refused (lib.rs checks it under the mutation lock).
    let app = crate::AppState::default();
    let running = app.0.fetches.start("op").unwrap();
    assert!(
        crate::no_fetch_running(&app)
            .unwrap_err()
            .contains("A fetch is running")
    );
    drop(running);
    assert!(crate::no_fetch_running(&app).is_ok());
}

/// Two IPC calls started together: a fetch (slot, then the mutation lock) and a remote add (the mutation lock, then the
/// slot check, as `add_remote` in lib.rs). Whatever the order, they never both go through. The remote never answers,
/// so the fetch still runs when the add is tried, however the threads are scheduled; the add then cancels it.
#[test]
fn a_fetch_and_a_remote_change_started_together_never_both_go_through() {
    let up = Upstream::new();
    let repo = repo_with_work();
    let silent = format!("http://127.0.0.1:{}/x.git", local_server(None));
    repo.git(&["remote", "add", "origin", &silent]);
    for round in 0..8 {
        let app = crate::AppState::default();
        let shown = token(&repo);
        let barrier = std::sync::Barrier::new(2);
        let (fetched, added) = thread::scope(|scope| {
            let fetcher = scope.spawn(|| {
                barrier.wait();
                let running = app.0.fetches.start("op")?;
                fetch(
                    &repo.path,
                    &shown,
                    None,
                    false,
                    "op",
                    &Context {
                        git: git_without_credential_helpers,
                        mutation: &app.0.mutation,
                        cancel: &running.cancel,
                        stall: STALL,
                    },
                    &mut |_| {},
                )
            });
            let adder = scope.spawn(|| {
                barrier.wait();
                let added = {
                    let _mutation = app.0.mutation.lock().unwrap();
                    crate::no_fetch_running(&app).and_then(|()| {
                        crate::remotes::add(
                            &repo.path,
                            &shown,
                            &format!("r{round}"),
                            up.url(),
                            None,
                        )
                    })
                };
                app.0.fetches.cancel("op");
                added
            });
            (fetcher.join().unwrap(), adder.join().unwrap())
        });
        match (&fetched, &added) {
            (Ok(_), Err(error)) => assert!(error.contains("A fetch is running"), "{error}"),
            (Err(error), Ok(_)) => {
                assert!(error.contains("changed since they were shown"), "{error}")
            }
            _ => panic!("round {round}: fetch {fetched:?}, add {added:?}"),
        }
        assert!(!app.0.fetches.is_running() && app.0.mutation.try_lock().is_ok());
    }
}

#[test]
fn an_upstream_set_during_a_fetch_all_does_not_stop_the_next_remotes() {
    let (a, b) = (Upstream::new(), Upstream::new());
    let repo = repo_with_work();
    repo.git(&["remote", "add", "a", a.url()]);
    repo.git(&["remote", "add", "b", b.url()]);
    let path = repo.path.clone();
    let report = run(
        &repo,
        None,
        false,
        &AtomicBool::new(false),
        STALL,
        &mut |event| {
            if event.remote == "a" && event.outcome == Outcome::Fetched {
                crate::regression_tests::git_in(
                    &path,
                    &["branch", "--set-upstream-to=a/main", "main"],
                );
            }
        },
    )
    .unwrap();
    assert_eq!(
        outcomes(&report),
        [("a", Outcome::Fetched), ("b", Outcome::Fetched)]
    );
}

/// `fetch.bundleURI` makes Git download a bundle before fetching and write `refs/bundles/` (probed): refused from
/// every config file Git reads, before Git runs, without showing the address.
#[test]
fn refuses_to_fetch_while_fetch_bundle_uri_is_set() {
    let up = Upstream::new();
    up.advance("main", false);
    let up_main = up.id("main");
    let dir = TempDir::new("gm93-bundle");
    let bundle = dir.0.join("all-secret.bundle");
    up.git(&["bundle", "create", bundle.to_str().unwrap(), "--all"]);
    let bundle = bundle.to_str().unwrap().to_owned();

    for scope in [
        "repository",
        "a file the repository config includes",
        "worktree",
    ] {
        let repo = repo_with_work();
        repo.git(&["remote", "add", "origin", up.url()]);
        match scope {
            "repository" => {
                repo.git(&["config", "fetch.bundleURI", &bundle]);
            }
            "worktree" => {
                repo.git(&["config", "extensions.worktreeConfig", "true"]);
                repo.git(&["config", "--worktree", "fetch.bundleURI", &bundle]);
            }
            _ => {
                fs::write(
                    repo.path.join(".git/extra.cfg"),
                    format!("[fetch]\n\tbundleURI = {}\n", bundle.replace('\\', "/")),
                )
                .unwrap();
                repo.git(&["config", "include.path", "extra.cfg"]);
            }
        }
        let blocked = list(&repo.path).unwrap().remotes[0]
            .fetch_blocked
            .clone()
            .unwrap();
        assert!(
            blocked.starts_with(&format!("fetch.bundleURI is set ({scope} config)")),
            "{blocked}"
        );
        let before = kept(&repo);
        for remote in [Some("origin"), None] {
            let report = fetched(&repo, remote, true);
            let result = one(&report, "origin");
            assert_eq!(result.outcome, Outcome::Refused, "{scope}");
            assert_eq!(result.changes, None, "Git did not run");
            let message = result.message.as_deref().unwrap();
            assert!(message.contains("fetch.bundleURI is set"), "{message}");
            assert!(!message.contains("all-secret"), "{message}");
        }
        assert_eq!(
            kept(&repo),
            before,
            "{scope}: no ref, config or file changed"
        );
        assert_eq!(
            repo.text(&["for-each-ref", "refs/remotes", "refs/bundles"]),
            ""
        );
        assert!(
            !repo.path.join(".git/FETCH_HEAD").exists(),
            "nothing was transferred"
        );
        assert!(
            !repo.run(&["cat-file", "-e", &up_main]).status.success(),
            "no object was received"
        );
        assert!(
            !repo
                .run(&["config", "fetch.bundleCreationToken"])
                .status
                .success()
        );
    }

    // An empty value turns it off, as in Git: fetched, and no bundle is read.
    let repo = repo_with_work();
    repo.git(&["remote", "add", "origin", up.url()]);
    repo.git(&["config", "fetch.bundleURI", ""]);
    assert_eq!(list(&repo.path).unwrap().remotes[0].fetch_blocked, None);
    let report = fetched(&repo, Some("origin"), false);
    assert_eq!(outcomes(&report), [("origin", Outcome::Fetched)]);
    assert_eq!(repo.text(&["for-each-ref", "refs/bundles"]), "");
}
