//! GM-92: remote listing, add, edit and remove on throwaway repositories. Every refusal compares HEAD, every ref, the
//! config bytes, the index, the object count, every working tree file and the status before and after
//! (`branches::tests::refused`); every mutation that succeeds also keeps local branches, tags, the index and the
//! working tree.
use super::{
    Entry, Raw, Remote, Remotes, add, capture, collide, label_own, list, portable, read, redact,
    redact_text, remove, secrets, stays_inside, tracked, update,
};
use crate::branches::tests::refused;
use crate::conflict_blocks::tests::{State, state, with_fault};
use crate::regression_tests::TempRepo;
use crate::test_dirs::TempDir;
use std::fs;

const SECRET: &str = "s3cr3t";

fn token(repo: &TempRepo) -> String {
    list(&repo.path).unwrap().token
}

fn remote<'a>(remotes: &'a Remotes, name: &str) -> &'a Remote {
    remotes
        .remotes
        .iter()
        .find(|remote| remote.name == name)
        .unwrap_or_else(|| panic!("no remote {name}"))
}

fn values(repo: &TempRepo, key: &str) -> Vec<String> {
    let output = repo.run(&["config", "--get-all", key]);
    String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .map(str::to_owned)
        .collect()
}

/// What a remote action must never change: local branches, tags, HEAD, the index and the working tree.
#[derive(Debug, PartialEq)]
struct Kept {
    head: String,
    heads_and_tags: String,
    state: State,
}

fn kept(repo: &TempRepo) -> Kept {
    Kept {
        head: fs::read_to_string(repo.path.join(".git/HEAD")).unwrap(),
        heads_and_tags: repo.text(&[
            "for-each-ref",
            "--format=%(refname) %(objectname)",
            "refs/heads",
            "refs/tags",
        ]),
        state: state(repo),
    }
}

/// `main` (two commits), `side`, a tag, and local changes: staged, unstaged and untracked.
fn repo_with_work() -> TempRepo {
    let repo = TempRepo::new();
    repo.commit_file("f.txt", "one\n", "one");
    repo.git(&["branch", "side"]);
    repo.commit_file("f.txt", "two\n", "two");
    repo.git(&["tag", "v1"]);
    repo.git(&["tag", "-a", "-m", "annotated", "v2"]);
    repo.write("staged.txt", "staged\n");
    repo.git(&["add", "staged.txt"]);
    repo.write("f.txt", "edited\n");
    repo.write("untracked.txt", "untracked\n");
    repo
}

fn ok(result: Result<Remotes, String>) -> Remotes {
    result.unwrap_or_else(|error| panic!("{error}"))
}

#[test]
fn lists_nothing_in_a_repository_without_remotes() {
    let repo = TempRepo::new();
    let remotes = list(&repo.path).unwrap();
    assert!(remotes.remotes.is_empty());
    assert!(remotes.token.starts_with("gm92-v1 "));
    assert_eq!(remotes.token, token(&repo), "same state, same token");
}

#[test]
fn lists_urls_refspecs_refs_scopes_and_prune_settings() {
    let repo = repo_with_work();
    let main = repo.text(&["rev-parse", "main"]);
    repo.git(&["remote", "add", "origin", "https://example.invalid/o.git"]);
    repo.git(&[
        "remote",
        "set-url",
        "--push",
        "origin",
        "ssh://git@example.invalid/o.git",
    ]);
    repo.git(&[
        "config",
        "--add",
        "remote.origin.fetch",
        "^refs/heads/tmp/*",
    ]);
    repo.git(&["update-ref", "refs/remotes/origin/main", &main]);
    repo.git(&[
        "symbolic-ref",
        "refs/remotes/origin/HEAD",
        "refs/remotes/origin/main",
    ]);
    repo.git(&["update-ref", "refs/remotes/originx/main", &main]);
    repo.git(&["remote", "add", "originx", "https://example.invalid/x.git"]);
    repo.git(&[
        "config",
        "--add",
        "remote.originx.url",
        "https://mirror.invalid/x.git",
    ]);
    repo.git(&["config", "fetch.prune", "true"]);
    repo.git(&["config", "remote.originx.prune", "false"]);
    // A remote from a file the repository config includes, one from the worktree config, an insteadOf rewrite.
    fs::write(
        repo.path.join(".git/extra.cfg"),
        "[remote \"inc\"]\n\turl = https://example.invalid/inc.git\n\tfetch = +refs/heads/*:refs/remotes/inc/*\n",
    )
    .unwrap();
    repo.git(&["config", "include.path", "extra.cfg"]);
    repo.git(&["config", "extensions.worktreeConfig", "true"]);
    repo.git(&[
        "config",
        "--worktree",
        "remote.wt.url",
        "https://example.invalid/wt.git",
    ]);
    repo.git(&["config", "url.https://example.invalid/.insteadOf", "ex:"]);
    repo.git(&["remote", "add", "short", "ex:short.git"]);
    let before = kept(&repo);

    let remotes = list(&repo.path).unwrap();
    let names: Vec<_> = remotes.remotes.iter().map(|r| r.name.as_str()).collect();
    // The worktree config is read after the repository config.
    assert_eq!(names, ["origin", "originx", "inc", "short", "wt"]);

    let origin = remote(&remotes, "origin");
    assert_eq!(origin.urls, ["https://example.invalid/o.git"]);
    assert_eq!(
        origin.push_urls,
        ["ssh://***@example.invalid/o.git"],
        "user names are masked too"
    );
    assert_eq!(
        origin.refspecs,
        ["+refs/heads/*:refs/remotes/origin/*", "^refs/heads/tmp/*"]
    );
    assert_eq!(origin.scopes, ["local"]);
    assert!(origin.prune_configured, "fetch.prune applies");
    let refs: Vec<_> = origin.refs.iter().map(|r| r.refname.as_str()).collect();
    assert_eq!(
        refs,
        ["refs/remotes/origin/HEAD", "refs/remotes/origin/main"],
        "not originx"
    );
    assert_eq!(
        origin.refs[0].symbolic_target.as_deref(),
        Some("refs/remotes/origin/main")
    );
    assert_eq!(origin.refs[1].id, main);
    assert!(origin.collides_with.is_empty() && origin.effective_urls.is_none());
    assert_eq!(
        (
            &origin.fetch_blocked,
            &origin.edit_blocked,
            &origin.remove_blocked
        ),
        (&None, &None, &None)
    );

    let originx = remote(&remotes, "originx");
    assert_eq!(originx.urls.len(), 2);
    assert!(
        !originx.prune_configured,
        "remote.<name>.prune wins over fetch.prune"
    );
    assert!(
        originx
            .edit_blocked
            .as_deref()
            .unwrap()
            .contains("several URLs")
    );
    assert!(
        originx.remove_blocked.is_none(),
        "several URLs do not prevent removal"
    );

    let inc = remote(&remotes, "inc");
    assert_eq!(inc.scopes, ["included"]);
    assert!(
        inc.edit_blocked
            .as_deref()
            .unwrap()
            .contains("outside this repository's own config")
    );
    assert!(inc.remove_blocked.is_some());
    let wt = remote(&remotes, "wt");
    assert_eq!(wt.scopes, ["worktree"]);
    assert!(
        wt.fetch_blocked
            .as_deref()
            .unwrap()
            .contains("no fetch refspec")
    );
    assert!(wt.edit_blocked.is_some() && wt.remove_blocked.is_some());

    let short = remote(&remotes, "short");
    assert_eq!(short.urls, ["ex:short.git"]);
    assert_eq!(
        short.effective_urls.as_deref(),
        Some(&["https://example.invalid/short.git".to_owned()][..])
    );
    assert_eq!(kept(&repo), before, "listing writes nothing");
}

#[test]
fn never_sends_a_stored_secret_and_never_stores_a_masked_value() {
    let repo = repo_with_work();
    let url = format!("https://user:{SECRET}-pw@example.invalid/r.git?private_token={SECRET}-q");
    let push = format!("https://example.invalid/r.git#{SECRET}-f");
    repo.git(&["remote", "add", "sec", &url]);
    repo.git(&["remote", "set-url", "--push", "sec", &push]);

    let remotes = list(&repo.path).unwrap();
    let shown = format!("{remotes:?}");
    assert!(
        !shown.contains(SECRET) && !shown.contains("user"),
        "{shown}"
    );
    let sec = remote(&remotes, "sec");
    assert_eq!(sec.urls, ["https://***@example.invalid/r.git?***"]);
    assert_eq!(sec.push_urls, ["https://example.invalid/r.git#***"]);

    // The masked values sent back keep the stored ones: nothing to change.
    let same = ok(update(
        &repo.path,
        &remotes.token,
        "sec",
        &sec.urls[0],
        Some(&sec.push_urls[0]),
    ));
    assert_eq!(same, remotes);
    // A masked URL is never written as a real one.
    for masked in [
        "https://***@other.invalid/r.git",
        "https://other.invalid/r.git?***",
    ] {
        let error = refused(&repo, || {
            update(&repo.path, &remotes.token, "sec", masked, None).map(drop)
        });
        assert!(error.contains("masked URL"), "{error}");
        let error = refused(&repo, || {
            add(&repo.path, &remotes.token, "copy", masked, None).map(drop)
        });
        assert!(error.contains("masked URL"), "{error}");
    }

    // Change only the push URL: the stored URL, secret included, stays as it was.
    let changed = ok(update(
        &repo.path,
        &remotes.token,
        "sec",
        &sec.urls[0],
        Some("https://push.invalid/r.git"),
    ));
    assert_eq!(values(&repo, "remote.sec.url"), [url]);
    assert_eq!(
        values(&repo, "remote.sec.pushurl"),
        ["https://push.invalid/r.git"]
    );
    assert!(!format!("{changed:?}").contains(SECRET));

    // A partial failure message names the URLs, redacted.
    let error = with_fault("remote-push", false, || {
        update(
            &repo.path,
            &changed.token,
            "sec",
            "https://new.invalid/r.git",
            None,
        )
    })
    .unwrap()
    .unwrap_err();
    assert!(error.contains("only partly changed"), "{error}");
    assert!(
        error.contains("push URL https://push.invalid/r.git"),
        "{error}"
    );
    assert!(!error.contains(SECRET), "{error}");

    let summary = remove(&repo.path, &token(&repo), "sec").unwrap();
    assert!(!summary.contains(SECRET), "{summary}");
}

#[test]
fn adds_remotes_with_every_accepted_url_form() {
    let repo = repo_with_work();
    let temp = TempDir::new("gm92-local");
    let local = temp.0.join("dépôt été 日本.git");
    fs::create_dir(&local).unwrap();
    let local = local.to_str().unwrap().to_owned();
    let before = kept(&repo);
    let cases = [
        ("https", "https://example.invalid/r.git"),
        ("ssh", "ssh://git@example.invalid:2222/r.git"),
        ("scp", "git@example.invalid:team/r.git"),
        ("file", "file:///srv/r.git"),
        ("local", local.as_str()),
        ("été", "https://example.invalid/été.git"),
    ];
    for (name, url) in cases {
        ok(add(&repo.path, &token(&repo), name, url, None));
        assert_eq!(values(&repo, &format!("remote.{name}.url")), [url]);
        assert_eq!(
            values(&repo, &format!("remote.{name}.fetch")),
            [format!("+refs/heads/*:refs/remotes/{name}/*")]
        );
        assert!(values(&repo, &format!("remote.{name}.pushurl")).is_empty());
    }
    // A push URL equal to the URL is not written; a different one is.
    ok(add(
        &repo.path,
        &token(&repo),
        "same",
        "https://example.invalid/s.git",
        Some("https://example.invalid/s.git"),
    ));
    assert!(values(&repo, "remote.same.pushurl").is_empty());
    let remotes = ok(add(
        &repo.path,
        &token(&repo),
        "split",
        "https://example.invalid/s.git",
        Some("ssh://git@example.invalid/s.git"),
    ));
    assert_eq!(
        values(&repo, "remote.split.pushurl"),
        ["ssh://git@example.invalid/s.git"]
    );
    assert_eq!(
        remote(&remotes, "split").push_urls,
        ["ssh://***@example.invalid/s.git"]
    );
    assert_eq!(remotes.remotes.len(), cases.len() + 2);
    assert_eq!(
        kept(&repo),
        before,
        "adding never touches branches, tags, index or files"
    );
    assert!(
        repo.text(&["for-each-ref", "refs/remotes"]).is_empty(),
        "no fetch on add"
    );
}

#[test]
fn refuses_invalid_names_and_urls() {
    let repo = repo_with_work();
    repo.git(&["remote", "add", "origin", "https://example.invalid/o.git"]);
    let token = token(&repo);
    let url = "https://example.invalid/r.git";
    for name in [
        "",
        "-x",
        "--mirror=fetch",
        "a/b",
        "a b",
        "a..b",
        "x.lock",
        "a\nb",
        "a\tb",
        "a:b",
        "a~b",
        "@{u}",
        // Valid for Git, but not a folder name on Windows.
        "x\"q",
        "a<b",
        "a|b",
        "a.",
        "nul",
        "Con.txt",
        "com1",
        "lpt9.x",
    ] {
        let error = refused(&repo, || add(&repo.path, &token, name, url, None).map(drop));
        assert!(
            error.contains("not a valid remote name"),
            "{name:?}: {error}"
        );
    }
    for name in ["origin", "Origin", "ORIGIN"] {
        let error = refused(&repo, || add(&repo.path, &token, name, url, None).map(drop));
        assert!(error.contains("already exists"), "{name}: {error}");
    }
    let urls = [
        "",
        "ext::sh -c touch% pwned",
        "fd::17",
        "git://example.invalid/r.git",
        "ftp://example.invalid/r.git",
        "relative/path",
        "./here",
        "-oProxyCommand=touch pwned",
        "ssh://-oProxyCommand=touch%20pwned/r.git",
        "ssh://%2doProxyCommand=x@host/r.git",
        "-u@host:r.git",
        "https://example.invalid/r.git\n[core]\n\tfsmonitor = touch pwned",
        "https://user:pw@example.invalid/r.git",
        "C:missing-drive-relative",
    ];
    for bad in urls {
        let error = refused(&repo, || {
            add(&repo.path, &token, "new", bad, None).map(drop)
        });
        assert!(error.ends_with("Nothing was changed"), "{bad:?}: {error}");
        let error = refused(&repo, || {
            add(&repo.path, &token, "new", url, Some(bad)).map(drop)
        });
        assert!(
            error.ends_with("Nothing was changed"),
            "push {bad:?}: {error}"
        );
        let error = refused(&repo, || {
            update(&repo.path, &token, "origin", bad, None).map(drop)
        });
        assert!(
            error.ends_with("Nothing was changed"),
            "edit {bad:?}: {error}"
        );
    }
    assert!(!repo.path.join("pwned").exists());
}

#[test]
fn keeps_shell_syntax_literal() {
    let repo = repo_with_work();
    let name = "x$(touch${IFS}pwned);'q`id`&";
    let url = "https://example.invalid/$(touch pwned)/r.git;touch pwned";
    let remotes = ok(add(&repo.path, &token(&repo), name, url, None));
    assert_eq!(remote(&remotes, name).urls, [url]);
    assert_eq!(values(&repo, &format!("remote.{name}.url")), [url]);
    ok(update(
        &repo.path,
        &remotes.token,
        name,
        url,
        Some("git@example.invalid:$(id).git"),
    ));
    remove(&repo.path, &token(&repo), name).unwrap();
    assert!(list(&repo.path).unwrap().remotes.is_empty());
    assert!(!repo.path.join("pwned").exists());
}

#[test]
fn detects_namespace_collisions_and_leftovers() {
    let repo = repo_with_work();
    let main = repo.text(&["rev-parse", "main"]);
    // Created with Git, as GitMiro would refuse them: nested names and a refspec into another namespace.
    repo.git(&["remote", "add", "a", "https://example.invalid/a.git"]);
    // Git 2.51 refuses `git remote add a/b` next to `a`; older Git and other tools do not.
    repo.git(&["config", "remote.a/b.url", "https://example.invalid/ab.git"]);
    repo.git(&[
        "config",
        "remote.a/b.fetch",
        "+refs/heads/*:refs/remotes/a/b/*",
    ]);
    repo.git(&["remote", "add", "mirror", "https://example.invalid/m.git"]);
    repo.git(&[
        "config",
        "remote.mirror.fetch",
        "+refs/heads/*:refs/remotes/team/*",
    ]);
    repo.git(&["update-ref", "refs/remotes/old/main", &main]);
    repo.git(&["config", "branch.side.remote", "gone"]);
    repo.git(&["remote", "add", "solo/x", "https://example.invalid/s.git"]);

    let remotes = list(&repo.path).unwrap();
    assert_eq!(remote(&remotes, "a").collides_with, ["a/b"]);
    assert_eq!(remote(&remotes, "a/b").collides_with, ["a"]);
    for name in ["a", "a/b"] {
        let listed = remote(&remotes, name);
        assert!(
            listed.fetch_blocked.as_deref().unwrap().contains("overlap"),
            "{name}"
        );
        assert!(
            listed
                .remove_blocked
                .as_deref()
                .unwrap()
                .contains("overlap"),
            "{name}"
        );
        assert!(listed.edit_blocked.is_none(), "a URL edit writes no ref");
        let error = refused(&repo, || remove(&repo.path, &remotes.token, name).map(drop));
        assert!(error.contains("cannot be removed"), "{error}");
    }
    let mirror = remote(&remotes, "mirror");
    assert!(
        mirror
            .fetch_blocked
            .as_deref()
            .unwrap()
            .contains("writes outside")
            || mirror
                .fetch_blocked
                .as_deref()
                .unwrap()
                .contains("may write outside")
    );
    // A name with `/` that overlaps nothing stays usable.
    let solo = remote(&remotes, "solo/x");
    assert!(
        solo.collides_with.is_empty()
            && solo.fetch_blocked.is_none()
            && solo.remove_blocked.is_none()
    );

    for (name, expected) in [
        ("team", "would overlap those of the remote 'mirror'"),
        ("Team", "would overlap those of the remote 'mirror'"),
        ("A", "already exists"),
        ("old", "refs from an earlier remote"),
        ("OLD", "refs from an earlier remote"),
        ("gone", "Settings already name a remote 'gone'"),
    ] {
        let error = refused(&repo, || {
            add(
                &repo.path,
                &remotes.token,
                name,
                "https://example.invalid/n.git",
                None,
            )
            .map(drop)
        });
        assert!(error.contains(expected), "{name}: {error}");
    }
}

#[test]
fn refuses_every_mutation_on_a_stale_token() {
    let repo = repo_with_work();
    repo.git(&["remote", "add", "origin", "https://example.invalid/o.git"]);
    let main = repo.text(&["rev-parse", "main"]);
    let changes: [&[&str]; 4] = [
        &[
            "config",
            "remote.origin.url",
            "https://example.invalid/changed.git",
        ],
        &[
            "config",
            "--add",
            "remote.origin.fetch",
            "+refs/tags/*:refs/tags/*",
        ],
        &["update-ref", "refs/remotes/origin/main", &main],
        &["config", "branch.main.remote", "origin"],
    ];
    for change in changes {
        let shown = token(&repo);
        repo.git(change);
        for error in [
            refused(&repo, || {
                add(
                    &repo.path,
                    &shown,
                    "new",
                    "https://example.invalid/n.git",
                    None,
                )
                .map(drop)
            }),
            refused(&repo, || {
                update(
                    &repo.path,
                    &shown,
                    "origin",
                    "https://example.invalid/n.git",
                    None,
                )
                .map(drop)
            }),
            refused(&repo, || remove(&repo.path, &shown, "origin").map(drop)),
        ] {
            assert!(
                error.starts_with("The remotes changed since they were shown"),
                "{change:?}: {error}"
            );
        }
    }
}

#[test]
fn edits_urls_and_keeps_every_other_setting_byte_for_byte() {
    let repo = repo_with_work();
    repo.git(&["remote", "add", "origin", "https://example.invalid/o.git"]);
    for (key, value) in [
        (
            "remote.origin.fetch",
            "+refs/heads/release/*:refs/remotes/origin/release/*",
        ),
        ("remote.origin.fetch", "^refs/heads/tmp/*"),
        ("remote.origin.tagOpt", "--no-tags"),
        ("remote.origin.prune", "true"),
    ] {
        repo.git(&["config", "--add", key, value]);
    }
    repo.git(&[
        "remote",
        "add",
        "other",
        "https://example.invalid/other.git",
    ]);
    let config = || fs::read_to_string(repo.path.join(".git/config")).unwrap();
    let before = (config(), kept(&repo));

    ok(update(
        &repo.path,
        &token(&repo),
        "origin",
        "https://example.invalid/moved.git",
        None,
    ));
    assert_eq!(
        config(),
        before.0.replace(
            "https://example.invalid/o.git",
            "https://example.invalid/moved.git"
        ),
        "only the URL changed, in place"
    );
    ok(update(
        &repo.path,
        &token(&repo),
        "origin",
        "https://example.invalid/moved.git",
        Some("ssh://git@example.invalid/p.git"),
    ));
    assert_eq!(
        values(&repo, "remote.origin.pushurl"),
        ["ssh://git@example.invalid/p.git"]
    );
    // The push URL shown (masked) sent back unchanged keeps it; a new one replaces it.
    let shown = remote(&list(&repo.path).unwrap(), "origin").push_urls[0].clone();
    ok(update(
        &repo.path,
        &token(&repo),
        "origin",
        "https://example.invalid/moved.git",
        Some(&shown),
    ));
    assert_eq!(
        values(&repo, "remote.origin.pushurl"),
        ["ssh://git@example.invalid/p.git"]
    );
    ok(update(
        &repo.path,
        &token(&repo),
        "origin",
        "https://example.invalid/moved.git",
        Some("ssh://git@example.invalid/q.git"),
    ));
    assert_eq!(
        values(&repo, "remote.origin.pushurl"),
        ["ssh://git@example.invalid/q.git"]
    );
    // Push equal to the URL, or none: push follows the URL again.
    ok(update(
        &repo.path,
        &token(&repo),
        "origin",
        "https://example.invalid/moved.git",
        Some("https://example.invalid/moved.git"),
    ));
    assert!(values(&repo, "remote.origin.pushurl").is_empty());
    ok(update(
        &repo.path,
        &token(&repo),
        "origin",
        "https://example.invalid/moved.git",
        Some("ssh://git@example.invalid/q.git"),
    ));
    let remotes = ok(update(
        &repo.path,
        &token(&repo),
        "origin",
        "https://example.invalid/o.git",
        None,
    ));
    assert!(values(&repo, "remote.origin.pushurl").is_empty());
    assert_eq!(
        remote(&remotes, "origin").refspecs,
        [
            "+refs/heads/*:refs/remotes/origin/*",
            "+refs/heads/release/*:refs/remotes/origin/release/*",
            "^refs/heads/tmp/*"
        ]
    );
    assert_eq!(values(&repo, "remote.origin.tagopt"), ["--no-tags"]);
    assert_eq!(
        values(&repo, "remote.other.url"),
        ["https://example.invalid/other.git"]
    );
    assert_eq!(kept(&repo), before.1);
}

#[test]
fn refuses_edits_it_cannot_make_without_loss() {
    let repo = repo_with_work();
    repo.git(&["remote", "add", "multi", "https://example.invalid/1.git"]);
    repo.git(&[
        "config",
        "--add",
        "remote.multi.url",
        "https://example.invalid/2.git",
    ]);
    repo.git(&["remote", "add", "pushes", "https://example.invalid/p.git"]);
    repo.git(&[
        "config",
        "--add",
        "remote.pushes.pushurl",
        "https://example.invalid/p1.git",
    ]);
    repo.git(&[
        "config",
        "--add",
        "remote.pushes.pushurl",
        "https://example.invalid/p2.git",
    ]);
    fs::write(
        repo.path.join(".git/extra.cfg"),
        "[remote \"inc\"]\n\turl = https://example.invalid/i.git\n",
    )
    .unwrap();
    repo.git(&["config", "include.path", "extra.cfg"]);
    // Part local, part included: editing the local part would leave a second URL.
    repo.git(&["remote", "add", "half", "https://example.invalid/h.git"]);
    fs::write(
        repo.path.join(".git/half.cfg"),
        "[remote \"half\"]\n\tpushurl = https://example.invalid/hp.git\n",
    )
    .unwrap();
    repo.git(&["config", "--add", "include.path", "half.cfg"]);
    let token = token(&repo);
    for (name, expected) in [
        ("multi", "several URLs"),
        ("pushes", "several URLs or push URLs"),
        ("inc", "outside this repository's own config (included)"),
        (
            "half",
            "outside this repository's own config (included, local)",
        ),
        ("missing", "There is no remote named 'missing'"),
    ] {
        let error = refused(&repo, || {
            update(
                &repo.path,
                &token,
                name,
                "https://example.invalid/new.git",
                None,
            )
            .map(drop)
        });
        assert!(error.contains(expected), "{name}: {error}");
    }
    for name in ["inc", "half", "missing"] {
        refused(&repo, || remove(&repo.path, &token, name).map(drop));
    }
}

/// `origin` with remote-tracking refs (one excluded by a negative refspec), upstream settings of several kinds, a
/// second remote, and local changes.
fn remove_fixture() -> TempRepo {
    let repo = repo_with_work();
    let (main, side) = (
        repo.text(&["rev-parse", "main"]),
        repo.text(&["rev-parse", "side"]),
    );
    repo.git(&["remote", "add", "origin", "https://example.invalid/o.git"]);
    repo.git(&[
        "config",
        "--add",
        "remote.origin.fetch",
        "^refs/heads/secret",
    ]);
    repo.git(&["remote", "add", "upstream", "https://example.invalid/u.git"]);
    for (refname, id) in [
        ("refs/remotes/origin/main", &main),
        ("refs/remotes/origin/feature/x", &side),
        ("refs/remotes/origin/secret", &side),
        ("refs/remotes/upstream/main", &main),
    ] {
        repo.git(&["update-ref", refname, id]);
    }
    repo.git(&[
        "symbolic-ref",
        "refs/remotes/origin/HEAD",
        "refs/remotes/origin/main",
    ]);
    repo.git(&["branch", "--set-upstream-to=origin/main", "main"]);
    repo.git(&["branch", "--set-upstream-to=upstream/main", "side"]);
    repo.git(&["config", "branch.side.pushRemote", "origin"]);
    repo.git(&["branch", "multi"]);
    repo.git(&["config", "branch.multi.remote", "origin"]);
    repo.git(&["config", "--add", "branch.multi.remote", "origin"]);
    repo.git(&["config", "branch.multi.merge", "refs/heads/multi"]);
    repo.git(&["config", "remote.pushDefault", "origin"]);
    fs::write(
        repo.path.join(".git/extra.cfg"),
        "[branch \"inc\"]\n\tremote = origin\n",
    )
    .unwrap();
    repo.git(&["config", "include.path", "extra.cfg"]);
    repo
}

#[test]
fn removes_exactly_what_the_confirmation_showed() {
    let repo = remove_fixture();
    let id = |name: &str| repo.text(&["rev-parse", name]);
    let (main, side) = (id("main"), id("side"));
    let before = kept(&repo);
    let remotes = list(&repo.path).unwrap();
    let removal = &remote(&remotes, "origin").removal;
    let refs: Vec<_> = removal
        .refs
        .iter()
        .map(|r| (r.refname.as_str(), r.id.as_str()))
        .collect();
    assert_eq!(
        refs,
        [
            ("refs/remotes/origin/HEAD", main.as_str()),
            ("refs/remotes/origin/feature/x", side.as_str()),
            ("refs/remotes/origin/main", main.as_str()),
        ],
        "origin/secret is excluded by the negative refspec"
    );
    assert_eq!(
        removal.settings,
        [
            "branch.main.remote = origin",
            "branch.main.merge = refs/heads/main",
            "branch.side.pushremote = origin",
            "branch.multi.merge = refs/heads/multi",
            "remote.pushdefault = origin",
        ]
    );
    assert_eq!(
        removal.kept_settings,
        [
            "branch.multi.remote = origin (repository config)",
            "branch.multi.remote = origin (repository config)",
            "branch.inc.remote = origin (a file the repository config includes)",
        ]
    );

    let summary = remove(&repo.path, &remotes.token, "origin").unwrap();
    for (refname, id) in &refs {
        assert!(
            summary.contains(&format!("{refname} (was {id})")),
            "{summary}"
        );
    }
    assert!(
        summary.contains("branch.side.pushremote = origin"),
        "{summary}"
    );
    assert!(summary.contains("Still naming 'origin'"), "{summary}");

    assert_eq!(
        kept(&repo),
        before,
        "branches, tags, index and files are untouched"
    );
    assert_eq!(
        repo.text(&["for-each-ref", "--format=%(refname)", "refs/remotes"]),
        "refs/remotes/origin/secret\nrefs/remotes/upstream/main"
    );
    assert!(values(&repo, "remote.origin.url").is_empty());
    assert_eq!(
        values(&repo, "branch.side.remote"),
        ["upstream"],
        "other upstreams stay"
    );
    assert_eq!(values(&repo, "branch.multi.remote"), ["origin", "origin"]);
    assert_eq!(values(&repo, "branch.inc.remote"), ["origin"]);
    assert!(values(&repo, "remote.pushdefault").is_empty());
    assert_eq!(
        values(&repo, "remote.upstream.url"),
        ["https://example.invalid/u.git"]
    );
}

/// GM-95 review: Git accepts a URL as a `branch.<b>.remote` value; the removal preview and summary list such values.
#[test]
fn never_shows_a_url_named_by_a_setting_the_removal_lists() {
    let repo = repo_with_work();
    repo.git(&["remote", "add", "origin", "https://example.invalid/o.git"]);
    let url = format!("https://u:{SECRET}@example.invalid/r.git?token={SECRET}");
    repo.git(&["config", "branch.main.remote", &url]);
    repo.git(&["config", "--add", "branch.main.remote", "origin"]);
    let remotes = list(&repo.path).unwrap();
    let removal = &remote(&remotes, "origin").removal;
    assert_eq!(
        removal.kept_settings,
        [
            "branch.main.remote = https://***@example.invalid/r.git?*** (repository config)",
            "branch.main.remote = origin (repository config)",
        ]
    );

    let summary = remove(&repo.path, &remotes.token, "origin").unwrap();
    assert!(summary.contains("Still naming 'origin'"), "{summary}");
    for shown in [serde_json::to_string(&remotes).unwrap(), summary] {
        assert!(!shown.contains(SECRET), "{shown}");
    }
}

#[test]
fn refuses_removals_whose_effects_are_not_bounded() {
    let repo = repo_with_work();
    repo.git(&["remote", "add", "wild", "https://example.invalid/w.git"]);
    repo.git(&[
        "config",
        "remote.wild.fetch",
        "+refs/heads/*:refs/heads/mirror/*",
    ]);
    repo.git(&["remote", "add", "other", "https://example.invalid/o.git"]);
    repo.git(&[
        "config",
        "--add",
        "remote.other.fetch",
        "+refs/tags/*:refs/remotes/other/tags/*",
    ]);
    repo.git(&[
        "config",
        "--add",
        "remote.other.fetch",
        "+refs/notes/*:refs/remotes/wild/notes/*",
    ]);
    let remotes = list(&repo.path).unwrap();
    let error = refused(&repo, || {
        remove(&repo.path, &remotes.token, "wild").map(drop)
    });
    assert!(
        error.contains("may write outside refs/remotes/wild/"),
        "{error}"
    );
    let error = refused(&repo, || {
        remove(&repo.path, &remotes.token, "other").map(drop)
    });
    assert!(
        error.contains("may write outside refs/remotes/other/"),
        "{error}"
    );
    assert_eq!(remote(&remotes, "wild").collides_with, ["other"]);
}

#[test]
fn reports_a_partial_add_as_it_is() {
    let repo = repo_with_work();
    let before = kept(&repo);
    let error = with_fault("remote-push", false, || {
        add(
            &repo.path,
            &token(&repo),
            "new",
            "https://example.invalid/n.git",
            Some("https://example.invalid/p.git"),
        )
    })
    .unwrap()
    .unwrap_err();
    assert!(
        error.contains("only partly added (injected fault)"),
        "{error}"
    );
    assert!(
        error.contains("now has URL https://example.invalid/n.git, push URL none"),
        "{error}"
    );
    assert!(
        error.contains(
            "instead of URL https://example.invalid/n.git, push URL https://example.invalid/p.git"
        ),
        "{error}"
    );
    assert_eq!(
        values(&repo, "remote.new.url"),
        ["https://example.invalid/n.git"]
    );
    assert_eq!(kept(&repo), before);
}

#[test]
fn reports_a_finished_action_whose_outcome_was_lost() {
    let repo = remove_fixture();
    let error = with_fault("remote-remove-output", false, || {
        remove(&repo.path, &token(&repo), "upstream")
    })
    .unwrap()
    .unwrap_err();
    assert!(
        error.starts_with("Removed the remote 'upstream'"),
        "{error}"
    );
    assert!(
        error.ends_with("Git reported an error afterwards: injected fault"),
        "{error}"
    );
    assert!(values(&repo, "remote.upstream.url").is_empty());

    let error = with_fault("remote-read-after", false, || {
        update(
            &repo.path,
            &token(&repo),
            "origin",
            "https://example.invalid/x.git",
            None,
        )
    })
    .unwrap()
    .unwrap_err();
    assert!(
        error.starts_with("Could not tell whether the remote 'origin' was changed"),
        "{error}"
    );
}

#[test]
fn reports_a_removal_git_stopped_part_way() {
    let repo = remove_fixture();
    let before = kept(&repo);
    // Refuses every ref deletion: Git has unset the upstream settings already, then stops.
    let hook = repo.path.join(".git/hooks/reference-transaction");
    fs::write(
        &hook,
        "#!/bin/sh\n[ \"$1\" = prepared ] && exit 1\nexit 0\n",
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let error = remove(&repo.path, &token(&repo), "origin").unwrap_err();
    fs::remove_file(&hook).unwrap();
    assert!(
        error.starts_with("The remote 'origin' was only partly removed"),
        "{error}"
    );
    assert!(
        error.contains("Its own settings are still there"),
        "{error}"
    );
    assert!(error.contains("Deleted refs: none"), "{error}");
    assert!(
        error.contains("Refs still there: refs/remotes/origin/HEAD (was "),
        "{error}"
    );
    assert!(
        error.contains("Settings removed: branch.main.remote = origin"),
        "{error}"
    );
    assert_eq!(
        values(&repo, "remote.origin.url"),
        ["https://example.invalid/o.git"]
    );
    assert!(values(&repo, "branch.main.remote").is_empty());
    assert_eq!(kept(&repo), before);
}

#[test]
fn reads_refspecs_as_git_does() {
    let specs = |values: &[&str]| values.iter().map(|v| (*v).to_owned()).collect::<Vec<_>>();
    assert_eq!(
        capture("refs/remotes/o/*", "refs/remotes/o/a/b"),
        Some("a/b")
    );
    assert_eq!(
        capture("refs/remotes/o/*-x", "refs/remotes/o/a-x"),
        Some("a")
    );
    assert_eq!(capture("a*a", "a"), None);
    assert_eq!(capture("refs/x", "refs/x"), Some(""));
    let origin = specs(&[
        "+refs/heads/*:refs/remotes/o/*",
        "^refs/heads/tmp/*",
        "refs/tags/v1",
    ]);
    assert!(tracked(&origin, "refs/remotes/o/main"));
    assert!(tracked(&origin, "refs/remotes/o/HEAD"));
    assert!(!tracked(&origin, "refs/remotes/o/tmp/x"));
    assert!(!tracked(&origin, "refs/remotes/ox/main"));
    assert!(
        !tracked(&origin, "refs/tags/v1"),
        "no destination: stores nothing"
    );
    for (spec, inside) in [
        ("+refs/heads/*:refs/remotes/o/*", true),
        ("refs/heads/main:refs/remotes/o/main", true),
        ("^refs/heads/x", true),
        ("+refs/heads/*:refs/heads/*", false),
        ("+refs/heads/*:refs/remotes/ox/*", false),
        ("refs/heads/*:refs/remotes/o/", false),
        ("refs/heads/main", false),
        ("refs/heads/*:refs/remotes/o/main", false),
        (":refs/remotes/o/x", false),
    ] {
        assert_eq!(stays_inside(spec, "refs/remotes/o/"), inside, "{spec}");
    }
    let raw = |name: &str, refspecs: &[&str]| Raw {
        name: name.to_owned(),
        urls: Vec::new(),
        push_urls: Vec::new(),
        refspecs: specs(refspecs),
    };
    let default = |name: &str| raw(name, &[&format!("+refs/heads/*:refs/remotes/{name}/*")]);
    assert!(collide(&default("a"), &default("a/b")));
    assert!(
        collide(&default("a"), &default("A")),
        "one folder ignoring case"
    );
    assert!(!collide(&default("a"), &default("ab")));
    assert!(!collide(&default("a"), &raw("b", &[])));
    assert!(collide(
        &default("a"),
        &raw("b", &["refs/heads/x:refs/remotes/a/x"])
    ));
    assert!(collide(
        &default("a"),
        &raw("b", &["+refs/heads/*:refs/remotes/*"])
    ));
}

#[test]
fn redacts_user_info_query_and_fragment() {
    assert_eq!(redact("https://u:p@h/r.git"), "https://***@h/r.git");
    assert_eq!(redact("https://h/r.git?token=x&y=1"), "https://h/r.git?***");
    assert_eq!(redact("https://h/r.git#frag"), "https://h/r.git#***");
    assert_eq!(
        redact("git@host:path/r.git"),
        "git@host:path/r.git",
        "scp-like keeps its user"
    );
    assert_eq!(
        redact("C:\\repos\\r?.git"),
        "C:\\repos\\r?.git",
        "not a URL"
    );
}

#[test]
fn tells_included_entries_from_the_repository_config() {
    let entry = |scope: &str, key: &str, value: &str| Entry {
        scope: scope.to_owned(),
        key: key.to_owned(),
        value: Some(value.to_owned()),
    };
    let all = vec![
        entry("global", "remote.g.url", "x"),
        entry("local", "remote.a.url", "1"),
        entry("local", "remote.a.url", "2"),
        entry("local", "remote.a.url", "1"),
    ];
    let own = [
        entry("local", "remote.a.url", "1"),
        entry("local", "remote.a.url", "1"),
    ];
    let scopes: Vec<_> = label_own(all, &own).into_iter().map(|e| e.scope).collect();
    assert_eq!(scopes, ["global", "local", "included", "local"]);
}

#[test]
fn masks_the_urls_git_prints_after_an_insteadof_rewrite() {
    let repo = repo_with_work();
    // A common way to hand Git a token: rewrite the URL the remote names into one that carries it.
    let target = format!("http://tok:{SECRET}-u@127.0.0.1:9/r.git?k={SECRET}-q#{SECRET}-f");
    repo.git(&[
        "config",
        &format!("url.{target}.insteadOf"),
        "https://example.invalid/r",
    ]);
    repo.git(&["remote", "add", "rw", "https://example.invalid/r.git"]);

    let remotes = list(&repo.path).unwrap();
    assert!(!format!("{remotes:?}").contains(SECRET), "{remotes:?}");
    assert_eq!(
        remote(&remotes, "rw").effective_urls.as_deref(),
        Some(&["http://***@127.0.0.1:9/r.git?***".to_owned()][..])
    );
    // What Git 2.43 and 2.51 print (docs/gm93 probe 9): the rewritten URL, user-info stripped, query and fragment kept,
    // with a trailing slash. It matches no stored value, so every URL in a message is masked whatever its origin.
    let state = read(&repo.path).unwrap();
    let known = secrets(&state, &[]);
    assert!(known.iter().any(|url| url.contains(SECRET)), "{known:?}");
    for message in [
        format!(
            "fatal: unable to access 'http://127.0.0.1:9/r.git?k={SECRET}-q#{SECRET}-f.git/': Failed to connect"
        ),
        format!("fatal: unable to access \"{target}\": refused"),
        format!("warning: redirecting to https://other.invalid/r.git?k={SECRET}\nnext line"),
        format!("{target} and http://h/x#{SECRET}"),
    ] {
        let masked = redact_text(&message, &known);
        assert!(!masked.contains(SECRET), "{masked}");
        assert!(masked.contains("://"), "{masked}");
    }
    assert_eq!(
        redact_text(
            "unable to access 'https://h/r.git?t=1/': x; see https://h/doc",
            &[]
        ),
        "unable to access 'https://h/r.git?***': x; see https://h/doc"
    );
}

#[test]
fn checks_existing_remotes_whose_names_gitmiro_would_not_create() {
    let repo = repo_with_work();
    let main = repo.text(&["rev-parse", "main"]);
    // Written with Git config, as another tool or an older Git could: GitMiro refuses each of these names on add.
    for name in ["-x", "nul", "x\"q", "a.", "o", "O", "team/a"] {
        repo.git(&[
            "config",
            &format!("remote.{name}.url"),
            "https://example.invalid/r.git",
        ]);
        repo.git(&[
            "config",
            &format!("remote.{name}.fetch"),
            &format!("+refs/heads/*:refs/remotes/{name}/*"),
        ]);
    }
    repo.git(&["update-ref", "refs/remotes/-x/main", &main]);
    let remotes = list(&repo.path).unwrap();

    // A leading `-` is harmless: every Git call puts `--` before the name.
    let dash = remote(&remotes, "-x");
    assert_eq!(
        (
            &dash.fetch_blocked,
            &dash.edit_blocked,
            &dash.remove_blocked
        ),
        (&None, &None, &None)
    );
    // Not a folder name on Windows: Git for Windows cannot write its refs (docs/gm93), so fetch is refused everywhere;
    // its URLs can still be edited and it can be removed.
    for name in ["nul", "x\"q", "a."] {
        let listed = remote(&remotes, name);
        assert!(
            listed
                .fetch_blocked
                .as_deref()
                .unwrap()
                .contains("folder name on Windows"),
            "{name}: {listed:?}"
        );
        assert!(listed.edit_blocked.is_none() && listed.remove_blocked.is_none());
    }
    // Two names one folder on Windows and macOS: each would write the other's refs.
    assert_eq!(remote(&remotes, "o").collides_with, ["O"]);
    assert_eq!(remote(&remotes, "O").collides_with, ["o"]);
    assert!(remote(&remotes, "o").fetch_blocked.is_some());
    // A `/` whose namespace overlaps nothing stays usable.
    let nested = remote(&remotes, "team/a");
    assert!(nested.collides_with.is_empty() && nested.fetch_blocked.is_none());

    let before = kept(&repo);
    let remotes = ok(update(
        &repo.path,
        &remotes.token,
        "-x",
        "https://example.invalid/moved.git",
        None,
    ));
    assert_eq!(
        values(&repo, "remote.-x.url"),
        ["https://example.invalid/moved.git"]
    );
    ok(update(
        &repo.path,
        &remotes.token,
        "x\"q",
        "https://example.invalid/q.git",
        None,
    ));
    let summary = remove(&repo.path, &token(&repo), "-x").unwrap();
    assert!(summary.contains("refs/remotes/-x/main"), "{summary}");
    remove(&repo.path, &token(&repo), "nul").unwrap();
    let names: Vec<_> = list(&repo.path)
        .unwrap()
        .remotes
        .into_iter()
        .map(|remote| remote.name)
        .collect();
    assert_eq!(names, ["x\"q", "a.", "o", "O", "team/a"]);
    assert_eq!(kept(&repo), before);
}

#[test]
fn tells_names_windows_can_store() {
    for name in [
        "origin", "a/b", "été", "x.y", "con-x", "com0", "nullx", "a$(b)",
    ] {
        assert!(portable(name), "{name}");
    }
    for name in [
        "nul", "NUL", "aux.x", "a/con", "com1", "LPT3", "a.", "a ", "a/b.", "x\"q", "a<b", "a>b",
        "a|b", "a?b", "a*b", "a:b", r"a\b", "a\u{1}b", "a//b",
    ] {
        assert!(!portable(name), "{name}");
    }
}
