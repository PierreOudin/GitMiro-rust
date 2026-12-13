//! GM-98: local push preparation. No remote state is inferred from tracking refs.
use crate::{
    branches::{self, Head},
    git_output, remotes,
};
use serde::Serialize;
use std::path::Path;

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
    use super::local_preview;
    use crate::regression_tests::TempRepo;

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
}
