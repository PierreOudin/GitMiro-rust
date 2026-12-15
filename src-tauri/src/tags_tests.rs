use super::{
    Confirmation, CreateRequest, TagMode, create, delete, list, prepare_create, prepare_delete,
    prepared_ref_transaction, publish, symbolic_target,
};
use crate::{Collect, execute_ok};
use std::process::Command;
use std::{fs, path::PathBuf};

struct Repo(PathBuf);
impl Repo {
    fn new(format: Option<&str>) -> Self {
        let unique = uuid::Uuid::new_v4();
        let path = std::env::temp_dir().join(format!("gitmiro-gm102-{unique}"));
        fs::create_dir_all(&path).unwrap();
        fs::write(path.join("global.gitconfig"), "").unwrap();
        let mut args = vec!["init", "--quiet", "--template="];
        if let Some(format) = format {
            args.push(if format == "sha256" {
                "--object-format=sha256"
            } else {
                "--object-format=sha1"
            });
        }
        execute_ok(git_in_test(&path, &args), Collect::default()).unwrap();
        git(&path, &["config", "user.name", "GM-102 Test"]);
        git(&path, &["config", "user.email", "gm102@example.invalid"]);
        git(&path, &["config", "tag.gpgSign", "false"]);
        git(&path, &["config", "tag.forceSignAnnotated", "false"]);
        fs::write(path.join("file"), "fixture\n").unwrap();
        git(&path, &["add", "file"]);
        git(&path, &["commit", "--quiet", "-m", "initial"]);
        Self(path)
    }
    fn commit(&self) -> String {
        text(&self.0, &["rev-parse", "HEAD"])
    }
}
impl Drop for Repo {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
fn git_in_test(path: &std::path::Path, args: &[&str]) -> Command {
    let mut command = crate::git_command();
    command
        .arg("-C")
        .arg(path)
        .args(args)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", path.join("global.gitconfig"));
    command
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    command
}
fn git(path: &std::path::Path, args: &[&str]) {
    execute_ok(git_in_test(path, args), Collect::default()).unwrap();
}
fn text(path: &std::path::Path, args: &[&str]) -> String {
    crate::stdout_text(&execute_ok(git_in_test(path, args), Collect::default()).unwrap())
}
fn request(name: &str, commit_id: &str, mode: TagMode, message: Option<&str>) -> CreateRequest {
    CreateRequest {
        name: name.into(),
        commit_id: commit_id.into(),
        mode,
        message: message.map(str::to_owned),
        sign: false,
    }
}

#[test]
fn lists_lightweight_annotated_nested_tree_and_blob_without_conflating_objects() {
    let repo = Repo::new(None);
    let commit = repo.commit();
    let tree = text(&repo.0, &["rev-parse", "HEAD^{tree}"]);
    let blob = text(&repo.0, &["rev-parse", "HEAD:file"]);
    git(&repo.0, &["tag", "light", &commit]);
    git(
        &repo.0,
        &[
            "tag",
            "--annotate",
            "--message=annotated body",
            "annotated",
            &commit,
        ],
    );
    let mut exact_date = git_in_test(
        &repo.0,
        &["tag", "--annotate", "--message=dated", "dated", &commit],
    );
    exact_date.env("GIT_COMMITTER_DATE", "@1234567890 +0530");
    execute_ok(exact_date, Collect::default()).unwrap();
    let tag_oid = text(&repo.0, &["rev-parse", "refs/tags/annotated"]);
    git(
        &repo.0,
        &["tag", "--annotate", "--message=nested", "nested", &tag_oid],
    );
    git(
        &repo.0,
        &["tag", "--annotate", "--message=tree", "tree-target", &tree],
    );
    git(
        &repo.0,
        &["tag", "--annotate", "--message=blob", "blob-target", &blob],
    );
    let tags = list(&repo.0).unwrap();
    let find = |name| {
        tags.tags
            .iter()
            .find(|tag| tag.name.as_deref() == Some(name))
            .unwrap()
    };
    assert_eq!(find("light").mode, Some(TagMode::Lightweight));
    assert_eq!(find("light").commit_id.as_deref(), Some(commit.as_str()));
    assert_eq!(
        find("annotated").tag_object_id.as_deref(),
        Some(tag_oid.as_str())
    );
    assert_eq!(find("annotated").message.as_deref(), Some("annotated body"));
    assert_eq!(
        find("dated").tagger.as_deref(),
        Some("GM-102 Test <gm102@example.invalid>")
    );
    assert_eq!(
        find("dated").tagger_date.as_deref(),
        Some("1234567890 +0530")
    );
    assert_eq!(find("nested").commit_id.as_deref(), Some(commit.as_str()));
    assert_eq!(find("nested").object_chain.len(), 3);
    assert_eq!(
        find("tree-target").target_object_type.as_deref(),
        Some("tree")
    );
    assert_eq!(find("tree-target").commit_id, None);
    assert_eq!(
        find("blob-target").target_object_type.as_deref(),
        Some("blob")
    );
    assert_eq!(find("blob-target").commit_id, None);
}

#[test]
fn reports_missing_objects_and_symbolic_refs_as_unavailable() {
    let repo = Repo::new(None);
    let commit = repo.commit();
    git(&repo.0, &["tag", "light", &commit]);
    git(
        &repo.0,
        &["symbolic-ref", "refs/tags/symbolic", "refs/tags/light"],
    );
    fs::create_dir_all(repo.0.join(".git/refs/tags")).unwrap();
    fs::write(
        repo.0.join(".git/refs/tags/missing"),
        format!("{}\n", "1".repeat(40)),
    )
    .unwrap();
    let tags = list(&repo.0).unwrap();
    let symbolic = tags
        .tags
        .iter()
        .find(|tag| tag.name.as_deref() == Some("symbolic"))
        .unwrap();
    assert!(symbolic.symbolic_target.is_some());
    assert!(!symbolic.mutable);
    let missing = tags
        .tags
        .iter()
        .find(|tag| tag.name.as_deref() == Some("missing"))
        .unwrap();
    assert!(!missing.resolved);
    assert!(!missing.mutable);
    assert!(missing.unavailable_reason.is_some());
}

#[test]
fn creates_exact_lightweight_and_annotated_targets_then_deletes_by_ref_oid() {
    let repo = Repo::new(None);
    let commit = repo.commit();
    let light = request("release/light", &commit, TagMode::Lightweight, None);
    let prepared = prepare_create(&repo.0, &light).unwrap();
    create(&repo.0, &light, &prepared).unwrap();
    let annotated = request(
        "release/annotated",
        &commit,
        TagMode::Annotated,
        Some("release note"),
    );
    let prepared = prepare_create(&repo.0, &annotated).unwrap();
    create(&repo.0, &annotated, &prepared).unwrap();
    let deletion = prepare_delete(&repo.0, "refs/tags/release/annotated").unwrap();
    assert_ne!(deletion.ref_object_id, commit);
    delete(
        &repo.0,
        &deletion,
        &Confirmation {
            token: deletion.token.clone(),
        },
    )
    .unwrap();
    assert!(
        list(&repo.0)
            .unwrap()
            .tags
            .iter()
            .all(|tag| tag.refname.as_deref() != Some("refs/tags/release/annotated"))
    );
    assert_eq!(
        text(&repo.0, &["rev-parse", "refs/tags/release/light"]),
        commit
    );
    let light_deletion = prepare_delete(&repo.0, "refs/tags/release/light").unwrap();
    assert_eq!(light_deletion.ref_object_id, commit);
    delete(
        &repo.0,
        &light_deletion,
        &Confirmation {
            token: light_deletion.token.clone(),
        },
    )
    .unwrap();
    assert!(list(&repo.0).unwrap().tags.is_empty());
}

#[test]
fn creation_uses_the_prepared_commit_even_after_head_moves() {
    let repo = Repo::new(None);
    let selected = repo.commit();
    let request = request("selected", &selected, TagMode::Lightweight, None);
    let preparation = prepare_create(&repo.0, &request).unwrap();
    fs::write(repo.0.join("second"), "another commit\n").unwrap();
    git(&repo.0, &["add", "second"]);
    git(&repo.0, &["commit", "--quiet", "-m", "second"]);
    assert_ne!(repo.commit(), selected);
    create(&repo.0, &request, &preparation).unwrap();
    assert_eq!(
        text(&repo.0, &["rev-parse", "refs/tags/selected"]),
        selected
    );
}

#[test]
fn creation_snapshot_is_bound_to_the_repository_identity() {
    let first = Repo::new(None);
    let second = Repo::new(None);
    let request = request("bound", &first.commit(), TagMode::Lightweight, None);
    let preparation = prepare_create(&first.0, &request).unwrap();
    assert!(create(&second.0, &request, &preparation).is_err());
    assert!(list(&second.0).unwrap().tags.is_empty());
}

#[test]
fn concurrent_lightweight_creation_has_one_atomic_winner() {
    let repo = Repo::new(None);
    let request = request("racing", &repo.commit(), TagMode::Lightweight, None);
    let preparation = prepare_create(&repo.0, &request).unwrap();
    let run = |repo: PathBuf, request: CreateRequest, preparation: super::CreatePreparation| {
        std::thread::spawn(move || create(&repo, &request, &preparation).is_ok())
    };
    let first = run(repo.0.clone(), request.clone(), preparation.clone());
    let second = run(repo.0.clone(), request, preparation);
    assert_eq!(
        first.join().unwrap() as usize + second.join().unwrap() as usize,
        1
    );
    assert_eq!(list(&repo.0).unwrap().tags.len(), 1);
}

#[test]
fn lists_and_creates_tags_in_a_sha256_repository() {
    let repo = Repo::new(Some("sha256"));
    let commit = repo.commit();
    assert_eq!(commit.len(), 64);
    let request = request("sha256/light", &commit, TagMode::Lightweight, None);
    let preparation = prepare_create(&repo.0, &request).unwrap();
    create(&repo.0, &request, &preparation).unwrap();
    let listed = list(&repo.0).unwrap();
    let tag = listed
        .tags
        .iter()
        .find(|tag| tag.name.as_deref() == Some("sha256/light"))
        .unwrap();
    assert_eq!(tag.ref_object_id.as_deref(), Some(commit.as_str()));
    assert_eq!(tag.commit_id.as_deref(), Some(commit.as_str()));
}

#[test]
fn rejects_stale_creation_policy_incompatible_names_and_sha256_length_mismatch() {
    let repo = Repo::new(None);
    let commit = repo.commit();
    assert!(
        prepare_create(
            &repo.0,
            &request("CON", &commit, TagMode::Lightweight, None)
        )
        .is_err()
    );
    git(&repo.0, &["tag", "CaseName", &commit]);
    git(&repo.0, &["tag", "namespace/child", &commit]);
    assert!(
        prepare_create(
            &repo.0,
            &request("casename", &commit, TagMode::Lightweight, None)
        )
        .is_err()
    );
    assert!(
        prepare_create(
            &repo.0,
            &request("namespace", &commit, TagMode::Lightweight, None)
        )
        .is_err()
    );
    let tag = request("later", &commit, TagMode::Lightweight, None);
    let prep = prepare_create(&repo.0, &tag).unwrap();
    git(&repo.0, &["tag", "later", &commit]);
    assert!(create(&repo.0, &tag, &prep).is_err());
    let sha256 = Repo::new(Some("sha256"));
    let sha1_oid = repo.commit();
    assert!(
        prepare_create(
            &sha256.0,
            &request("bad", &sha1_oid, TagMode::Lightweight, None)
        )
        .is_err()
    );
}

#[test]
fn stale_delete_does_not_remove_a_moved_ref() {
    let repo = Repo::new(None);
    let first = repo.commit();
    git(&repo.0, &["tag", "moving", &first]);
    let prep = prepare_delete(&repo.0, "refs/tags/moving").unwrap();
    git(
        &repo.0,
        &[
            "update-ref",
            "refs/tags/moving",
            &text(&repo.0, &["rev-parse", "HEAD^{tree}"]),
        ],
    );
    assert!(
        delete(
            &repo.0,
            &prep,
            &Confirmation {
                token: prep.token.clone()
            }
        )
        .is_err()
    );
    assert_eq!(
        text(&repo.0, &["cat-file", "-t", "refs/tags/moving"]),
        "tree"
    );
}

#[test]
fn creation_refuses_a_symbolic_tag_introduced_after_preparation_without_touching_its_target() {
    let repo = Repo::new(None);
    let commit = repo.commit();
    let head_ref = text(&repo.0, &["symbolic-ref", "HEAD"]);
    let request = request("raced", &commit, TagMode::Lightweight, None);
    let prep = prepare_create(&repo.0, &request).unwrap();
    git(&repo.0, &["symbolic-ref", "refs/tags/raced", &head_ref]);
    let branch_before = text(&repo.0, &["rev-parse", &head_ref]);
    assert!(create(&repo.0, &request, &prep).is_err());
    assert_eq!(text(&repo.0, &["rev-parse", &head_ref]), branch_before);
    assert_eq!(
        text(&repo.0, &["symbolic-ref", "refs/tags/raced"]),
        head_ref
    );
}

#[test]
fn refuses_symbolic_tag_targets_for_prepare_and_delete() {
    let repo = Repo::new(None);
    let commit = repo.commit();
    let head_ref = text(&repo.0, &["symbolic-ref", "HEAD"]);
    git(
        &repo.0,
        &["symbolic-ref", "refs/tags/branch-alias", &head_ref],
    );
    git(
        &repo.0,
        &["symbolic-ref", "refs/tags/dangling", "refs/heads/missing"],
    );
    let tags = list(&repo.0).unwrap();
    let alias = tags
        .tags
        .iter()
        .find(|tag| tag.refname.as_deref() == Some("refs/tags/branch-alias"))
        .unwrap();
    assert!(alias.symbolic_target.is_some());
    assert!(!alias.mutable);
    assert!(prepare_delete(&repo.0, "refs/tags/branch-alias").is_err());
    let light = request("branch-alias", &commit, TagMode::Lightweight, None);
    assert!(prepare_create(&repo.0, &light).is_err());
    let dangling = request("dangling", &commit, TagMode::Lightweight, None);
    assert!(prepare_create(&repo.0, &dangling).is_err());
    assert_eq!(text(&repo.0, &["rev-parse", &head_ref]), commit);
}

#[test]
fn delete_ref_replaced_by_a_symbolic_ref_keeps_the_branch_untouched() {
    let repo = Repo::new(None);
    let commit = repo.commit();
    let head_ref = text(&repo.0, &["symbolic-ref", "HEAD"]);
    git(&repo.0, &["tag", "replace-me", &commit]);
    let preparation = prepare_delete(&repo.0, "refs/tags/replace-me").unwrap();
    git(
        &repo.0,
        &["update-ref", "-d", "refs/tags/replace-me", &commit],
    );
    git(
        &repo.0,
        &["symbolic-ref", "refs/tags/replace-me", &head_ref],
    );
    assert!(
        delete(
            &repo.0,
            &preparation,
            &Confirmation {
                token: preparation.token.clone()
            }
        )
        .is_err()
    );
    assert_eq!(text(&repo.0, &["rev-parse", &head_ref]), commit);
    assert_eq!(
        text(&repo.0, &["symbolic-ref", "refs/tags/replace-me"]),
        head_ref
    );
}

#[test]
fn replace_refs_do_not_change_tag_object_type_or_target_oid() {
    let repo = Repo::new(None);
    let commit = repo.commit();
    let second = {
        fs::write(repo.0.join("second"), "another commit\n").unwrap();
        git(&repo.0, &["add", "second"]);
        git(&repo.0, &["commit", "--quiet", "-m", "second"]);
        repo.commit()
    };
    git(&repo.0, &["tag", "replace-target", &commit]);
    git(&repo.0, &["replace", &commit, &second]);
    let tag = list(&repo.0)
        .unwrap()
        .tags
        .into_iter()
        .find(|tag| tag.name.as_deref() == Some("replace-target"))
        .unwrap();
    assert_eq!(tag.ref_object_id.as_deref(), Some(commit.as_str()));
    assert_eq!(tag.target_object_type.as_deref(), Some("commit"));
    assert_eq!(tag.commit_id.as_deref(), Some(commit.as_str()));
}

#[test]
fn listing_missing_promisor_tag_objects_does_not_fetch_them() {
    let promisor = Repo::new(None);
    fs::write(promisor.0.join("remote-only"), "not in the partial clone\n").unwrap();
    git(&promisor.0, &["add", "remote-only"]);
    git(&promisor.0, &["commit", "--quiet", "-m", "remote-only"]);
    let missing_commit = promisor.commit();
    let repo = Repo::new(None);
    git(
        &repo.0,
        &["remote", "add", "promisor", promisor.0.to_str().unwrap()],
    );
    git(&repo.0, &["config", "extensions.partialClone", "promisor"]);
    git(&repo.0, &["config", "remote.promisor.promisor", "true"]);
    git(
        &repo.0,
        &["config", "remote.promisor.partialclonefilter", "blob:none"],
    );
    let tag_ref = repo.0.join(".git/refs/tags/missing-promisor-object");
    fs::create_dir_all(tag_ref.parent().unwrap()).unwrap();
    fs::write(&tag_ref, format!("{missing_commit}\n")).unwrap();
    let tags = list(&repo.0).unwrap();
    let tag = tags
        .tags
        .iter()
        .find(|tag| tag.name.as_deref() == Some("missing-promisor-object"))
        .unwrap();
    assert!(!tag.resolved);
    assert_eq!(
        tag.unavailable_reason.as_deref(),
        Some("The referenced Git object is missing or unreadable")
    );
    let mut no_lazy_fetch = git_in_test(&repo.0, &["cat-file", "-t", &missing_commit]);
    no_lazy_fetch.env("GIT_NO_LAZY_FETCH", "1");
    assert!(execute_ok(no_lazy_fetch, Collect::default()).is_err());
}

#[test]
fn signature_presence_requires_an_armor_block_and_policy_changes_stale_the_preparation() {
    let repo = Repo::new(None);
    let commit = repo.commit();
    git(
        &repo.0,
        &[
            "tag",
            "--annotate",
            "--message=fake marker\n-----BEGIN PGP SIGNATURE-----",
            "fake",
            &commit,
        ],
    );
    assert!(
        !list(&repo.0)
            .unwrap()
            .tags
            .iter()
            .find(|tag| tag.name.as_deref() == Some("fake"))
            .unwrap()
            .signature_present
    );

    let request = request(
        "needs-signature",
        &commit,
        TagMode::Annotated,
        Some("signed"),
    );
    let preparation = prepare_create(&repo.0, &request).unwrap();
    git(&repo.0, &["config", "tag.forceSignAnnotated", "true"]);
    assert!(create(&repo.0, &request, &preparation).is_err());
    assert!(!repo.0.join(".git/refs/tags/needs-signature").exists());
}

#[test]
fn preserves_non_utf8_annotations_as_lossy_display_and_marks_them() {
    let repo = Repo::new(None);
    let commit = repo.commit();
    let message = repo.0.join("non-utf8-message");
    fs::write(
        &message,
        [b"valid-prefix-".as_slice(), &[0xff], b"-tail\n".as_slice()].concat(),
    )
    .unwrap();
    git(
        &repo.0,
        &[
            "tag",
            "--annotate",
            "--file",
            message.to_str().unwrap(),
            "bytes",
            &commit,
        ],
    );
    let tag = list(&repo.0)
        .unwrap()
        .tags
        .into_iter()
        .find(|tag| tag.name.as_deref() == Some("bytes"))
        .unwrap();
    assert!(tag.message_has_invalid_utf8);
    assert!(tag.message.as_deref().unwrap().contains('\u{fffd}'));
}

#[test]
fn explicit_signing_never_leaves_an_unsigned_tag_when_the_signer_is_missing() {
    let repo = Repo::new(None);
    let commit = repo.commit();
    git(&repo.0, &["config", "gpg.format", "ssh"]);
    git(
        &repo.0,
        &["config", "user.signingkey", "missing-ephemeral-key.pub"],
    );
    git(&repo.0, &["config", "tag.gpgSign", "true"]);
    let request = CreateRequest {
        name: "must-sign".into(),
        commit_id: commit,
        mode: TagMode::Annotated,
        message: Some(
            "message with fake armor\n-----BEGIN PGP SIGNATURE-----\nfake\n-----END PGP SIGNATURE-----".into(),
        ),
        sign: true,
    };
    let prep = prepare_create(&repo.0, &request).unwrap();
    assert!(prep.signature_required);
    assert!(create(&repo.0, &request, &prep).is_err());
    assert!(
        list(&repo.0)
            .unwrap()
            .tags
            .iter()
            .all(|tag| tag.name.as_deref() != Some("must-sign"))
    );
}

#[test]
fn force_sign_policy_alone_refuses_an_unchecked_choice_without_installing_a_ref() {
    let repo = Repo::new(None);
    let commit = repo.commit();
    git(&repo.0, &["config", "tag.forceSignAnnotated", "true"]);
    git(&repo.0, &["config", "gpg.format", "ssh"]);
    git(
        &repo.0,
        &["config", "user.signingkey", "missing-ephemeral-key.pub"],
    );
    let request = request("force-sign", &commit, TagMode::Annotated, Some("message"));
    assert!(prepare_create(&repo.0, &request).is_err());
    assert!(
        list(&repo.0)
            .unwrap()
            .tags
            .iter()
            .all(|tag| tag.name.as_deref() != Some("force-sign"))
    );
}

#[test]
fn force_sign_annotated_still_allows_explicit_lightweight_tags() {
    let repo = Repo::new(None);
    let commit = repo.commit();
    git(&repo.0, &["config", "tag.forceSignAnnotated", "true"]);
    let impossible = CreateRequest {
        name: "impossible".into(),
        commit_id: commit.clone(),
        mode: TagMode::Lightweight,
        message: None,
        sign: true,
    };
    assert!(prepare_create(&repo.0, &impossible).is_err());
    let request = request(
        "light-under-force-policy",
        &commit,
        TagMode::Lightweight,
        None,
    );
    let prep = prepare_create(&repo.0, &request).unwrap();
    assert!(!prep.signature_required);
    create(&repo.0, &request, &prep).unwrap();
}

#[test]
fn explicitly_signed_ssh_tag_is_reported_as_present_and_verifies_when_tooling_exists() {
    let repo = Repo::new(None);
    let key = repo.0.join("signing-key");
    let generated = Command::new("ssh-keygen")
        .args([
            "-q",
            "-t",
            "ed25519",
            "-N",
            "",
            "-C",
            "gm102@example.invalid",
            "-f",
        ])
        .arg(&key)
        .output();
    let Ok(generated) = generated else { return };
    if !generated.status.success() {
        return;
    }
    let commit = repo.commit();
    git(&repo.0, &["config", "gpg.format", "ssh"]);
    let public = key.with_extension("pub");
    git(
        &repo.0,
        &["config", "user.signingkey", public.to_str().unwrap()],
    );
    let request = CreateRequest {
        name: "signed".into(),
        commit_id: commit,
        mode: TagMode::Annotated,
        message: Some("real signature".into()),
        sign: true,
    };
    let prep = prepare_create(&repo.0, &request).unwrap();
    create(&repo.0, &request, &prep).unwrap();
    let tag = list(&repo.0)
        .unwrap()
        .tags
        .into_iter()
        .find(|tag| tag.name.as_deref() == Some("signed"))
        .unwrap();
    assert!(tag.signature_present);
    assert_eq!(tag.message.as_deref(), Some("real signature"));
}

#[test]
fn publishes_only_the_selected_tag_and_refuses_a_remote_collision() {
    let repo = Repo::new(None);
    let remote = repo.0.join("remote.git");
    git(
        &repo.0,
        &["init", "--bare", "--quiet", remote.to_str().unwrap()],
    );
    git(
        &repo.0,
        &["remote", "add", "origin", remote.to_str().unwrap()],
    );
    let commit = repo.commit();
    git(&repo.0, &["tag", "chosen", &commit]);
    git(&repo.0, &["tag", "untouched", &commit]);
    let chosen_oid = text(&repo.0, &["rev-parse", "refs/tags/chosen"]);
    publish(&repo.0, "origin", "refs/tags/chosen", &chosen_oid).unwrap();
    let published = text(&repo.0, &["ls-remote", "--refs", "origin"]);
    assert!(published.contains("refs/tags/chosen"));
    assert!(!published.contains("refs/tags/untouched"));
    assert!(publish(&repo.0, "origin", "refs/tags/chosen", &chosen_oid).is_err());
    assert!(
        publish(
            &repo.0,
            "origin",
            "refs/tags/untouched",
            &"0".repeat(chosen_oid.len())
        )
        .is_err()
    );
}

#[test]
fn prepared_transactions_refuse_valid_and_dangling_symbolic_tags_without_changing_targets() {
    let repo = Repo::new(None);
    let commit = repo.commit();
    let head_ref = text(&repo.0, &["symbolic-ref", "HEAD"]);
    git(&repo.0, &["symbolic-ref", "refs/tags/valid-sym", &head_ref]);
    git(
        &repo.0,
        &[
            "symbolic-ref",
            "refs/tags/dangling-sym",
            "refs/heads/missing",
        ],
    );
    let zero = "0".repeat(commit.len());
    for (name, target) in [
        ("refs/tags/valid-sym", head_ref.as_str()),
        ("refs/tags/dangling-sym", "refs/heads/missing"),
    ] {
        let operation = format!("update {name} {commit} {zero}");
        assert!(
            prepared_ref_transaction(&repo.0, &operation, || {
                if symbolic_target(&repo.0, name)?.is_some() {
                    Err("symbolic ref observed under prepared lock".to_owned())
                } else {
                    Ok(())
                }
            })
            .is_err()
        );
        assert_eq!(
            symbolic_target(&repo.0, name).unwrap().as_deref(),
            Some(target)
        );
    }
    assert_eq!(text(&repo.0, &["rev-parse", &head_ref]), commit);
}

#[test]
fn prepared_verification_failure_aborts_and_releases_the_ref_lock() {
    let repo = Repo::new(None);
    let commit = repo.commit();
    let zero = "0".repeat(commit.len());
    let operation = format!("update refs/tags/aborted {commit} {zero}");
    assert!(
        prepared_ref_transaction(&repo.0, &operation, || {
            Err("simulated verification failure".to_owned())
        })
        .is_err()
    );
    assert_eq!(
        crate::execute(
            git_in_test(
                &repo.0,
                &["show-ref", "--verify", "--quiet", "refs/tags/aborted"]
            ),
            Collect::default(),
        )
        .unwrap()
        .0
        .status
        .code(),
        Some(1)
    );
    git(
        &repo.0,
        &["update-ref", "refs/tags/aborted", &commit, &zero],
    );
    assert_eq!(text(&repo.0, &["rev-parse", "refs/tags/aborted"]), commit);
}

#[test]
fn deletes_a_packed_direct_tag_by_its_direct_object_id() {
    let repo = Repo::new(None);
    let commit = repo.commit();
    git(&repo.0, &["tag", "packed", "-m", "annotated", &commit]);
    let ref_id = text(&repo.0, &["rev-parse", "refs/tags/packed"]);
    assert_ne!(ref_id, commit);
    git(&repo.0, &["pack-refs", "--all", "--prune"]);
    assert!(!repo.0.join(".git/refs/tags/packed").exists());
    let prep = prepare_delete(&repo.0, "refs/tags/packed").unwrap();
    assert_eq!(prep.ref_object_id, ref_id);
    delete(
        &repo.0,
        &prep,
        &Confirmation {
            token: prep.token.clone(),
        },
    )
    .unwrap();
    assert!(
        list(&repo.0)
            .unwrap()
            .tags
            .iter()
            .all(|tag| tag.name.as_deref() != Some("packed"))
    );
    assert_eq!(text(&repo.0, &["rev-parse", "HEAD"]), commit);
}

#[test]
fn a_reference_transaction_hook_can_reject_preparation_without_installing_the_tag() {
    let repo = Repo::new(None);
    let commit = repo.commit();
    let hooks = repo.0.join("hooks");
    fs::create_dir_all(&hooks).unwrap();
    let hook = hooks.join("reference-transaction");
    fs::write(
        &hook,
        "#!/bin/sh\nif test \"$1\" = prepared; then echo refused-by-test-hook >&2; exit 1; fi\nexit 0\n",
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
    }
    git(
        &repo.0,
        &["config", "core.hooksPath", hooks.to_str().unwrap()],
    );
    let request = request("hook-refused", &commit, TagMode::Lightweight, None);
    let prep = prepare_create(&repo.0, &request).unwrap();
    assert!(create(&repo.0, &request, &prep).is_err());
    assert!(
        list(&repo.0)
            .unwrap()
            .tags
            .iter()
            .all(|tag| tag.name.as_deref() != Some("hook-refused"))
    );
}
