//! GM-103: tag publication through the GM-98 transport. Real bare repositories,
//! second clones and object ids; nothing is mocked.
use super::*;

impl Session {
    pub(super) fn tag_preview(
        &self,
        repo: &TempRepo,
        remote: &str,
        refname: &str,
    ) -> Result<LocalPreview, Issue> {
        self.pending
            .lock()
            .unwrap()
            .tag_preview(&repo.path, remote, refname)
    }

    fn tag_observation(&self, repo: &TempRepo, refname: &str) -> RemoteObservation {
        let preview = self.tag_preview(repo, "origin", refname).unwrap();
        self.observe(repo, &preview.preview_token).unwrap()
    }

    fn tag_confirmation(&self, repo: &TempRepo, refname: &str) -> String {
        match self.tag_observation(repo, refname).preparation {
            Preparation::Confirmable {
                confirmation_token,
                graph: None,
            } => confirmation_token,
            other => panic!("{}", serde_json::to_value(other).unwrap()),
        }
    }
}

fn refs(repo: &TempRepo, git_dir: Option<&str>) -> String {
    let format = ["for-each-ref", "--format=%(refname) %(objectname)"];
    match git_dir {
        Some(git_dir) => repo.text(&[&["--git-dir", git_dir][..], &format].concat()),
        None => repo.text(&format),
    }
}

fn remote_id(repo: &TempRepo, server: &str, refname: &str) -> Option<String> {
    let output = repo.run(&[
        "--git-dir",
        server,
        "rev-parse",
        "--verify",
        "--quiet",
        refname,
    ]);
    output
        .status
        .success()
        .then(|| String::from_utf8(output.stdout).unwrap().trim().to_owned())
}

#[test]
fn tag_publication_sends_only_the_exact_lightweight_and_signed_tag_objects() {
    let repo = TempRepo::new();
    repo.commit_file("file", "base", "base");
    let tmp = TempDir::new("gm103-tag-publish");
    let server = bare(&repo, &tmp, "server.git");
    repo.git(&["remote", "add", "origin", &server]);
    repo.commit_file("file", "next", "unpublished branch commit");
    let next = repo.text(&["rev-parse", "HEAD"]);
    repo.git(&["tag", "light"]);
    let key = tmp.0.join("signing-key");
    let keygen = std::process::Command::new("ssh-keygen")
        .args(["-q", "-t", "ed25519", "-N", "", "-C", "gm103", "-f"])
        .arg(&key)
        .output()
        .expect("ssh-keygen is required for the ephemeral signing key");
    assert!(keygen.status.success(), "{keygen:?}");
    let public = key.with_extension("pub");
    config(&repo, "gpg.format", "ssh");
    config(&repo, "user.signingKey", public.to_str().unwrap());
    repo.git(&["tag", "-s", "signed", "-m", "GM-103 signed tag"]);
    repo.git(&["tag", "-a", "not-sent", "-m", "stays local"]);
    for (key, value) in [
        ("push.followTags", "true"),
        ("push.pushOption", "unexpected"),
        ("push.default", "matching"),
        ("remote.origin.push", "+refs/heads/*:refs/heads/*"),
        ("remote.origin.mirror", "false"),
    ] {
        config(&repo, key, value);
    }
    repo.git(&[
        "--git-dir",
        &server,
        "config",
        "receive.advertisePushOptions",
        "true",
    ]);
    hook(
        &Path::new(&server).join("hooks/pre-receive"),
        "#!/bin/sh\nprintf '%s' \"${GIT_PUSH_OPTION_COUNT:-none}\" > push-options\ncat >> received\n",
    );
    hook(
        &repo.path.join(".git/hooks/pre-push"),
        "#!/bin/sh\ncat > hook-input\n",
    );
    let local_refs = refs(&repo, None);
    let config_bytes = std::fs::read(repo.path.join(".git/config")).unwrap();
    let server_before = refs(&repo, Some(server.as_str()));
    let session = Session::default();
    let zero = "0".repeat(next.len());
    for name in ["light", "signed"] {
        let refname = format!("refs/tags/{name}");
        let id = repo.text(&["rev-parse", &refname]);
        let token = session.tag_confirmation(&repo, &refname);
        let confirmation = session.validate(&repo, &token, None).unwrap();
        assert_eq!(confirmation.target.refspec, format!("{id}:{refname}"));
        assert_eq!(confirmation.target.destination, refname);
        let mut events = Vec::new();
        let report = confirmed_push(
            &repo.path,
            &token,
            None,
            "tag-publish",
            &session.context(),
            &session.pending,
            &mut |event| events.push(serde_json::to_value(event).unwrap()),
        )
        .unwrap();
        let report = serde_json::to_value(report).unwrap();
        assert_eq!(report["outcome"], "published", "{report}");
        assert_eq!(report["tag"]["name"], name);
        assert_eq!(report["expected_remote"]["state"], "absent");
        assert!(report["tracking"].is_null() && report["upstream"].is_null());
        let phases: Vec<_> = events.iter().map(|event| event["phase"].clone()).collect();
        assert_eq!(phases, ["preparing", "transferring", "finished"]);
        assert_eq!(
            remote_id(&repo, &server, &refname).as_deref(),
            Some(id.as_str())
        );
        assert_eq!(
            std::fs::read_to_string(repo.path.join("hook-input"))
                .unwrap()
                .trim(),
            format!("{id} {id} {refname} {zero}")
        );
        assert!(matches!(
            session.push(&repo, &token, None),
            Err(Issue::SnapshotStale)
        ));
    }
    let signed = repo.text(&["rev-parse", "refs/tags/signed"]);
    assert_eq!(repo.text(&["cat-file", "-t", &signed]), "tag");
    assert_ne!(signed, next);
    // The remote holds the very same signed tag object, not its commit or a rewritten tag.
    assert_eq!(
        repo.git(&["--git-dir", &server, "cat-file", "tag", &signed])
            .stdout,
        repo.git(&["cat-file", "tag", &signed]).stdout
    );
    assert_eq!(
        repo.text(&[
            "--git-dir",
            &server,
            "rev-parse",
            "refs/tags/signed^{commit}"
        ]),
        next
    );
    let signers = tmp.0.join("allowed-signers");
    let public_key = std::fs::read_to_string(&public).unwrap();
    std::fs::write(
        &signers,
        format!("gitmiro-test@example.invalid {public_key}"),
    )
    .unwrap();
    repo.git(&[
        "-c",
        &format!("gpg.ssh.allowedSignersFile={}", signers.to_str().unwrap()),
        "--git-dir",
        &server,
        "tag",
        "-v",
        "signed",
    ]);
    let mut expected: Vec<_> = server_before.lines().map(str::to_owned).collect();
    expected.push(format!("refs/tags/light {next}"));
    expected.push(format!("refs/tags/signed {signed}"));
    expected.sort();
    assert_eq!(refs(&repo, Some(server.as_str())), expected.join("\n"));
    assert_eq!(
        std::fs::read_to_string(Path::new(&server).join("received"))
            .unwrap()
            .lines()
            .count(),
        2
    );
    assert!(matches!(
        std::fs::read_to_string(Path::new(&server).join("push-options"))
            .unwrap()
            .as_str(),
        "none" | "0"
    ));
    assert_eq!(refs(&repo, None), local_refs);
    assert_eq!(
        std::fs::read(repo.path.join(".git/config")).unwrap(),
        config_bytes
    );
}

#[test]
fn existing_remote_tags_are_reported_or_refused_without_any_push() {
    let repo = TempRepo::new();
    repo.commit_file("file", "base", "base");
    let tmp = TempDir::new("gm103-tag-existing");
    let server = bare(&repo, &tmp, "server.git");
    repo.git(&["remote", "add", "origin", &server]);
    let other = second_clone(&repo, &tmp, &server);
    repo.git(&["tag", "-a", "same", "-m", "published"]);
    repo.git(&["push", "--quiet", "origin", "refs/tags/same"]);
    // Two different tag objects for the same commit.
    repo.git(&["-C", &other, "tag", "-a", "twin", "-m", "remote object"]);
    repo.git(&["-C", &other, "push", "--quiet", "origin", "refs/tags/twin"]);
    repo.git(&["tag", "-a", "twin", "-m", "local object"]);
    assert_eq!(
        repo.text(&["rev-parse", "refs/tags/twin^{commit}"]),
        repo.text(&["--git-dir", &server, "rev-parse", "refs/tags/twin^{commit}"])
    );
    repo.git(&["-C", &other, "tag", "light"]);
    repo.git(&["-C", &other, "push", "--quiet", "origin", "refs/tags/light"]);
    repo.commit_file("file", "next", "next");
    repo.git(&["tag", "light"]);
    let server_refs = refs(&repo, Some(server.as_str()));
    let session = Session::default();

    let same = session.tag_observation(&repo, "refs/tags/same");
    let id = repo.text(&["rev-parse", "refs/tags/same"]);
    assert!(matches!(&same.remote_state, RemoteRef::Present { id: remote } if *remote == id));
    assert!(matches!(same.preparation, Preparation::AlreadyPublished));
    for name in ["twin", "light"] {
        let refname = format!("refs/tags/{name}");
        let observed = session.tag_observation(&repo, &refname);
        assert!(
            matches!(&observed.remote_state, RemoteRef::Present { id } if *id != repo.text(&["rev-parse", &refname]))
        );
        assert!(matches!(
            observed.preparation,
            Preparation::SecurityRefusal { graph: None, .. }
        ));
    }
    // No confirmation was handed out for any of them.
    assert!(session.pending.lock().unwrap().0.is_none());
    assert_eq!(refs(&repo, Some(server.as_str())), server_refs);
}

#[test]
fn tag_publication_snapshot_is_bound_to_the_tag_the_repository_and_the_transport() {
    let repo = TempRepo::new();
    repo.commit_file("file", "base", "base");
    let base = repo.text(&["rev-parse", "HEAD"]);
    repo.commit_file("file", "next", "next");
    let next = repo.text(&["rev-parse", "HEAD"]);
    let tmp = TempDir::new("gm103-tag-snapshot");
    let server = bare(&repo, &tmp, "A.git");
    let other_server = bare(&repo, &tmp, "B.git");
    repo.git(&["remote", "add", "origin", "missing-fetch-repository"]);
    config(&repo, "remote.origin.pushurl", &format!("{server}-missing"));
    repo.git(&["tag", "v1"]);
    let session = Session::default();
    let v1 = "refs/tags/v1";
    // Local preparation never contacts the (here unreachable) destination.
    let preview = session.tag_preview(&repo, "origin", v1).unwrap();
    assert_eq!(preview.remote_state, "unknown");
    assert_eq!(preview.target.refspec, format!("{next}:{v1}"));
    assert!(matches!(
        session.observe(&repo, &preview.preview_token),
        Err(Issue::RemoteUnknown { .. })
    ));
    config(&repo, "remote.origin.pushurl", &server);

    repo.git(&["symbolic-ref", "refs/tags/symbolic", v1]);
    for (remote, refname) in [
        ("origin", "refs/heads/main"),
        ("origin", "refs/tags/"),
        ("origin", "v1"),
        ("origin", "refs/tags/missing"),
        ("origin", "refs/tags/symbolic"),
        ("origin", "refs/tags/v1/../v1"),
        ("-bad", v1),
        ("missing-remote", v1),
    ] {
        assert!(
            matches!(
                session.tag_preview(&repo, remote, refname),
                Err(Issue::SecurityRefusal { .. })
            ),
            "{remote} {refname}"
        );
    }
    // A tag of a tree is published as is: no commit is imposed.
    repo.git(&["tag", "tree-tag", "HEAD^{tree}"]);
    let tree = session
        .tag_preview(&repo, "origin", "refs/tags/tree-tag")
        .unwrap();
    let tree = serde_json::to_value(&tree.target).unwrap();
    assert_eq!(tree["tag"]["object_type"], "tree");
    assert!(tree["tag"]["commit_id"].is_null());

    let preview = session.tag_preview(&repo, "origin", v1).unwrap();
    assert!(matches!(
        session.observe(&TempRepo::new(), &preview.preview_token),
        Err(Issue::SnapshotStale)
    ));
    repo.git(&["tag", "-f", "v1", &base]);
    assert!(matches!(
        session.observe(&repo, &preview.preview_token),
        Err(Issue::SnapshotStale)
    ));
    repo.git(&["tag", "-f", "v1", &next]);
    let token = session.tag_confirmation(&repo, v1);
    repo.git(&["tag", "-f", "v1", &base]);
    assert!(matches!(
        session.validate(&repo, &token, None),
        Err(Issue::SnapshotStale)
    ));
    repo.git(&["tag", "-f", "v1", &next]);
    let token = session.tag_confirmation(&repo, v1);
    repo.git(&["tag", "-f", "v1", &base]);
    assert!(matches!(
        session.push(&repo, &token, None),
        Err(Issue::SnapshotStale)
    ));
    repo.git(&["tag", "-f", "v1", &next]);
    let token = session.tag_confirmation(&repo, v1);
    repo.git(&["tag", "-d", "v1"]);
    assert!(matches!(
        session.push(&repo, &token, None),
        Err(Issue::SnapshotStale)
    ));
    repo.git(&["tag", "v1", &next]);
    let token = session.tag_confirmation(&repo, v1);
    config(&repo, "remote.origin.pushurl", &other_server);
    assert!(matches!(
        session.push(&repo, &token, None),
        Err(Issue::SnapshotStale)
    ));
    config(&repo, "remote.origin.pushurl", &server);
    let token = session.tag_confirmation(&repo, v1);
    assert!(matches!(
        session.validate(&TempRepo::new(), &token, None),
        Err(Issue::SnapshotStale)
    ));
    // One pending authorization at a time: a branch preview replaces the tag confirmation.
    session
        .preview(&repo, request("refs/heads/main", Mode::Normal))
        .unwrap();
    assert!(matches!(
        session.push(&repo, &token, None),
        Err(Issue::SnapshotStale)
    ));
    assert_eq!(remote_id(&repo, &server, v1), None);
    assert_eq!(remote_id(&repo, &other_server, v1), None);

    let token = session.tag_confirmation(&repo, v1);
    assert_eq!(
        session.push(&repo, &token, None).unwrap()["outcome"],
        "published"
    );
    assert_eq!(remote_id(&repo, &server, v1), Some(next));
    assert!(matches!(
        session.push(&repo, &token, None),
        Err(Issue::SnapshotStale)
    ));
    assert_eq!(remote_id(&repo, &other_server, v1), None);
}

#[test]
fn tag_publication_stays_pinned_when_a_hook_moves_the_tag_and_redirects_the_remote() {
    let repo = TempRepo::new();
    repo.commit_file("file", "base", "base");
    let tmp = TempDir::new("gm103-tag-pinned");
    let a = bare(&repo, &tmp, "A.git");
    let b = bare(&repo, &tmp, "B.git");
    repo.commit_file("file", "next", "next");
    repo.git(&["remote", "add", "origin", "probe:route"]);
    config(&repo, &format!("url.{a}.pushInsteadOf"), "probe:route");
    config(&repo, &format!("url.{b}.insteadOf"), "probe:route");
    repo.git(&["tag", "-a", "release", "-m", "confirmed object"]);
    let confirmed = repo.text(&["rev-parse", "refs/tags/release"]);
    hook(
        &repo.path.join(".git/hooks/pre-push"),
        &format!(
            "#!/bin/sh\nset -eu\ngit tag -f -a release -m moved HEAD~1 >/dev/null\n\
             git config --unset url.{a}.pushInsteadOf\ngit config url.{b}.pushInsteadOf probe:route\ncat > hook-input\n"
        ),
    );
    let session = Session::default();
    let preview = session
        .tag_preview(&repo, "origin", "refs/tags/release")
        .unwrap();
    assert_eq!(preview.target.push_url, a);
    let token = session.tag_confirmation(&repo, "refs/tags/release");
    let report = session.push(&repo, &token, None).unwrap();
    assert_eq!(report["outcome"], "published", "{report}");
    assert_ne!(repo.text(&["rev-parse", "refs/tags/release"]), confirmed);
    assert_eq!(remote_id(&repo, &a, "refs/tags/release"), Some(confirmed));
    assert_eq!(remote_id(&repo, &b, "refs/tags/release"), None);
}

#[test]
fn tag_publication_refuses_ambiguous_or_unsupported_transports_and_hides_secrets() {
    let repo = TempRepo::new();
    repo.commit_file("file", "one", "one");
    repo.git(&["tag", "v1"]);
    repo.git(&["remote", "add", "origin", "https://example.invalid/repo"]);
    let session = Session::default();
    let preview = || session.tag_preview(&repo, "origin", "refs/tags/v1");
    for (key, value) in [
        ("remote.origin.mirror", "true"),
        ("remote.origin.vcs", "helper"),
        ("push.gpgSign", "true"),
        ("push.gpgSign", "if-asked"),
    ] {
        config(&repo, key, value);
        assert!(
            matches!(preview(), Err(Issue::SecurityRefusal { .. })),
            "{key}"
        );
        repo.git(&["config", "--unset", key]);
    }
    for url in ["https://example.invalid/a", "https://example.invalid/b"] {
        repo.git(&["config", "--add", "remote.origin.pushurl", url]);
    }
    assert!(matches!(preview(), Err(Issue::SecurityRefusal { .. })));
    repo.git(&["config", "--unset-all", "remote.origin.pushurl"]);
    config(
        &repo,
        "remote.origin.pushurl",
        "https://user:secret@example.invalid/private-path-secret/repo?token=secret",
    );
    let shown = serde_json::to_string(&preview().unwrap()).unwrap();
    assert!(!shown.contains("secret"), "{shown}");
}

#[test]
fn concurrent_remote_tag_creation_is_never_replaced_or_claimed() {
    let repo = TempRepo::new();
    repo.commit_file("file", "base", "base");
    let tmp = TempDir::new("gm103-tag-race");
    let server = bare(&repo, &tmp, "server.git");
    repo.git(&["remote", "add", "origin", &server]);
    let other = second_clone(&repo, &tmp, &server);
    repo.git(&["tag", "-a", "race", "-m", "local object"]);
    let local = repo.text(&["rev-parse", "refs/tags/race"]);
    let session = Session::default();
    let token = session.tag_confirmation(&repo, "refs/tags/race");
    repo.git(&["-C", &other, "tag", "-a", "race", "-m", "remote object"]);
    repo.git(&["-C", &other, "push", "--quiet", "origin", "refs/tags/race"]);
    let theirs = repo.text(&["-C", &other, "rev-parse", "refs/tags/race"]);
    let report = session.push(&repo, &token, None).unwrap();
    assert_eq!(report["outcome"], "lease_stale", "{report}");
    assert_eq!(remote_id(&repo, &server, "refs/tags/race"), Some(theirs));

    repo.git(&["--git-dir", &server, "update-ref", "-d", "refs/tags/race"]);
    let token = session.tag_confirmation(&repo, "refs/tags/race");
    // Another writer sends the same object first: Git writes nothing for us.
    repo.git(&["push", "--quiet", "origin", "refs/tags/race"]);
    let report = session.push(&repo, &token, None).unwrap();
    assert_eq!(report["outcome"], "already_up_to_date", "{report}");
    assert_eq!(report["expected_remote"]["state"], "absent");
    assert_eq!(remote_id(&repo, &server, "refs/tags/race"), Some(local));
}

#[test]
fn cancelled_tag_publication_is_rechecked_at_its_frozen_destination_without_retry() {
    let repo = TempRepo::new();
    repo.commit_file("file", "base", "base");
    let tmp = TempDir::new("gm103-tag-cancel");
    let a = bare(&repo, &tmp, "A.git");
    let b = bare(&repo, &tmp, "B.git");
    repo.git(&["remote", "add", "origin", &a]);
    repo.git(&["tag", "-a", "v1", "-m", "release"]);
    let id = repo.text(&["rev-parse", "refs/tags/v1"]);
    let session = Session::default();
    let v1 = "refs/tags/v1";

    let token = session.tag_confirmation(&repo, v1);
    session.cancel.store(true, Ordering::Relaxed);
    assert_eq!(
        session.push(&repo, &token, None).unwrap()["outcome"],
        "cancelled_before_launch"
    );
    session.cancel.store(false, Ordering::Relaxed);
    assert_eq!(remote_id(&repo, &a, v1), None);

    let ready = Path::new(&a).join("ready");
    for (name, expected) in [
        ("pre-receive", "matches_previous"),
        ("post-receive", "matches_source"),
    ] {
        let script = Path::new(&a).join("hooks").join(name);
        hook(&script, "#!/bin/sh\n: > ready\nsleep 30\nexit 1\n");
        repo.git(&["remote", "set-url", "origin", &a]);
        let token = session.tag_confirmation(&repo, v1);
        let report = interrupt_push(&session, &repo, &token, &ready);
        assert_eq!(report["outcome"], "remote_unknown", "{report}");
        assert_eq!(report["unknown_reason"], "cancelled");
        let verification = report["verification_token"].as_str().unwrap().to_owned();
        repo.git(&["remote", "set-url", "origin", &b]);
        assert!(matches!(
            recheck(
                &TempRepo::new().path,
                &verification,
                "other",
                &session.context(),
                &session.pending
            ),
            Err(Issue::SnapshotStale)
        ));
        let check = recheck(
            &repo.path,
            &verification,
            "recheck",
            &session.context(),
            &session.pending,
        )
        .unwrap();
        let check = serde_json::to_value(check).unwrap();
        assert_eq!(check["comparison"], expected, "{check}");
        assert_eq!(check["tag"]["name"], "v1");
        std::fs::remove_file(script).unwrap();
        std::fs::remove_file(&ready).unwrap();
    }
    assert_eq!(remote_id(&repo, &a, v1), Some(id));
    // The verification read the frozen destination A and never pushed to B.
    assert_eq!(remote_id(&repo, &b, v1), None);
}

#[test]
fn http_tag_publication_can_be_interrupted_without_leaking_the_url() {
    interrupted_http_push(true);
}

#[test]
fn tag_publication_holds_the_shared_network_slot_and_blocks_repository_switch() {
    let state = crate::AppState::default();
    let running = state.0.fetches.start_push("tag-publish").unwrap();
    assert!(crate::no_repository_switch_running(&state).is_err());
    assert!(crate::no_pull_running(&state).is_err());
    assert!(state.0.fetches.start("fetch").is_err());
    assert!(state.0.fetches.start_pull("pull").is_err());
    assert!(state.0.fetches.start_push("push").is_err());
    drop(running);
    assert!(crate::no_repository_switch_running(&state).is_ok());
    assert!(state.0.fetches.start_push("push").is_ok());
}
