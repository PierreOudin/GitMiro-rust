//! GM-98: local push preparation. No remote state is inferred from tracking refs.
use crate::{
    CLONE_PROTOCOLS, Collect, Stop,
    branches::{self, Head},
    execute, fetch, git_output, is_object_id, network_error, remotes,
};
use serde::Serialize;
use std::{
    path::Path,
    process::Stdio,
    sync::{PoisonError, atomic::Ordering},
};

#[derive(Debug, Serialize)]
pub(crate) struct LocalPreview {
    source_ref: String,
    source_id: String,
    remote: String,
    destination: String,
    push_url: String,
    branches_token: String,
    remotes_token: String,
    /// A local preview has not contacted the server.
    remote_state: &'static str,
}

#[derive(Debug, Serialize)]
pub(crate) struct RemoteObservation {
    operation_id: String,
    remote: String,
    destination: String,
    /// `None` means no matching ref was announced by a successfully queried server.
    observed_id: Option<String>,
}

/// Explicit, read-only observation. Tokens and effective URL are checked before and after the network call.
pub(crate) fn observe(
    root: &Path,
    remote: &str,
    destination: &str,
    branches_token: &str,
    remotes_token: &str,
    operation_id: &str,
    context: &fetch::Context<'_>,
) -> Result<RemoteObservation, String> {
    let url = {
        let _guard = context
            .mutation
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let preview = local_preview(root, remote, destination)?;
        if preview.branches_token != branches_token || preview.remotes_token != remotes_token {
            return Err("The push preview is stale".to_owned());
        }
        let state = remotes::checked(root, remotes_token)?;
        remotes::checked_push_url(root, &state, remote)?
    };
    if context.cancel.load(Ordering::Relaxed) {
        return Err("Remote verification cancelled before launch".to_owned());
    }
    let mut command = (context.git)();
    command
        .arg("-C")
        .arg(root)
        .args([
            "ls-remote",
            "--refs",
            "--upload-pack=git-upload-pack",
            "--",
            &url,
            destination,
        ])
        .env("LC_ALL", "C")
        .env("GIT_ALLOW_PROTOCOL", CLONE_PROTOCOLS.join(":"))
        .env("GIT_HTTP_LOW_SPEED_LIMIT", "1")
        .env(
            "GIT_HTTP_LOW_SPEED_TIME",
            context.stall.as_secs().to_string(),
        )
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut command, 0);
    let result = execute(
        command,
        Collect {
            stop: Stop::WhenSet(context.cancel),
            ..Collect::default()
        },
    );
    let (output, _) = result.map_err(|_| {
        "Remote verification failed or was cancelled; remote state is unknown".to_owned()
    })?;
    if !output.status.success() {
        let state = remotes::read(root)?;
        let secrets = remotes::secrets(&state, &[&url]);
        return Err(remotes::redact_text(
            &network_error(&output, "verify the push destination"),
            &secrets,
        ));
    }
    let text =
        std::str::from_utf8(&output.stdout).map_err(|_| "Invalid remote response".to_owned())?;
    let mut lines = text.lines();
    let observed_id = match lines.next() {
        None => None,
        Some(line) => {
            let (id, name) = line.split_once('\t').ok_or("Invalid remote response")?;
            if name != destination || !is_object_id(id) || lines.next().is_some() {
                return Err("Invalid remote response".to_owned());
            }
            Some(id.to_owned())
        }
    };
    {
        let _guard = context
            .mutation
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let preview = local_preview(root, remote, destination)?;
        let state = remotes::checked(root, remotes_token)?;
        if preview.branches_token != branches_token
            || remotes::checked_push_url(root, &state, remote)? != url
        {
            return Err("The push preview changed during remote verification".to_owned());
        }
    }
    Ok(RemoteObservation {
        operation_id: operation_id.to_owned(),
        remote: remote.to_owned(),
        destination: destination.to_owned(),
        observed_id,
    })
}

pub(crate) fn local_preview(
    root: &Path,
    remote: &str,
    destination: &str,
) -> Result<LocalPreview, String> {
    if !destination.starts_with("refs/heads/")
        || !git_output(root, &["check-ref-format", destination])?
            .status
            .success()
    {
        return Err("The destination must be an exact branch ref".to_owned());
    }
    let branches = branches::read(root)?.branches;
    let (source_ref, source_id) = match &branches.head {
        Head::Attached { refname, id, .. } => (refname.clone(), id.clone()),
        _ => return Err("Push requires a current branch with a commit".to_owned()),
    };
    let state = remotes::read(root)?;
    let url = remotes::checked_push_url(root, &state, remote)?;
    Ok(LocalPreview {
        source_ref,
        source_id,
        remote: remote.to_owned(),
        destination: destination.to_owned(),
        push_url: remotes::redact(&url),
        branches_token: branches.token,
        remotes_token: state.remotes.token,
        remote_state: "unknown",
    })
}

#[cfg(test)]
mod tests {
    use super::{local_preview, observe};
    use crate::{fetch::Context, regression_tests::TempRepo, test_dirs::TempDir};
    use std::{
        sync::{Mutex, atomic::AtomicBool},
        time::Duration,
    };

    #[test]
    fn preview_is_local_redacted_and_rejects_ambiguous_destinations() {
        let repo = TempRepo::new();
        repo.commit_file("file", "one", "one");
        repo.git(&["remote", "add", "origin", "https://example.invalid/fetch"]);
        repo.git(&[
            "config",
            "remote.origin.pushurl",
            "https://user:secret@example.invalid/repo?token=secret",
        ]);
        let preview = local_preview(&repo.path, "origin", "refs/heads/main").unwrap();
        assert_eq!(preview.remote_state, "unknown");
        assert!(!preview.push_url.contains("secret"));
        assert!(local_preview(&repo.path, "origin", "refs/tags/v1").is_err());
        assert!(local_preview(&repo.path, "origin", "refs/heads/*").is_err());
        repo.git(&[
            "config",
            "--add",
            "remote.origin.pushurl",
            "https://example.invalid/another",
        ]);
        assert!(local_preview(&repo.path, "origin", "refs/heads/main").is_err());
    }

    #[test]
    fn preview_rejects_second_rewrite() {
        let repo = TempRepo::new();
        repo.commit_file("file", "one", "one");
        repo.git(&["remote", "add", "origin", "probe:first"]);
        repo.git(&[
            "config",
            "url.https://example.invalid/push.pushInsteadOf",
            "probe:first",
        ]);
        repo.git(&[
            "config",
            "url.https://example.invalid/other.insteadOf",
            "https://example.invalid/push",
        ]);
        assert!(
            local_preview(&repo.path, "origin", "refs/heads/main")
                .unwrap_err()
                .contains("rewritten again")
        );
    }

    #[test]
    fn observation_reads_push_destination_and_distinguishes_absence_from_failure() {
        let repo = TempRepo::new();
        repo.commit_file("file", "one", "one");
        let tmp = TempDir::new("gm98-observe");
        let bare = tmp.0.join("remote.git");
        repo.git(&["clone", "--quiet", "--bare", ".", bare.to_str().unwrap()]);
        repo.git(&["remote", "add", "origin", "missing-fetch-repository"]);
        repo.git(&["config", "remote.origin.pushurl", bare.to_str().unwrap()]);
        let target = repo.text(&["symbolic-ref", "HEAD"]);
        let target = target.trim();
        let preview = local_preview(&repo.path, "origin", target).unwrap();
        let mutation = Mutex::new(());
        let cancel = AtomicBool::new(false);
        let context = Context {
            git: crate::git_command,
            mutation: &mutation,
            cancel: &cancel,
            stall: Duration::from_secs(10),
        };
        let run = |destination: &str| {
            observe(
                &repo.path,
                "origin",
                destination,
                &preview.branches_token,
                &preview.remotes_token,
                "test",
                &context,
            )
        };
        assert_eq!(
            run(target).unwrap().observed_id.as_deref(),
            Some(preview.source_id.as_str())
        );
        assert_eq!(run("refs/heads/absent").unwrap().observed_id, None);
        repo.git(&["config", "remote.origin.pushurl", "missing-push-repository"]);
        assert!(run(target).is_err());
        let failed = local_preview(&repo.path, "origin", target).unwrap();
        assert!(
            observe(
                &repo.path,
                "origin",
                target,
                &failed.branches_token,
                &failed.remotes_token,
                "test",
                &context
            )
            .is_err()
        );
    }
}
