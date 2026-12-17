use super::*;
use crate::{regression_tests::TempRepo, test_dirs::TempDir};
use std::{
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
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
            Preparation::AlreadyPublished => panic!("already published"),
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

fn second_clone(repo: &TempRepo, temp: &TempDir, server: &str) -> String {
    let path = temp.0.join("other");
    let path = path.to_str().unwrap();
    repo.git(&["clone", "--quiet", server, path]);
    repo.git(&["-C", path, "config", "user.name", "Other"]);
    repo.git(&["-C", path, "config", "user.email", "other@example.invalid"]);
    repo.git(&["-C", path, "config", "commit.gpgsign", "false"]);
    path.to_owned()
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
            let request = read_http_headers(&mut BufReader::new(&client));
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
    let submodule = TempRepo::new();
    submodule.commit_file("nested-file", "base", "base");
    let submodule_server = bare(&submodule, &tmp, "submodule.git");
    let submodule_base = submodule.text(&["rev-parse", "HEAD"]);
    repo.git(&[
        "-c",
        "protocol.file.allow=always",
        "submodule",
        "add",
        "--quiet",
        &submodule_server,
        "nested",
    ]);
    repo.git(&[
        "-C",
        "nested",
        "-c",
        "user.name=Nested",
        "-c",
        "user.email=nested@example.invalid",
        "-c",
        "commit.gpgsign=false",
        "commit",
        "--quiet",
        "--allow-empty",
        "-m",
        "Unpublished submodule commit",
    ]);
    repo.git(&["add", "nested"]);
    repo.commit_file("file", "next", "next");
    let next = repo.text(&["rev-parse", "HEAD"]);
    repo.git(&["tag", "-a", "do-not-send", "-m", "tag"]);
    config(&repo, "push.followTags", "true");
    config(&repo, "push.negotiate", "true");
    config(&repo, "push.pushOption", "unexpected");
    config(&repo, "push.autoSetupRemote", "true");
    config(&repo, "push.default", "matching");
    config(&repo, "push.recurseSubmodules", "on-demand");
    config(&repo, "remote.origin.receivepack", "invalid-receive-pack");
    config(&repo, "remote.origin.push", "+refs/heads/*:refs/heads/*");
    repo.git(&["branch", "keep-local"]);
    repo.git(&[
        "--git-dir",
        &server,
        "update-ref",
        "refs/heads/keep-remote",
        &base,
    ]);
    repo.write("file", "stashed");
    repo.git(&["stash", "push", "--quiet", "-m", "keep stash"]);
    repo.write("file", "dirty");
    let index = std::fs::read(repo.path.join(".git/index")).unwrap();
    let local_refs = repo.text(&[
        "for-each-ref",
        "--format=%(refname) %(objectname)",
        "refs/heads",
        "refs/tags",
        "refs/stash",
    ]);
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
    let config_bytes = std::fs::read(repo.path.join(".git/config")).unwrap();
    let branch_reflog = std::fs::read(repo.path.join(".git/logs/refs/heads/main")).unwrap();
    let session = Session::default();
    let main = || request("refs/heads/main", Mode::Normal);
    let token = session.confirmation(&repo, main());
    let result = session.push(&repo, &token, None).unwrap();
    assert_eq!(result["outcome"], "fast_forwarded", "{result}");
    assert_eq!(result["tracking"]["state"], "updated");
    assert!(result["upstream"].is_null());
    assert_eq!(repo.text(&["rev-parse", "refs/remotes/origin/main"]), next);
    assert_eq!(
        repo.text(&[
            "--git-dir",
            &server,
            "for-each-ref",
            "--format=%(refname) %(objectname)"
        ]),
        format!("refs/heads/keep-remote {base}\nrefs/heads/main {next}")
    );
    assert_eq!(
        repo.text(&[
            "for-each-ref",
            "--format=%(refname) %(objectname)",
            "refs/heads",
            "refs/tags",
            "refs/stash"
        ]),
        local_refs
    );
    assert_eq!(std::fs::read(repo.path.join(".git/index")).unwrap(), index);
    assert_eq!(
        std::fs::read(repo.path.join(".git/logs/refs/heads/main")).unwrap(),
        branch_reflog
    );
    assert_eq!(
        submodule.text(&[
            "--git-dir",
            &submodule_server,
            "rev-parse",
            "refs/heads/main"
        ]),
        submodule_base
    );
    assert_eq!(
        std::fs::read(repo.path.join(".git/config")).unwrap(),
        config_bytes
    );
    assert_eq!(
        std::fs::read_to_string(repo.path.join("file")).unwrap(),
        "dirty"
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
    config(
        &repo,
        "remote.origin.fetch",
        "+refs/heads/*:refs/remotes/origin/custom/*",
    );
    let other = second_clone(&repo, &tmp, &server);
    let source = repo.text(&["rev-parse", "HEAD"]);
    let mut request = request("refs/heads/topic", Mode::Normal);
    request.set_upstream = true;
    let session = Session::default();
    let token = session.confirmation(&repo, request.clone());
    // This also exercises Git's equality-before-lease shortcut.
    repo.git(&[
        "-C",
        &other,
        "push",
        "--quiet",
        "origin",
        "HEAD:refs/heads/topic",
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
    let token = session.confirmation(&repo, request.clone());
    repo.git(&[
        "-C",
        &other,
        "commit",
        "--quiet",
        "--allow-empty",
        "-m",
        "other source",
    ]);
    let other_oid = repo.text(&["-C", &other, "rev-parse", "HEAD"]);
    repo.git(&[
        "-C",
        &other,
        "push",
        "--quiet",
        "origin",
        "HEAD:refs/heads/topic",
    ]);
    assert_eq!(
        session.push(&repo, &token, None).unwrap()["outcome"],
        "lease_stale"
    );
    assert_eq!(
        repo.text(&["--git-dir", &server, "rev-parse", "refs/heads/topic"]),
        other_oid
    );
    repo.git(&["--git-dir", &server, "update-ref", "-d", "refs/heads/topic"]);
    let mut without_upstream = request.clone();
    without_upstream.set_upstream = false;
    without_upstream.destination = "refs/heads/no-upstream".to_owned();
    let token = session.confirmation(&repo, without_upstream);
    let result = session.push(&repo, &token, None).unwrap();
    assert_eq!(result["outcome"], "published");
    assert!(result["upstream"].is_null());
    let token = session.confirmation(&repo, request);
    let result = session.push(&repo, &token, None).unwrap();
    assert_eq!(result["outcome"], "published", "{result}");
    assert_eq!(
        result["upstream"]["refname"], "refs/remotes/origin/custom/topic",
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
    repo.git(&["fetch", "--quiet", "origin"]);
    repo.git(&["branch", "--set-upstream-to=origin/main", "main"]);
    let before = repo.text(&["show-ref", "--verify", "refs/remotes/origin/main"]);
    config(&repo, "remote.origin.pushurl", &a);
    let session = Session::default();
    let mut request = request("refs/heads/published", Mode::Normal);
    request.set_upstream = true;
    let preview = serde_json::to_value(session.preview(&repo, request.clone()).unwrap()).unwrap();
    assert_eq!(
        preview["upstream_unavailable_reason"],
        "fetch_destination_not_shared"
    );
    assert!(preview["proposed_tracking_ref"].is_null());
    let token = session.confirmation(&repo, request);
    let result = session.push(&repo, &token, None).unwrap();
    assert_eq!(result["outcome"], "published", "{result}");
    assert_eq!(result["tracking"]["state"], "skipped");
    assert_eq!(result["upstream"]["state"], "skipped");
    assert_eq!(
        result["upstream_unavailable_reason"],
        "fetch_destination_not_shared"
    );
    assert!(
        !repo
            .run(&["show-ref", "--verify", "refs/remotes/origin/published"])
            .status
            .success()
    );
    assert_eq!(
        repo.text(&["config", "--get", "branch.main.remote"]),
        "origin"
    );
    assert_eq!(
        repo.text(&["config", "--get", "branch.main.merge"]),
        "refs/heads/main"
    );
    assert_eq!(
        repo.text(&["show-ref", "--verify", "refs/remotes/origin/main"]),
        before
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
    let token = session.confirmation(&repo, request.clone());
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

    std::fs::remove_file(repo.path.join(".git/hooks/reference-transaction")).unwrap();
    hook(
        &repo.path.join(".git/hooks/pre-push"),
        "#!/bin/sh\n: > .git/config.lock\n",
    );
    request.destination = "refs/heads/topic-lock".to_owned();
    let token = session.confirmation(&repo, request);
    let result = session.push(&repo, &token, None).unwrap();
    assert_eq!(result["outcome"], "published");
    assert_eq!(result["tracking"]["state"], "updated");
    assert_eq!(result["upstream"]["state"], "unconfirmed");
    assert!(
        !repo
            .run(&["config", "--get", "branch.main.remote"])
            .status
            .success()
    );
    std::fs::remove_file(repo.path.join(".git/config.lock")).unwrap();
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
    let fetch = state.0.fetches.start("fetch-test").unwrap();
    assert!(state.0.fetches.start_push("push-test").is_err());
    drop(fetch);
    let pull = state.0.fetches.start_pull("pull-test").unwrap();
    assert!(state.0.fetches.start_push("push-test").is_err());
    drop(pull);
    assert!(state.0.fetches.start_push("push-test").is_ok());
}

#[test]
fn force_with_lease_requires_exact_confirmation_and_refuses_a_moved_ref() {
    let repo = TempRepo::new();
    repo.commit_file("file", "base", "base");
    let base = repo.text(&["rev-parse", "HEAD"]);
    repo.commit_file("file", "to replace", "old");
    let tmp = TempDir::new("gm98-force-product");
    let server = bare(&repo, &tmp, "server.git");
    let other = second_clone(&repo, &tmp, &server);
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
    repo.git(&[
        "-C",
        &other,
        "commit",
        "--quiet",
        "--allow-empty",
        "-m",
        "remote change",
    ]);
    repo.git(&[
        "-C",
        &other,
        "push",
        "--quiet",
        "origin",
        "HEAD:refs/heads/main",
    ]);
    let moved = repo.text(&["-C", &other, "rev-parse", "HEAD"]);
    repo.git(&["fetch", "--quiet", "origin"]);
    assert_eq!(repo.text(&["rev-parse", "refs/remotes/origin/main"]), moved);
    assert_eq!(
        session.push(&repo, &token, Some("main")).unwrap()["outcome"],
        "lease_stale"
    );
    assert_eq!(
        repo.text(&["--git-dir", &server, "rev-parse", "refs/heads/main"]),
        moved
    );
    let token = session.confirmation(&repo, force());
    repo.git(&["--git-dir", &server, "update-ref", "-d", "refs/heads/main"]);
    assert_eq!(
        session.push(&repo, &token, Some("main")).unwrap()["outcome"],
        "lease_stale"
    );
    assert!(
        !repo
            .run(&[
                "--git-dir",
                &server,
                "show-ref",
                "--verify",
                "refs/heads/main"
            ])
            .status
            .success()
    );
    repo.git(&["--git-dir", &server, "update-ref", "refs/heads/main", &base]);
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
    let main = || {
        let mut request = request("refs/heads/main", Mode::Normal);
        request.set_upstream = true;
        request
    };
    let pre_push = repo.path.join(".git/hooks/pre-push");
    let remote_ready = Path::new(&destination).join("ready");
    for (script, ready) in [
        (pre_push.clone(), repo.path.join("ready")),
        (
            Path::new(&destination).join("hooks/pre-receive"),
            remote_ready.clone(),
        ),
    ] {
        hook(&script, "#!/bin/sh\n: > ready\nsleep 30\nexit 1\n");
        let token = session.confirmation(&repo, main());
        let report = interrupt_push(&session, &repo, &token, &ready);
        assert_eq!(report["outcome"], "remote_unknown");
        assert_eq!(report["unknown_reason"], "cancelled");
        let token = report["verification_token"].as_str().unwrap();
        let check = recheck(
            &repo.path,
            token,
            "recheck",
            &session.context(),
            &session.pending,
        )
        .unwrap();
        assert_eq!(
            serde_json::to_value(check).unwrap()["comparison"],
            "matches_previous"
        );
        std::fs::remove_file(script).unwrap();
        std::fs::remove_file(ready).unwrap();
    }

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
    let report = interrupt_push(&session, &repo, &token, &remote_ready);
    assert_eq!(report["outcome"], "remote_unknown", "{report}");
    assert_eq!(report["unknown_reason"], "cancelled");
    let token = report["verification_token"].as_str().unwrap();
    repo.git(&["remote", "set-url", "origin", &alternate]);
    let head = Path::new(&destination).join("HEAD");
    let unavailable_head = head.with_file_name("HEAD.unavailable");
    std::fs::rename(&head, &unavailable_head).unwrap();
    assert!(matches!(
        recheck(
            &repo.path,
            token,
            "unavailable",
            &session.context(),
            &session.pending
        ),
        Err(Issue::RemoteUnknown { .. })
    ));
    std::fs::rename(unavailable_head, head).unwrap();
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
    assert!(
        !repo
            .run(&["config", "--get", "branch.main.remote"])
            .status
            .success()
    );
}

fn interrupt_push(
    session: &Session,
    repo: &TempRepo,
    token: &str,
    ready: &Path,
) -> serde_json::Value {
    let report = std::thread::scope(|scope| {
        let push = scope.spawn(|| session.push(repo, token, None).unwrap());
        let deadline = std::time::Instant::now() + Duration::from_secs(40);
        while !ready.is_file() && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(25));
        }
        let mutation_available = session.mutation.try_lock().is_ok();
        session.cancel.store(true, Ordering::Relaxed);
        assert!(ready.is_file(), "fixture did not reach {}", ready.display());
        assert!(mutation_available);
        push.join().unwrap()
    });
    session.cancel.store(false, Ordering::Relaxed);
    report
}

#[test]
fn http_push_can_be_interrupted_after_the_pack_request_starts() {
    interrupted_http_push(false);
}

/// `tag`: publish a new annotated tag (GM-103) instead of the branch.
fn interrupted_http_push(tag: bool) {
    let repo = TempRepo::new();
    repo.commit_file("file", "base", "base");
    let tmp = TempDir::new("gm98-http-push");
    let bare = bare(&repo, &tmp, "server.git");
    let upload = smart_advertisement(&repo, &bare, "upload-pack");
    let receive = smart_advertisement(&repo, &bare, "receive-pack");
    repo.commit_file("file", "next", "next");
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!(
        "http://target-user-secret@{}/target-path-secret",
        listener.local_addr().unwrap()
    );
    repo.git(&["remote", "add", "origin", &url]);
    config(&repo, "credential.helper", "");
    let session = Session::default();
    let preview = if tag {
        repo.git(&["tag", "-a", "http-tag", "-m", "over HTTP"]);
        session.tag_preview(&repo, "origin", "refs/tags/http-tag")
    } else {
        session.preview(&repo, request("refs/heads/main", Mode::Normal))
    }
    .unwrap();
    let (_, observation) = one_http_response(listener.try_clone().unwrap(), &upload, || {
        session.observe(&repo, &preview.preview_token)
    });
    let observation = observation.unwrap();
    let Preparation::Confirmable {
        confirmation_token, ..
    } = &observation.preparation
    else {
        panic!("HTTP observation was not confirmable");
    };
    let mut events = Vec::new();
    let report = std::thread::scope(|scope| {
        let server = scope.spawn(|| {
            let mut connection = accept_http(&listener);
            let request = read_http_headers(&mut BufReader::new(&connection));
            assert!(request.contains("service=git-receive-pack"), "{request}");
            connection.write_all(receive.as_bytes()).unwrap();
            drop(connection);
            let connection = accept_http(&listener);
            let mut request = BufReader::new(&connection);
            assert!(read_http_headers(&mut request).starts_with("POST "));
            request.read_exact(&mut [0]).unwrap();
            session.cancel.store(true, Ordering::Relaxed);
            // Hold the response until Git closes the transfer.
            let _ = request.read_to_end(&mut Vec::new());
        });
        let context = fetch::Context {
            stall: Duration::from_secs(20),
            ..session.context()
        };
        let report = confirmed_push(
            &repo.path,
            confirmation_token,
            None,
            "transfer-test",
            &context,
            &session.pending,
            &mut |event| events.push(serde_json::to_value(event).unwrap()),
        )
        .unwrap();
        assert!(
            server.join().is_ok(),
            "{}",
            serde_json::to_value(&report).unwrap()
        );
        report
    });
    let report = serde_json::to_value(report).unwrap();
    assert_eq!(report["outcome"], "remote_unknown");
    assert_eq!(report["unknown_reason"], "cancelled");
    assert!(events.iter().any(|event| event["phase"] == "transferring"));
    assert_eq!(events.last().unwrap()["phase"], "finished");
    let ipc = serde_json::to_string(&(preview, observation, report, events)).unwrap();
    assert!(
        !ipc.contains("target-user-secret") && !ipc.contains("target-path-secret"),
        "{ipc}"
    );
}

fn smart_advertisement(repo: &TempRepo, bare: &str, service: &str) -> String {
    let advertised = repo.git(&[service, "--stateless-rpc", "--advertise-refs", bare]);
    let advertised = std::str::from_utf8(&advertised.stdout).unwrap();
    let service_line = format!("# service=git-{service}\n");
    let prelude = format!("{:04x}{service_line}0000", service_line.len() + 4);
    format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/x-git-{service}-advertisement\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{prelude}{advertised}",
        prelude.len() + advertised.len()
    )
}

fn accept_http(listener: &TcpListener) -> TcpStream {
    listener.set_nonblocking(true).unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    loop {
        match listener.accept() {
            Ok((connection, _)) => {
                connection.set_nonblocking(false).unwrap();
                connection
                    .set_read_timeout(Some(Duration::from_secs(10)))
                    .unwrap();
                return connection;
            }
            Err(error)
                if error.kind() == ErrorKind::WouldBlock
                    && std::time::Instant::now() < deadline =>
            {
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(error) => panic!("HTTP fixture did not receive a connection: {error}"),
        }
    }
}

fn read_http_headers(reader: &mut impl BufRead) -> String {
    let mut line = String::new();
    reader.read_line(&mut line).unwrap();
    let mut header = String::new();
    loop {
        header.clear();
        if reader.read_line(&mut header).unwrap() == 0 || header == "\r\n" {
            return line;
        }
    }
}

#[test]
fn normal_push_refuses_unborn_detached_and_missing_remote_history() {
    let repo = TempRepo::new();
    let session = Session::default();
    let main = || request("refs/heads/main", Mode::Normal);
    assert!(matches!(
        session.preview(&repo, main()),
        Err(Issue::SecurityRefusal { .. })
    ));
    repo.commit_file("file", "base", "base");
    let tmp = TempDir::new("gm98-unavailable-commit");
    let server = bare(&repo, &tmp, "server.git");
    let other = second_clone(&repo, &tmp, &server);
    repo.git(&["remote", "add", "origin", &server]);
    repo.git(&["switch", "--detach"]);
    assert!(matches!(
        session.preview(&repo, main()),
        Err(Issue::SecurityRefusal { .. })
    ));
    repo.git(&["switch", "main"]);
    repo.git(&[
        "-C",
        &other,
        "commit",
        "--quiet",
        "--allow-empty",
        "-m",
        "remote only",
    ]);
    repo.git(&[
        "-C",
        &other,
        "push",
        "--quiet",
        "origin",
        "HEAD:refs/heads/main",
    ]);
    let remote_id = repo.text(&["-C", &other, "rev-parse", "HEAD"]);
    let preview = session.preview(&repo, main()).unwrap();
    let obs = session.observe(&repo, &preview.preview_token).unwrap();
    assert!(matches!(obs.remote_state, RemoteRef::Present { id } if id == remote_id));
    assert!(matches!(
        obs.preparation,
        Preparation::SecurityRefusal { graph: None, .. }
    ));
    assert!(!repo.run(&["cat-file", "-e", &remote_id]).status.success());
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
        ("push.gpgSign", "true"),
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
    assert!(preview.target.proposed_tracking_ref.is_none());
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
        graph: Some(graph),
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
        matches!(absent.preparation, Preparation::Confirmable { graph: Some(graph), .. } if graph.outgoing_count == 3 && graph.total_count == 3)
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
        graph: Some(graph),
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

#[path = "push_tag_tests.rs"]
mod tag_publication;
