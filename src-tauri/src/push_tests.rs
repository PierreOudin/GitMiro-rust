use super::*;
use crate::{regression_tests::TempRepo, test_dirs::TempDir};
use std::{
    io::{BufRead, BufReader, Write},
    net::TcpListener,
    sync::{atomic::AtomicBool, mpsc},
    time::Duration,
};

fn request(destination: &str, mode: Mode) -> Request {
    Request {
        remote: "origin".to_owned(),
        destination: destination.to_owned(),
        mode,
        set_upstream: false,
    }
}

#[derive(Default)]
struct Session {
    pending: Mutex<Pending>,
    mutation: Mutex<()>,
    cancel: AtomicBool,
}

impl Session {
    fn preview(&self, repo: &TempRepo, request: Request) -> Result<LocalPreview, Issue> {
        self.pending.lock().unwrap().preview(&repo.path, request)
    }

    fn context(&self) -> fetch::Context<'_> {
        fetch::Context {
            git: crate::git_command,
            mutation: &self.mutation,
            cancel: &self.cancel,
            stall: Duration::from_secs(5),
        }
    }

    fn observe(&self, repo: &TempRepo, token: &str) -> Result<RemoteObservation, Issue> {
        observe(&repo.path, token, "test", &self.context(), &self.pending)
    }

    fn validate(
        &self,
        repo: &TempRepo,
        token: &str,
        name: Option<&str>,
    ) -> Result<Confirmation, Issue> {
        self.pending
            .lock()
            .unwrap()
            .validate(&repo.path, token, name)
    }

    fn confirmation(&self, repo: &TempRepo, request: Request) -> String {
        let preview = self.preview(repo, request).unwrap();
        let observed = self.observe(repo, &preview.preview_token).unwrap();
        match observed.preparation {
            Preparation::Confirmable {
                confirmation_token, ..
            } => confirmation_token,
            Preparation::SecurityRefusal { message, .. } => panic!("{message}"),
        }
    }

    fn push(
        &self,
        repo: &TempRepo,
        token: &str,
        typed: Option<&str>,
    ) -> Result<serde_json::Value, Issue> {
        confirmed_push(
            &repo.path,
            token,
            typed,
            "push-test",
            &self.context(),
            &self.pending,
            &mut |_| {},
        )
        .map(|report| serde_json::to_value(report).unwrap())
    }
}

fn bare(repo: &TempRepo, tmp: &TempDir, name: &str) -> String {
    let path = tmp.0.join(name).into_os_string().into_string().unwrap();
    repo.git(&["clone", "--quiet", "--bare", ".", &path]);
    path.replace('\\', "/")
}

fn config(repo: &TempRepo, key: &str, value: &str) {
    repo.git(&["config", key, value]);
}

fn hook(path: &Path, script: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, script).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
}

fn one_http_response<T>(
    listener: TcpListener,
    response: &str,
    observe: impl FnOnce() -> T,
) -> (String, T) {
    listener.set_nonblocking(true).unwrap();
    std::thread::scope(|scope| {
        let (running, done) = mpsc::channel::<()>();
        let server = scope.spawn(move || {
            let mut client = loop {
                match listener.accept() {
                    Ok((client, _)) => break client,
                    Err(error) if error.kind() == ErrorKind::WouldBlock => {
                        if done.recv_timeout(Duration::from_millis(10))
                            == Err(mpsc::RecvTimeoutError::Disconnected)
                        {
                            panic!("Observation ended without a loopback request");
                        }
                    }
                    Err(error) => panic!("Could not accept loopback request: {error}"),
                }
            };
            // Winsock can inherit nonblocking mode from the listener.
            client.set_nonblocking(false).unwrap();
            client
                .set_read_timeout(Some(Duration::from_secs(15)))
                .unwrap();
            let mut request = String::new();
            let mut reader = BufReader::new(&client);
            reader.read_line(&mut request).unwrap();
            let mut header = String::new();
            loop {
                header.clear();
                if reader.read_line(&mut header).unwrap() == 0 || header == "\r\n" {
                    break;
                }
            }
            client.write_all(response.as_bytes()).unwrap();
            request
        });
        let result = observe();
        drop(running);
        (server.join().unwrap(), result)
    })
}

#[test]
fn preview_is_local_redacted_and_rejects_ambiguous_destinations() {
    let repo = TempRepo::new();
    repo.commit_file("file", "one", "one");
    repo.git(&["remote", "add", "origin", "https://example.invalid/fetch"]);
    config(
        &repo,
        "remote.origin.pushurl",
        "https://user:secret@example.invalid/private-path-secret/repo?token=secret",
    );
    let session = Session::default();
    let main = || request("refs/heads/main", Mode::Normal);
    let preview = session.preview(&repo, main()).unwrap();
    let json = serde_json::to_string(&preview).unwrap();
    assert_eq!(preview.remote_state, "unknown");
    assert!(!json.contains("secret"), "{json}");
    config(
        &repo,
        "remote.origin.pushurl",
        "https://example.invalid/path-secret",
    );
    let preview = session.preview(&repo, main()).unwrap();
    assert_eq!(preview.target.push_url, "https://example.invalid/…");
    assert!(
        session
            .preview(&repo, request("refs/tags/v1", Mode::Normal))
            .is_err()
    );
    assert!(
        session
            .preview(&repo, request("refs/heads/*", Mode::Normal))
            .is_err()
    );
    repo.git(&[
        "config",
        "--add",
        "remote.origin.pushurl",
        "https://example.invalid/another",
    ]);
    assert!(matches!(
        session.preview(&repo, main()),
        Err(Issue::SecurityRefusal { .. })
    ));
}

#[test]
fn confirmed_push_runs_hook_in_live_worktree_and_sends_only_confirmed_ref() {
    let repo = TempRepo::new();
    repo.commit_file("file", "base", "base");
    let tmp = TempDir::new("gm98-push-product");
    let server = bare(&repo, &tmp, "server.git");
    repo.git(&["remote", "add", "origin", &server]);
    let base = repo.text(&["rev-parse", "HEAD"]);
    repo.commit_file("file", "next", "next");
    let next = repo.text(&["rev-parse", "HEAD"]);
    repo.git(&["tag", "-a", "do-not-send", "-m", "tag"]);
    config(&repo, "push.followTags", "true");
    config(&repo, "push.negotiate", "true");
    config(&repo, "push.pushOption", "unexpected");
    config(&repo, "push.autoSetupRemote", "true");
    config(&repo, "core.hooksPath", "local hooks");
    config(&repo, "probe.readable", "from-live-config");
    hook(
        &repo.path.join("local hooks/pre-push"),
        r#"#!/bin/sh
set -eu
test "$(git symbolic-ref HEAD)" = refs/heads/main
test "$(git config probe.readable)" = from-live-config
test -f file
test "$1" = origin
printf '%s\n' "$2" > hook-url
cat > hook-input
"#,
    );
    let session = Session::default();
    let main = || request("refs/heads/main", Mode::Normal);
    let token = session.confirmation(&repo, main());
    let result = session.push(&repo, &token, None).unwrap();
    assert_eq!(result["outcome"], "fast_forwarded", "{result}");
    assert_eq!(result["tracking"]["state"], "updated");
    assert!(result["upstream"].is_null());
    assert_eq!(repo.text(&["rev-parse", "refs/remotes/origin/main"]), next);
    assert_eq!(
        repo.text(&["--git-dir", &server, "for-each-ref", "--format=%(refname)"]),
        "refs/heads/main"
    );
    assert!(
        !repo
            .run(&["config", "--get", "branch.main.remote"])
            .status
            .success()
    );
    assert_eq!(
        std::fs::read_to_string(repo.path.join("hook-input"))
            .unwrap()
            .trim(),
        format!("{next} {next} refs/heads/main {base}")
    );
    assert_eq!(
        std::fs::read_to_string(repo.path.join("hook-url"))
            .unwrap()
            .trim(),
        server
    );
    assert!(matches!(
        session.push(&repo, &token, None),
        Err(Issue::SnapshotStale)
    ));
    let token = session.confirmation(&repo, main());
    assert_eq!(
        session.push(&repo, &token, None).unwrap()["outcome"],
        "already_up_to_date"
    );
}

#[test]
fn publication_uses_empty_lease_and_sets_upstream_only_on_request() {
    let repo = TempRepo::new();
    repo.commit_file("file", "base", "base");
    let tmp = TempDir::new("gm98-publish-product");
    let server = bare(&repo, &tmp, "server.git");
    repo.git(&["remote", "add", "origin", &server]);
    let source = repo.text(&["rev-parse", "HEAD"]);
    let mut request = request("refs/heads/topic", Mode::Normal);
    request.set_upstream = true;
    let session = Session::default();
    let token = session.confirmation(&repo, request.clone());
    // This also exercises Git's equality-before-lease shortcut.
    repo.git(&[
        "--git-dir",
        &server,
        "update-ref",
        "refs/heads/topic",
        &source,
    ]);
    assert_eq!(
        session.push(&repo, &token, None).unwrap()["outcome"],
        "lease_stale"
    );
    assert!(
        !repo
            .run(&["config", "--get", "branch.main.remote"])
            .status
            .success()
    );
    repo.git(&["--git-dir", &server, "update-ref", "-d", "refs/heads/topic"]);
    let token = session.confirmation(&repo, request);
    let result = session.push(&repo, &token, None).unwrap();
    assert_eq!(result["outcome"], "published", "{result}");
    assert_eq!(
        result["upstream"]["refname"], "refs/remotes/origin/topic",
        "{result}"
    );
    assert_eq!(
        repo.text(&["--git-dir", &server, "rev-parse", "refs/heads/topic"]),
        source
    );
    assert_eq!(
        repo.text(&["config", "--get", "branch.main.merge"]),
        "refs/heads/topic"
    );
}

#[test]
fn confirmed_push_stays_pinned_if_hook_changes_destination_and_branch() {
    let repo = TempRepo::new();
    repo.commit_file("file", "base", "base");
    let base = repo.text(&["rev-parse", "HEAD"]);
    let tmp = TempDir::new("gm98-pinned-product");
    let a = bare(&repo, &tmp, "A.git");
    let b = bare(&repo, &tmp, "B.git");
    repo.git(&["remote", "add", "origin", &a]);
    config(&repo, "probe.alternate", &b);
    repo.commit_file("file", "next", "next");
    let next = repo.text(&["rev-parse", "HEAD"]);
    config(&repo, "probe.base", &base);
    hook(
        &repo.path.join(".git/hooks/pre-push"),
        r#"#!/bin/sh
set -eu
git config remote.origin.pushurl "$(git config probe.alternate)"
git update-ref refs/heads/main "$(git config probe.base)"
"#,
    );
    let session = Session::default();
    let mut request = request("refs/heads/main", Mode::Normal);
    request.set_upstream = true;
    let token = session.confirmation(&repo, request);
    let result = session.push(&repo, &token, None).unwrap();
    assert_eq!(result["outcome"], "fast_forwarded", "{result}");
    assert_eq!(result["upstream"]["state"], "skipped");
    assert_eq!(
        repo.text(&["--git-dir", &a, "rev-parse", "refs/heads/main"]),
        next
    );
    assert_eq!(
        repo.text(&["--git-dir", &b, "rev-parse", "refs/heads/main"]),
        base
    );
    assert_eq!(repo.text(&["rev-parse", "HEAD"]), base);
    assert!(
        !repo
            .run(&["show-ref", "--verify", "refs/remotes/origin/main"])
            .status
            .success()
    );
}

#[test]
fn distinct_fetch_url_does_not_get_a_tracking_ref_from_the_push_destination() {
    let repo = TempRepo::new();
    repo.commit_file("file", "base", "base");
    let tmp = TempDir::new("gm98-distinct-tracking");
    let a = bare(&repo, &tmp, "A.git");
    let b = bare(&repo, &tmp, "B.git");
    repo.git(&["remote", "add", "origin", &b]);
    config(&repo, "remote.origin.pushurl", &a);
    let session = Session::default();
    let mut request = request("refs/heads/published", Mode::Normal);
    request.set_upstream = true;
    let token = session.confirmation(&repo, request);
    let result = session.push(&repo, &token, None).unwrap();
    assert_eq!(result["outcome"], "published", "{result}");
    assert_eq!(result["tracking"]["state"], "skipped");
    assert_eq!(result["upstream"]["state"], "skipped");
    assert!(
        !repo
            .run(&["show-ref", "--verify", "refs/remotes/origin/published"])
            .status
            .success()
    );
    assert!(
        !repo
            .run(&["config", "--get", "branch.main.remote"])
            .status
            .success()
    );
    assert!(
        repo.run(&[
            "--git-dir",
            &a,
            "show-ref",
            "--verify",
            "refs/heads/published"
        ])
        .status
        .success()
    );
    assert!(
        !repo
            .run(&[
                "--git-dir",
                &b,
                "show-ref",
                "--verify",
                "refs/heads/published"
            ])
            .status
            .success()
    );
}

#[test]
fn tracking_hook_refusal_preserves_push_success_and_skips_upstream() {
    let repo = TempRepo::new();
    repo.commit_file("file", "base", "base");
    let target = TempDir::new("gm98-tracking-hook");
    let remote = bare(&repo, &target, "server.git");
    repo.git(&["remote", "add", "origin", &remote]);
    let source = repo.text(&["rev-parse", "HEAD"]);
    hook(
        &repo.path.join(".git/hooks/reference-transaction"),
        "#!/bin/sh\ntest \"$1\" != prepared\n",
    );
    let session = Session::default();
    let mut request = request("refs/heads/topic", Mode::Normal);
    request.set_upstream = true;
    let token = session.confirmation(&repo, request);
    let result = session.push(&repo, &token, None).unwrap();
    assert_eq!(result["outcome"], "published", "{result}");
    assert_eq!(result["tracking"]["state"], "unconfirmed");
    assert_eq!(result["upstream"]["state"], "skipped");
    assert_eq!(
        repo.text(&["--git-dir", &remote, "rev-parse", "refs/heads/topic"]),
        source
    );
    assert!(
        !repo
            .run(&["show-ref", "--verify", "refs/remotes/origin/topic"])
            .status
            .success()
    );
}

#[test]
fn push_slot_excludes_sync_and_index_writers_until_drop() {
    let state = crate::AppState::default();
    let running = state.0.fetches.start_push("push-test").unwrap();
    assert!(state.0.fetches.start("fetch-test").is_err());
    assert!(state.0.fetches.start_pull("pull-test").is_err());
    assert!(crate::no_pull_running(&state).unwrap_err().contains("push"));
    assert!(state.0.fetches.cancel("push-test"));
    assert!(running.cancel.load(Ordering::Relaxed));
    drop(running);
    assert!(crate::no_pull_running(&state).is_ok());
    assert!(state.0.fetches.start("fetch-test").is_ok());
}

#[test]
fn force_with_lease_requires_exact_confirmation_and_refuses_a_moved_ref() {
    let repo = TempRepo::new();
    repo.commit_file("file", "base", "base");
    let base = repo.text(&["rev-parse", "HEAD"]);
    repo.commit_file("file", "to replace", "old");
    let tmp = TempDir::new("gm98-force-product");
    let server = bare(&repo, &tmp, "server.git");
    repo.git(&["reset", "--hard", &base]);
    repo.commit_file("file", "different", "new");
    let next = repo.text(&["rev-parse", "HEAD"]);
    repo.git(&["remote", "add", "origin", &server]);
    let session = Session::default();
    let force = || request("refs/heads/main", Mode::ForceWithLease);
    let token = session.confirmation(&repo, force());
    assert!(matches!(
        session.push(&repo, &token, Some("Main")),
        Err(Issue::ConfirmationMismatch)
    ));
    repo.git(&["--git-dir", &server, "update-ref", "refs/heads/main", &base]);
    assert_eq!(
        session.push(&repo, &token, Some("main")).unwrap()["outcome"],
        "lease_stale"
    );
    assert_eq!(
        repo.text(&["--git-dir", &server, "rev-parse", "refs/heads/main"]),
        base
    );
    let token = session.confirmation(&repo, force());
    let result = session.push(&repo, &token, Some("main")).unwrap();
    assert_eq!(result["outcome"], "fast_forwarded", "{result}");
    repo.git(&["reset", "--hard", &base]);
    let token = session.confirmation(&repo, force());
    assert_eq!(
        session.push(&repo, &token, Some("main")).unwrap()["outcome"],
        "force_with_lease_succeeded"
    );
    assert_eq!(
        repo.text(&["--git-dir", &server, "rev-parse", "refs/heads/main"]),
        base
    );
    assert_ne!(base, next);
}

#[test]
fn client_hook_and_server_refusals_do_not_advance_the_remote() {
    let repo = TempRepo::new();
    repo.commit_file("file", "base", "base");
    let base = repo.text(&["rev-parse", "HEAD"]);
    let tmp = TempDir::new("gm98-push-refused");
    let server = bare(&repo, &tmp, "server.git");
    repo.commit_file("file", "next", "next");
    repo.git(&["remote", "add", "origin", &server]);
    let pre_push = repo.path.join(".git/hooks/pre-push");
    let refusal = "#!/bin/sh\necho secret-rejection-message >&2\nexit 1\n";
    hook(&pre_push, refusal);
    let session = Session::default();
    let main = || request("refs/heads/main", Mode::Normal);
    let token = session.confirmation(&repo, main());
    let result = session.push(&repo, &token, None).unwrap();
    assert_eq!(result["outcome"], "hook_rejected", "{result}");
    assert!(!result.to_string().contains("secret-rejection-message"));
    std::fs::remove_file(pre_push).unwrap();
    hook(&Path::new(&server).join("hooks/pre-receive"), refusal);
    let token = session.confirmation(&repo, main());
    let result = session.push(&repo, &token, None).unwrap();
    assert_eq!(result["outcome"], "server_rejected", "{result}");
    assert!(!result.to_string().contains("secret-rejection-message"));
    assert_eq!(
        repo.text(&["--git-dir", &server, "rev-parse", "refs/heads/main"]),
        base
    );
}

#[test]
fn cancelled_push_rechecks_its_frozen_destination_without_retrying() {
    let repo = TempRepo::new();
    repo.commit_file("file", "base", "base");
    let tmp = TempDir::new("gm98-push-cancel");
    let destination = bare(&repo, &tmp, "A.git");
    let alternate = bare(&repo, &tmp, "B.git");
    repo.git(&["remote", "add", "origin", &destination]);
    repo.commit_file("file", "next", "next");
    let next = repo.text(&["rev-parse", "HEAD"]);
    let session = Session::default();
    let main = || request("refs/heads/main", Mode::Normal);
    let token = session.confirmation(&repo, main());
    session.cancel.store(true, Ordering::Relaxed);
    assert_eq!(
        session.push(&repo, &token, None).unwrap()["outcome"],
        "cancelled_before_launch"
    );
    session.cancel.store(false, Ordering::Relaxed);
    let token = session.confirmation(&repo, main());
    hook(
        &Path::new(&destination).join("hooks/post-receive"),
        "#!/bin/sh\n: > ready\nsleep 30\n",
    );
    let report = std::thread::scope(|scope| {
        let push = scope.spawn(|| session.push(&repo, &token, None).unwrap());
        let deadline = std::time::Instant::now() + Duration::from_secs(25);
        while !Path::new(&destination).join("ready").is_file()
            && std::time::Instant::now() < deadline
        {
            std::thread::sleep(Duration::from_millis(25));
        }
        session.cancel.store(true, Ordering::Relaxed);
        assert!(Path::new(&destination).join("ready").is_file());
        push.join().unwrap()
    });
    assert_eq!(report["outcome"], "remote_unknown", "{report}");
    assert_eq!(report["unknown_reason"], "cancelled");
    let token = report["verification_token"].as_str().unwrap();
    repo.git(&["remote", "set-url", "origin", &alternate]);
    session.cancel.store(false, Ordering::Relaxed);
    let check = recheck(
        &repo.path,
        token,
        "recheck",
        &session.context(),
        &session.pending,
    )
    .unwrap();
    let check = serde_json::to_value(check).unwrap();
    assert_eq!(check["comparison"], "matches_source");
    assert_eq!(check["remote_state"]["id"], next);
    assert_ne!(
        repo.text(&["--git-dir", &alternate, "rev-parse", "refs/heads/main"]),
        next
    );
    assert!(
        !repo
            .run(&["show-ref", "--verify", "refs/remotes/origin/main"])
            .status
            .success()
    );
}

#[test]
fn preview_refuses_mirror_custom_vcs_and_unsupported_signing() {
    let repo = TempRepo::new();
    repo.commit_file("file", "one", "one");
    repo.git(&["remote", "add", "origin", "https://example.invalid/repo"]);
    let session = Session::default();
    let main = || request("refs/heads/main", Mode::Normal);
    for (key, value) in [
        ("remote.origin.mirror", "true"),
        ("remote.origin.vcs", "helper"),
        ("push.gpgSign", "if-asked"),
    ] {
        config(&repo, key, value);
        assert!(matches!(
            session.preview(&repo, main()),
            Err(Issue::SecurityRefusal { .. })
        ));
        repo.git(&["config", "--unset", key]);
    }
    config(&repo, "push.gpgSign", "false");
    assert!(session.preview(&repo, main()).is_ok());
}

#[test]
fn frozen_transport_ignores_temporary_rewrites_additional_urls_and_includes() {
    let repo = TempRepo::new();
    repo.commit_file("file", "one", "one");
    let base = repo.text(&["rev-parse", "HEAD"]);
    let tmp = TempDir::new("gm98-routes");
    let a = bare(&repo, &tmp, "A.git");
    let b = bare(&repo, &tmp, "B.git");
    for (path, marker) in [(&a, "only-a"), (&b, "only-b")] {
        repo.git(&[
            "--git-dir",
            path,
            "update-ref",
            &format!("refs/heads/{marker}"),
            &base,
        ]);
        assert_eq!(
            repo.text(&["--git-dir", path, "rev-parse", "refs/heads/main"]),
            base
        );
    }
    repo.commit_file("file", "two", "two");
    let next = repo.text(&["rev-parse", "HEAD"]);
    repo.git(&["remote", "add", "origin", "probe:route"]);
    let push_a = format!("url.{a}.pushInsteadOf");
    let push_b = format!("url.{b}.pushInsteadOf");
    let instead_b = format!("url.{b}.insteadOf");
    config(&repo, &push_a, "probe:route");
    let intent = Intent::read(&repo.path, request("refs/heads/only-a", Mode::Normal)).unwrap();
    assert_eq!(intent.target.push_url, a);
    let session = Session::default();
    let context = session.context();
    let check_a = || {
        let remote = observe_ref(&intent, &context).unwrap();
        assert!(matches!(remote, RemoteRef::Present { id } if id == base));
    };

    config(&repo, &instead_b, &a);
    assert!(
        repo.text(&["ls-remote", &a, "refs/heads/only-a"])
            .is_empty()
    );
    check_a();
    // Both rules already present at capture also work. get-url returns A,
    // and using the resulting URL in isolation prevents the second rewrite.
    let double = Intent::read(&repo.path, request("refs/heads/only-a", Mode::Normal)).unwrap();
    assert!(matches!(
        observe_ref(&double, &context).unwrap(),
        RemoteRef::Present { .. }
    ));
    repo.git(&["config", "--unset", &instead_b]);

    repo.git(&["config", "--unset", &push_a]);
    config(&repo, &push_b, "probe:route");
    assert_eq!(repo.text(&["remote", "get-url", "--push", "origin"]), b);
    check_a();
    repo.git(&["config", "--unset", &push_b]);
    config(&repo, &push_a, "probe:route");

    repo.git(&["config", "--add", "remote.origin.pushurl", &a]);
    repo.git(&["config", "--add", "remote.origin.pushurl", &b]);
    assert!(matches!(
        Intent::read(&repo.path, request("refs/heads/main", Mode::Normal)),
        Err(Issue::SecurityRefusal { .. })
    ));
    check_a();
    repo.git(&["config", "--unset-all", "remote.origin.pushurl"]);

    let include = repo.path.join(".git/route");
    config(&repo, "include.path", "route");
    std::fs::write(&include, format!("[remote \"origin\"]\n\tpushurl = {b}\n")).unwrap();
    assert_eq!(repo.text(&["remote", "get-url", "--push", "origin"]), b);
    check_a();
    // Test only. The same operation context must still write to A, even
    // though B also holds the exact OID that would satisfy this lease.
    let scratch = Scratch::new("sha1").unwrap();
    let mut probe = intent
        .transport
        .command(&scratch, &repo.path, crate::git_command())
        .unwrap();
    probe
        .env("GIT_OBJECT_DIRECTORY", &intent.repository.objects)
        .args([
            "push",
            "--porcelain",
            "--no-follow-tags",
            "--recurse-submodules=no",
            &format!("--force-with-lease=refs/heads/main:{base}"),
            "--",
            "origin",
            &format!("{next}:refs/heads/main"),
        ]);
    crate::execute_ok(probe, Collect::default()).unwrap();
    std::fs::write(&include, format!("[remote \"origin\"]\n\tpushurl = {a}\n")).unwrap();
    assert_eq!(repo.text(&["remote", "get-url", "--push", "origin"]), a);
    check_a();
    assert_eq!(
        repo.text(&["--git-dir", &a, "rev-parse", "refs/heads/main"]),
        next
    );
    assert_eq!(
        repo.text(&["--git-dir", &b, "rev-parse", "refs/heads/main"]),
        base
    );
}

#[test]
fn push_observation_never_follows_http_redirects_and_omits_raw_errors() {
    let repo = TempRepo::new();
    repo.commit_file("file", "one", "one");
    let redirect = TcpListener::bind("127.0.0.1:0").unwrap();
    redirect.set_nonblocking(true).unwrap();
    let destination = redirect.local_addr().unwrap();
    let origin = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = origin.local_addr().unwrap();
    let url = format!("http://{address}/origin");
    repo.git(&["remote", "add", "origin", &url]);
    config(&repo, "http.followRedirects", "true");
    config(&repo, &format!("http.{url}.followRedirects"), "true");
    let session = Session::default();
    let preview = session
        .preview(&repo, request("refs/heads/main", Mode::Normal))
        .unwrap();
    let response = format!(
        "HTTP/1.1 302 Found\r\nLocation: http://{destination}/secret\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
    );
    let (request, result) = one_http_response(origin, &response, || {
        session.observe(&repo, &preview.preview_token)
    });
    assert!(request.starts_with("GET /origin/info/refs?service=git-upload-pack "));
    assert!(matches!(
        result,
        Err(Issue::RemoteUnknown { .. }) | Err(Issue::SecurityRefusal { .. })
    ));
    let error = serde_json::to_string(&result.err().unwrap()).unwrap();
    assert!(!error.contains("secret"));
    assert!(matches!(redirect.accept(), Err(error) if error.kind() == ErrorKind::WouldBlock));
}

#[test]
fn credential_helper_is_frozen_and_its_stderr_stays_private() {
    let repo = TempRepo::new();
    repo.commit_file("file", "one", "one");
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/origin", server.local_addr().unwrap());
    repo.git(&["remote", "add", "origin", &url]);
    config(&repo, "credential.helper", "");
    let helper = "!f() { echo invoked >.git/helper-a; echo helper-secret >&2; }; f";
    repo.git(&["config", "--add", "credential.helper", helper]);
    let intent = Intent::read(&repo.path, request("refs/heads/main", Mode::Normal)).unwrap();
    repo.git(&["config", "--replace-all", "credential.helper", ""]);
    repo.git(&[
        "config",
        "--add",
        "credential.helper",
        "!f() { echo invoked >.git/helper-b; }; f",
    ]);
    let response = "HTTP/1.1 401 Unauthorized\r\nWWW-Authenticate: Basic realm=probe\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
    let session = Session::default();
    let (_, result) = one_http_response(server, response, || {
        observe_ref(&intent, &session.context())
    });
    let rejected = result.err().unwrap();
    assert!(repo.path.join(".git/helper-a").exists());
    assert!(!repo.path.join(".git/helper-b").exists());
    assert!(matches!(
        rejected,
        Issue::RemoteUnknown {
            reason: UnknownReason::Authentication
        }
    ));
    assert!(
        !serde_json::to_string(&rejected)
            .unwrap()
            .contains("helper-secret")
    );
}

#[test]
fn worktree_push_url_is_captured_with_the_worktree_identity() {
    let repo = TempRepo::new();
    repo.commit_file("file", "one", "one");
    let tmp = TempDir::new("gm98-linked");
    let a = bare(&repo, &tmp, "A.git");
    let b = bare(&repo, &tmp, "B.git");
    let worktree = tmp.0.join("linked");
    repo.git(&["remote", "add", "origin", &b]);
    config(&repo, "extensions.worktreeConfig", "true");
    repo.git(&[
        "worktree",
        "add",
        "--quiet",
        "-b",
        "linked",
        worktree.to_str().unwrap(),
    ]);
    crate::execute_ok(
        crate::git_in(
            &worktree,
            &["config", "--worktree", "remote.origin.pushurl", &a],
        ),
        Collect::default(),
    )
    .unwrap();
    let main = || request("refs/heads/main", Mode::Normal);
    let intent = Intent::read(&worktree, main()).unwrap();
    assert_eq!(intent.target.push_url, a);
    assert_eq!(intent.target.source_ref, "refs/heads/linked");
    assert_eq!(Intent::read(&repo.path, main()).unwrap().target.push_url, b);
    assert_ne!(intent.repository.git_dir, intent.repository.common_dir);
    let session = Session::default();
    let observed = observe_ref(&intent, &session.context()).unwrap();
    assert!(matches!(observed, RemoteRef::Present { .. }));
    assert_eq!(
        analyze_graph(&intent.repository, &intent.target.source_id, &observed)
            .unwrap()
            .remote_is_ancestor,
        Some(true)
    );
}

#[test]
fn observation_and_confirmation_bind_full_snapshot_and_exact_remote_ref() {
    let repo = TempRepo::new();
    repo.commit_file("file", "one", "one");
    let tmp = TempDir::new("gm98-snapshots");
    let path = bare(&repo, &tmp, "remote.git");
    let base = repo.text(&["rev-parse", "HEAD"]);
    repo.git(&[
        "--git-dir",
        &path,
        "update-ref",
        "refs/heads/prefix/refs/heads/absent",
        &base,
    ]);
    repo.git(&["remote", "add", "origin", "missing-fetch-repository"]);
    config(&repo, "remote.origin.pushurl", &path);
    repo.commit_file("file", "two", "two");
    let session = Session::default();
    let mut request_main = request("refs/heads/main", Mode::Normal);
    request_main.set_upstream = true;
    let preview = session.preview(&repo, request_main.clone()).unwrap();
    assert_eq!(
        preview.target.proposed_tracking_ref.as_deref(),
        Some("refs/remotes/origin/main")
    );
    let other = TempRepo::new();
    assert!(matches!(
        session.observe(&other, &preview.preview_token),
        Err(Issue::SnapshotStale)
    ));
    assert!(matches!(
        session.validate(&repo, &preview.preview_token, None),
        Err(Issue::SnapshotStale)
    ));
    let observed = session.observe(&repo, &preview.preview_token).unwrap();
    assert!(matches!(observed.remote_state, RemoteRef::Present { id } if id == base));
    let Preparation::Confirmable {
        confirmation_token,
        graph,
    } = observed.preparation
    else {
        panic!("expected a confirmation")
    };
    assert_eq!(graph.outgoing_ids, vec![preview.target.source_id.clone()]);
    assert_eq!(graph.remote_is_ancestor, Some(true));
    let confirmation = session.validate(&repo, &confirmation_token, None).unwrap();
    assert_eq!(confirmation.target.refspec, preview.target.refspec);
    assert!(confirmation.target.set_upstream);
    assert!(matches!(
        session.validate(&other, &confirmation_token, None),
        Err(Issue::SnapshotStale)
    ));
    assert!(matches!(
        session.observe(&repo, &preview.preview_token),
        Err(Issue::SnapshotStale)
    ));
    repo.commit_file("file", "three", "three");
    assert!(matches!(
        session.validate(&repo, &confirmation_token, None),
        Err(Issue::SnapshotStale)
    ));

    let preview = session
        .preview(&repo, request("refs/heads/absent", Mode::Normal))
        .unwrap();
    let absent = session.observe(&repo, &preview.preview_token).unwrap();
    assert!(matches!(absent.remote_state, RemoteRef::Absent));
    assert!(
        matches!(absent.preparation, Preparation::Confirmable { graph, .. } if graph.outgoing_count == 3 && graph.total_count == 3)
    );
    let preview = session
        .preview(&repo, request("refs/heads/absent", Mode::ForceWithLease))
        .unwrap();
    assert!(matches!(
        session
            .observe(&repo, &preview.preview_token)
            .unwrap()
            .preparation,
        Preparation::SecurityRefusal { .. }
    ));

    let preview = session.preview(&repo, request_main.clone()).unwrap();
    config(&repo, "remote.origin.pushurl", "missing-push-repository");
    assert!(matches!(
        session.observe(&repo, &preview.preview_token),
        Err(Issue::SnapshotStale)
    ));
    let preview = session.preview(&repo, request_main).unwrap();
    assert!(matches!(
        session.observe(&repo, &preview.preview_token),
        Err(Issue::RemoteUnknown { .. })
    ));
}

#[test]
fn force_confirmation_requires_exact_name_and_normal_refuses_divergence() {
    let repo = TempRepo::new();
    repo.commit_file("file", "one", "one");
    let base = repo.text(&["rev-parse", "HEAD"]);
    repo.commit_file("file", "two", "two");
    let lost = repo.text(&["rev-parse", "HEAD"]);
    let tmp = TempDir::new("gm98-force");
    let path = bare(&repo, &tmp, "remote.git");
    repo.git(&["reset", "--hard", &base]);
    repo.commit_file("file", "other", "other");
    let outgoing = repo.text(&["rev-parse", "HEAD"]);
    repo.git(&["remote", "add", "origin", &path]);
    let session = Session::default();
    let main = |mode| request("refs/heads/main", mode);
    let normal = session.preview(&repo, main(Mode::Normal)).unwrap();
    let refused = session.observe(&repo, &normal.preview_token).unwrap();
    assert!(
        matches!(refused.preparation, Preparation::SecurityRefusal { graph: Some(graph), .. } if graph.lost_ids == [lost.clone()])
    );
    let force = session.preview(&repo, main(Mode::ForceWithLease)).unwrap();
    let observed = session.observe(&repo, &force.preview_token).unwrap();
    let Preparation::Confirmable {
        confirmation_token,
        graph,
    } = observed.preparation
    else {
        panic!("expected a confirmation")
    };
    assert_eq!(graph.outgoing_ids, [outgoing]);
    assert_eq!(graph.lost_ids, [lost]);
    assert_eq!(graph.total_count, 2);
    for wrong in [None, Some("refs/heads/main"), Some("main "), Some("Main")] {
        assert!(matches!(
            session.validate(&repo, &confirmation_token, wrong),
            Err(Issue::ConfirmationMismatch)
        ));
    }
    assert!(
        session
            .validate(&repo, &confirmation_token, Some("main"))
            .is_ok()
    );
    session.preview(&repo, main(Mode::Normal)).unwrap();
    assert!(matches!(
        session.validate(&repo, &confirmation_token, Some("main")),
        Err(Issue::SnapshotStale)
    ));
}

#[test]
fn graph_analysis_ignores_replace_and_refuses_grafts_shallow_and_missing_objects() {
    let repo = TempRepo::new();
    repo.commit_file("file", "one", "one");
    let base = repo.text(&["rev-parse", "HEAD"]);
    repo.commit_file("file", "two", "two");
    let next = repo.text(&["rev-parse", "HEAD"]);
    let repository = Repository::read(&repo.path).unwrap();
    let analyze = |source: &str, id: &str| {
        analyze_graph(
            &repository,
            source,
            &RemoteRef::Present { id: id.to_owned() },
        )
    };
    let forward = analyze(&next, &base).unwrap();
    assert_eq!(forward.remote_is_ancestor, Some(true));
    assert_eq!(forward.outgoing_ids, std::slice::from_ref(&next));
    assert_eq!(forward.lost_count, 0);
    repo.git(&["replace", &next, &base]);
    let rewind = analyze(&base, &next).unwrap();
    assert_eq!(rewind.remote_is_ancestor, Some(false));
    assert_eq!(rewind.lost_ids, std::slice::from_ref(&next));
    assert!(analyze(&base, &"0".repeat(base.len())).is_err());
    let grafts = repo.path.join(".git/info/grafts");
    std::fs::write(&grafts, "").unwrap();
    assert!(analyze(&base, &next).is_err());
    std::fs::remove_file(grafts).unwrap();
    std::fs::write(repo.path.join(".git/shallow"), format!("{base}\n")).unwrap();
    assert!(analyze(&base, &next).is_err());
}

#[test]
fn graph_analysis_never_fetches_missing_promisor_objects() {
    let repo = TempRepo::new();
    repo.commit_file("local", "local", "local");
    let source = repo.text(&["rev-parse", "HEAD"]);
    let other = TempRepo::new();
    other.commit_file("remote", "remote", "remote");
    let missing = other.text(&["rev-parse", "HEAD"]);
    repo.git(&["remote", "add", "promisor", other.path.to_str().unwrap()]);
    config(&repo, "remote.promisor.promisor", "true");
    config(&repo, "remote.promisor.partialclonefilter", "blob:none");
    config(&repo, "extensions.partialClone", "promisor");
    let repository = Repository::read(&repo.path).unwrap();
    let loose = repo
        .path
        .join(".git/objects")
        .join(&missing[..2])
        .join(&missing[2..]);
    assert!(analyze_graph(&repository, &source, &RemoteRef::Present { id: missing }).is_err());
    assert!(!loose.exists());
    let pack_dir = repo.path.join(".git/objects/pack");
    assert!(std::fs::read_dir(pack_dir).unwrap().next().is_none());
}
