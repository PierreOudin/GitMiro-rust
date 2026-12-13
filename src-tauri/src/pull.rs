//! GM-97 (US5.5): pull the current branch from its upstream, fast-forward only. Contract: `docs/gm96-branch-sync-audit.md`
//! sections 5 and 14; phases, states, guarantees and limits: `docs/gm97-pull-backend.md`.
//!
//! Never `git pull`. `preview` reads and writes nothing. `pull` checks the page's tokens and the target under the
//! mutation lock; fetches the upstream's remote with the GM-93 engine (`fetch_one`: checked refspecs, no prune, no
//! tags), which also proves that the upstream branch still exists on the remote; then, under the mutation lock again,
//! checks everything once more and compares the branch with the exact fetched id. Only when the branch is strictly
//! behind does Git run: `git merge --ff-only <id>`, after a new confirmation (`confirm`, no second fetch) when that id
//! is not the one the user confirmed. What Git reached is read back, never assumed. A cancel stops the network phase
//! only: once the fast-forward has started, GitMiro waits for Git's real result.

use crate::{
    Collect, GIT_COMMIT_TIMEOUT, MAX_HISTORY_REFS_BYTES, Stop,
    branches::{self, Head},
    execute, execute_ok,
    fetch::{self, Context, Outcome as FetchOutcome, RefChange, RemoteFetch},
    git_in, git_output, is_object_id, optional_text, remotes, stderr_text, stdout_text,
};
use serde::Serialize;
use std::{
    fs,
    path::{Path, PathBuf},
    process::Stdio,
    sync::{Mutex, MutexGuard, PoisonError, atomic::Ordering},
};

/// How many incoming commits a preview or a report lists; the count is always exact.
const MAX_LISTED: usize = 50;
/// What a refusal after the fetch says instead of "Nothing was changed": the fetch may have moved remote-tracking refs.
const LOCAL_KEPT: &str = "GitMiro did not change the branch, the index or the working tree";

#[derive(Clone, Debug, PartialEq, Serialize)]
pub(crate) struct CommitLine {
    pub(crate) id: String,
    pub(crate) subject: String,
}

/// What the pull dialog shows (GM-99). Read from local refs only: `tracking_id`, `ahead`, `behind` and `incoming` are
/// as of the last fetch, never the remote's current state (which only `pull` checks).
#[derive(Debug, PartialEq, Serialize)]
pub(crate) struct Preview {
    pub(crate) head: Head,
    /// `branch.<b>.remote` as configured (several values joined with newlines).
    pub(crate) remote: Option<String>,
    /// The URL Git fetches that remote from, after `insteadOf`, redacted.
    pub(crate) url: Option<String>,
    /// `branch.<b>.merge`: the branch on the remote.
    pub(crate) merge: Option<String>,
    /// The remote-tracking ref the refspecs map it to.
    pub(crate) upstream: Option<String>,
    /// That ref's id; `None` when it does not exist here (never fetched, or pruned).
    pub(crate) tracking_id: Option<String>,
    pub(crate) ahead: Option<u32>,
    pub(crate) behind: Option<u32>,
    pub(crate) incoming: Vec<CommitLine>,
    pub(crate) incoming_count: Option<u32>,
    /// Untracked files: kept by a fast-forward, which Git refuses when one is in the way.
    pub(crate) untracked: usize,
    /// Why GitMiro will not pull now; `None` when it may.
    pub(crate) blocked: Option<String>,
    pub(crate) branches_token: String,
    pub(crate) remotes_token: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Outcome {
    /// The branch already holds the fetched id.
    UpToDate,
    /// The branch is strictly ahead of the fetched id: nothing to pull.
    Ahead,
    FastForwarded,
    /// Fetched an id other than the one confirmed: the report is the new preview; `confirm` fast-forwards to it.
    NeedsConfirmation,
    /// Both sides have their own commits: integrate with merge or rebase (US5.2).
    Diverged,
    /// No common ancestor.
    Unrelated,
    /// The upstream branch no longer exists on the remote; nothing was fetched.
    UpstreamGone,
    /// Refused for safety, by GitMiro or by Git (overwrite protections, signature policy, hook): nothing local written.
    Refused,
    /// The fetch failed or timed out (`fetch` says which); the branch was not touched.
    FetchFailed,
    /// Cancelled during or before the fetch; the branch was not touched.
    FetchCancelled,
    /// Cancelled after the fetch, before the fast-forward started.
    Cancelled,
    /// Git failed part-way through the fast-forward: `head`, `new_id`, `ref_changes` and `clean` say what it reached.
    MergeFailed,
    /// The repository could not be read again after Git ran: nothing is claimed.
    Unknown,
}

/// The result of `pull` or `confirm`. Fetch and local integration are reported apart: a pull refused after its fetch
/// may have moved remote-tracking refs (`fetch.changes`), so no message says the repository is unchanged.
#[derive(Debug, PartialEq, Serialize)]
pub(crate) struct Report {
    pub(crate) operation_id: String,
    pub(crate) refname: String,
    pub(crate) outcome: Outcome,
    pub(crate) remote: Option<String>,
    pub(crate) upstream: Option<String>,
    /// The fetch of this call; `None` when it did not run (refused or cancelled before it, or `confirm`).
    pub(crate) fetch: Option<RemoteFetch>,
    /// The branch's id when the pull was confirmed.
    pub(crate) old_id: String,
    /// Its id read at the end; `None` when unknown.
    pub(crate) new_id: Option<String>,
    /// The remote-tracking ref before the fetch (as of the previous fetch).
    pub(crate) tracking_before: Option<String>,
    /// The upstream's id on the remote, proven by this fetch (or the one being confirmed).
    pub(crate) fetched_id: Option<String>,
    /// The branch against `fetched_id`.
    pub(crate) ahead: Option<u32>,
    pub(crate) behind: Option<u32>,
    pub(crate) incoming: Vec<CommitLine>,
    pub(crate) incoming_count: Option<u32>,
    /// HEAD read after the fast-forward ran; `None` when it did not run or HEAD could not be read.
    pub(crate) head: Option<Head>,
    /// `ORIG_HEAD` after the fast-forward ran (Git sets it to the old id).
    pub(crate) orig_head: Option<String>,
    /// Every ref the fast-forward phase changed (expected: the branch only).
    pub(crate) ref_changes: Option<Vec<RefChange>>,
    /// After the fast-forward ran: no staged or unstaged change and no conflict (a submodule whose commit moved
    /// shows as changed: GitMiro never updates submodules).
    pub(crate) clean: Option<bool>,
    /// Redacted.
    pub(crate) message: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Phase {
    Fetching,
    /// Fetched; checking the repository again before the fast-forward.
    Verifying,
    /// Git is fast-forwarding: not cancellable.
    FastForwarding,
}

/// Sent as the `pull-progress` event when a phase starts.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub(crate) struct Progress {
    pub(crate) operation_id: String,
    pub(crate) phase: Phase,
    pub(crate) cancellable: bool,
}

/// What the page confirmed.
pub(crate) struct Request<'a> {
    pub(crate) branches_token: &'a str,
    pub(crate) remotes_token: &'a str,
    pub(crate) refname: &'a str,
    pub(crate) expected_id: &'a str,
    /// The upstream id the dialog showed (`tracking_id`), `None` when it showed none.
    pub(crate) upstream_id: Option<&'a str>,
}

/// The current branch and its upstream, checked.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Target {
    refname: String,
    name: String,
    local_id: String,
    remote: String,
    merge: String,
    upstream: String,
    tracking_id: Option<String>,
}

impl Target {
    fn same_upstream(&self, other: &Target) -> bool {
        (
            &self.refname,
            &self.local_id,
            &self.remote,
            &self.merge,
            &self.upstream,
        ) == (
            &other.refname,
            &other.local_id,
            &other.remote,
            &other.merge,
            &other.upstream,
        )
    }
}

/// A fetched id waiting for the user's confirmation (D4). Holds no lock: `confirm` checks everything again.
pub(crate) struct Pending {
    pub(crate) root: PathBuf,
    pub(crate) operation_id: String,
    branches_token: String,
    /// The remotes as read after the fetch: any later fetch or remote change makes the confirmation stale.
    remotes_token: String,
    target: Target,
    tracking_before: Option<String>,
    fetched_id: String,
}

fn lock(mutation: &Mutex<()>) -> MutexGuard<'_, ()> {
    mutation.lock().unwrap_or_else(PoisonError::into_inner)
}

fn ref_id(root: &Path, revision: &str) -> Result<Option<String>, String> {
    let commit = format!("{revision}^{{commit}}");
    optional_text(git_output(
        root,
        &[
            "rev-parse",
            "--verify",
            "--quiet",
            "--end-of-options",
            &commit,
        ],
    )?)
}

/// Refuses an index that hides local changes from the status (skip-worktree, assume-unchanged) or a sparse checkout:
/// Git may then update or skip files without GitMiro seeing what they held.
fn no_hidden_files(root: &Path) -> Result<(), String> {
    let sparse = git_output(
        root,
        &["config", "--type=bool", "--get", "core.sparseCheckout"],
    )?;
    if sparse.status.success() && stdout_text(&sparse) == "true" {
        return Err(
            "This working tree uses a sparse checkout, which GitMiro does not pull into; pull with Git".to_owned(),
        );
    }
    let listed = execute_ok(
        git_in(root, &["ls-files", "-v", "-z"]),
        Collect {
            stdout_limit: MAX_HISTORY_REFS_BYTES,
            ..Collect::default()
        },
    )?;
    // `h`, `s` (lower case): assume-unchanged; `S`: skip-worktree.
    let flagged = listed
        .stdout
        .split(|byte| *byte == 0)
        .filter(|record| {
            record
                .first()
                .is_some_and(|tag| tag.is_ascii_lowercase() || *tag == b'S')
        })
        .count();
    if flagged > 0 {
        return Err(format!(
            "{flagged} file(s) are marked skip-worktree or assume-unchanged in the index, so their local changes may \
             not show; clear these flags with Git before pulling here"
        ));
    }
    Ok(())
}

/// A `branch.<b>.<variable>` value that names one thing.
fn single<'a>(value: Option<&'a str>, name: &str, variable: &str) -> Result<&'a str, String> {
    match value {
        None => Err(format!(
            "'{name}' has no upstream: set one (Branches, Set upstream) before pulling"
        )),
        Some(value) if value.contains('\n') => Err(format!(
            "'{name}' has several branch.{name}.{variable} values, so its upstream is ambiguous; keep one with Git"
        )),
        Some(value) => Ok(value),
    }
}

/// The current branch and its upstream as read now, or why GitMiro does not pull it.
fn resolve(
    root: &Path,
    state: &branches::State,
    remotes: &remotes::State,
) -> Result<Target, String> {
    let (refname, name, local_id) = match &state.branches.head {
        Head::Attached { refname, name, id } => (refname, name, id),
        Head::Detached { .. } => {
            return Err("HEAD is detached: switch to a branch to pull it".to_owned());
        }
        Head::Unborn { name, .. } => {
            return Err(format!(
                "'{name}' has no commit yet, so there is nothing to fast-forward; GitMiro does not pull into it"
            ));
        }
    };
    if state.tracked_changes > 0 {
        return Err(
            "The index or the working tree has changes to tracked files: commit or discard them before pulling \
             (GitMiro does not stash)"
                .to_owned(),
        );
    }
    let branch = state
        .branches
        .local
        .iter()
        .find(|branch| branch.refname == *refname)
        .ok_or_else(|| format!("'{name}' could not be read"))?;
    if let Some(worktree) = &branch.worktree {
        return Err(format!(
            "'{name}' is also checked out in another worktree ({worktree}); pull it there with Git"
        ));
    }
    let remote = single(branch.config.remote.as_deref(), name, "remote")?;
    let merge = single(branch.config.merge.as_deref(), name, "merge")?;
    if remote == "." {
        return Err(format!(
            "The upstream of '{name}' is a local branch; GitMiro pulls from a remote only"
        ));
    }
    // It becomes a refspec of the fetch: nothing that Git would read as a pattern, a mapping, a negation or a force.
    let plain = merge.strip_prefix("refs/heads/").is_some_and(|rest| {
        !rest.is_empty()
            && !rest
                .chars()
                .any(|c| c.is_control() || c.is_whitespace() || "*:^+?[\\".contains(c))
    });
    let valid = plain
        && execute(
            git_in(root, &["check-ref-format", merge]),
            Collect::default(),
        )?
        .0
        .status
        .success();
    if !valid {
        return Err(format!(
            "The upstream of '{name}' (branch.{name}.merge = '{merge}') is not a remote branch GitMiro can pull"
        ));
    }
    let (raw, listed) = remotes::find(remotes, remote).map_err(|_| {
        format!(
            "The upstream remote of '{name}' ('{}') is not a configured remote",
            remotes::redact(remote)
        )
    })?;
    if let Some(reason) = &listed.fetch_blocked {
        return Err(format!("GitMiro does not fetch '{remote}': {reason}"));
    }
    // The URL Git contacts, after `insteadOf` (`fetch_one` checks it again right before Git runs).
    let url = remotes::effective_urls(root, remote)?;
    fetch::check_fetch_url(url.first().map_or("", String::as_str))
        .map_err(|reason| format!("GitMiro does not fetch '{remote}': {reason}"))?;
    let upstream = remotes::tracking_ref(&raw.refspecs, merge)
        .map_err(|error| format!("The upstream of '{name}' is ambiguous: {error}"))?
        .ok_or_else(|| {
            format!(
                "The refspecs of '{remote}' do not fetch '{merge}' (or a negative refspec excludes it), so its \
                 upstream cannot be resolved safely"
            )
        })?;
    if branch.upstream.as_ref().map(|shown| &shown.refname) != Some(&upstream)
        || !upstream.starts_with(&remotes::namespace(remote))
    {
        return Err(format!(
            "Git and the refspecs of '{remote}' disagree on the upstream of '{name}', so it cannot be resolved \
             safely"
        ));
    }
    no_hidden_files(root)?;
    Ok(Target {
        refname: refname.clone(),
        name: name.clone(),
        local_id: local_id.clone(),
        remote: remote.to_owned(),
        merge: merge.to_owned(),
        tracking_id: ref_id(root, &upstream)?,
        upstream,
    })
}

/// `resolve` under the page's branches token, for the branch at the id the page showed.
fn check(
    root: &Path,
    branches_token: &str,
    refname: &str,
    expected_id: &str,
    remotes: &remotes::State,
) -> Result<Target, String> {
    let state = branches::checked(root, branches_token)?;
    let target = resolve(root, &state, remotes)?;
    if target.refname != refname || target.local_id != expected_id {
        return Err(
            "The current branch changed since it was shown; reload and try again".to_owned(),
        );
    }
    Ok(target)
}

/// (ahead, behind) of `local` against `upstream`.
fn counts(root: &Path, local: &str, upstream: &str) -> Result<(u32, u32), String> {
    let range = format!("{local}...{upstream}");
    let text = crate::git_text(
        root,
        &[
            "rev-list",
            "--left-right",
            "--count",
            "--end-of-options",
            &range,
        ],
    )?;
    let parse = |count: Option<&str>| count.and_then(|count| count.trim().parse().ok());
    let mut fields = text.split_whitespace();
    parse(fields.next())
        .zip(parse(fields.next()))
        .ok_or_else(|| format!("Unexpected commit counts from Git: {text}"))
}

/// The first `MAX_LISTED` commits `upstream` has and `local` lacks, newest first.
fn incoming(root: &Path, local: &str, upstream: &str) -> Result<Vec<CommitLine>, String> {
    let range = format!("{local}..{upstream}");
    let max = format!("--max-count={MAX_LISTED}");
    let text = crate::git_text(
        root,
        &[
            "log",
            "--no-decorate",
            "--format=%H %s",
            &max,
            "--end-of-options",
            &range,
        ],
    )?;
    Ok(text
        .lines()
        .filter_map(|line| line.split_once(' '))
        .map(|(id, subject)| CommitLine {
            id: id.to_owned(),
            subject: subject.to_owned(),
        })
        .collect())
}

pub(crate) fn preview(root: &Path) -> Result<Preview, String> {
    let state = branches::read(root)?;
    let remotes = remotes::read(root)?;
    let mut preview = Preview {
        head: state.branches.head.clone(),
        remote: None,
        url: None,
        merge: None,
        upstream: None,
        tracking_id: None,
        ahead: None,
        behind: None,
        incoming: Vec::new(),
        incoming_count: None,
        untracked: state.untracked,
        blocked: None,
        branches_token: state.branches.token.clone(),
        remotes_token: remotes.remotes.token.clone(),
    };
    if let Head::Attached { refname, .. } = &state.branches.head
        && let Some(branch) = state.branches.local.iter().find(|b| b.refname == *refname)
    {
        preview.remote = branch.config.remote.as_deref().map(remotes::redact);
        preview.merge.clone_from(&branch.config.merge);
        preview.upstream = branch.upstream.as_ref().map(|up| up.refname.clone());
    }
    let target =
        match branches::refusal(root, &state).and_then(|()| resolve(root, &state, &remotes)) {
            Ok(target) => target,
            Err(reason) => {
                let secrets = remotes::secrets(&remotes, &[]);
                preview.blocked = Some(remotes::redact_text(
                    reason.trim_end_matches(". Nothing was changed"),
                    &secrets,
                ));
                return Ok(preview);
            }
        };
    preview.url = remotes::effective_urls(root, &target.remote)?
        .first()
        .map(|url| remotes::redact(url));
    preview.upstream = Some(target.upstream.clone());
    if let Some(tracking) = &target.tracking_id {
        let (ahead, behind) = counts(root, &target.local_id, tracking)?;
        (preview.ahead, preview.behind) = (Some(ahead), Some(behind));
        preview.incoming_count = Some(behind);
        preview.incoming = incoming(root, &target.local_id, tracking)?;
    }
    preview.tracking_id = target.tracking_id;
    Ok(preview)
}

impl Report {
    fn new(operation_id: &str, refname: &str, old_id: &str) -> Self {
        Self {
            operation_id: operation_id.to_owned(),
            refname: refname.to_owned(),
            outcome: Outcome::Refused,
            remote: None,
            upstream: None,
            fetch: None,
            old_id: old_id.to_owned(),
            new_id: None,
            tracking_before: None,
            fetched_id: None,
            ahead: None,
            behind: None,
            incoming: Vec::new(),
            incoming_count: None,
            head: None,
            orig_head: None,
            ref_changes: None,
            clean: None,
            message: None,
        }
    }

    fn end(mut self, outcome: Outcome, message: String) -> Self {
        self.outcome = outcome;
        self.message = Some(message);
        self
    }

    /// A refusal after the fetch ran: the local side was not changed, the remote-tracking refs may have been.
    fn refused_after_fetch(self, reason: &str) -> Self {
        let reason = reason.replace("Nothing was changed", LOCAL_KEPT);
        let reason = if reason.contains(LOCAL_KEPT) {
            reason
        } else {
            format!("{reason}. {LOCAL_KEPT}")
        };
        self.end(
            Outcome::Refused,
            format!("Fetched, but not fast-forwarded: {reason}"),
        )
    }
}

fn nothing_changed(reason: String) -> String {
    if reason.contains("Nothing was changed") {
        reason
    } else {
        format!("{reason}. Nothing was changed")
    }
}

/// The id of the first line of `FETCH_HEAD`: the `required` ref of `fetch_one`, as the remote advertised it.
fn fetched_id(root: &Path) -> Result<String, String> {
    let path = crate::git_path(root, "FETCH_HEAD")?;
    let text = fs::read_to_string(&path).map_err(|error| format!("FETCH_HEAD: {error}"))?;
    let mut fields = text.lines().next().unwrap_or_default().split('\t');
    match (fields.next(), fields.next()) {
        (Some(id), Some("")) if is_object_id(id) => Ok(id.to_owned()),
        _ => Err("FETCH_HEAD does not hold the fetched upstream".to_owned()),
    }
}

/// Pulls the current branch as the page confirmed it. The returned `Pending` (with `NeedsConfirmation`) is what
/// `confirm` accepts.
pub(crate) fn pull(
    root: &Path,
    request: &Request,
    operation_id: &str,
    context: &Context,
    progress: &mut dyn FnMut(Progress),
) -> (Report, Option<Pending>) {
    let mut report = Report::new(operation_id, request.refname, request.expected_id);
    let checked = {
        let _mutation = lock(context.mutation);
        remotes::checked(root, request.remotes_token).and_then(|shown| {
            check(
                root,
                request.branches_token,
                request.refname,
                request.expected_id,
                &shown,
            )
            .map(|target| (shown, target))
        })
    };
    let (shown, target) = match checked {
        Ok(checked) => checked,
        Err(error) => return (report.end(Outcome::Refused, nothing_changed(error)), None),
    };
    report.remote = Some(target.remote.clone());
    report.upstream = Some(target.upstream.clone());
    report.tracking_before.clone_from(&target.tracking_id);
    let mut event = |phase: Phase| {
        progress(Progress {
            operation_id: operation_id.to_owned(),
            phase,
            cancellable: phase != Phase::FastForwarding,
        });
    };

    event(Phase::Fetching);
    if context.cancel.load(Ordering::Relaxed) {
        let message = "Cancelled before the fetch started. Nothing was changed".to_owned();
        return (report.end(Outcome::FetchCancelled, message), None);
    }
    let fetch = fetch::fetch_one(
        root,
        &shown,
        &target.remote,
        false,
        Some(&target.merge),
        context,
    );
    let failure = fetch.message.clone().unwrap_or_default();
    let outcome = fetch.outcome;
    report.fetch = Some(fetch);
    let local = format!("'{}' was not changed", target.name);
    match outcome {
        FetchOutcome::Fetched => {}
        FetchOutcome::Cancelled | FetchOutcome::NotStarted => {
            return (
                report.end(Outcome::FetchCancelled, format!("{failure}; {local}")),
                None,
            );
        }
        FetchOutcome::Failed if failure.contains("couldn't find remote ref") => {
            let message = format!(
                "'{}' no longer exists on '{}': nothing was fetched and {local}. Its remote-tracking ref is kept \
                 until a fetch with prune; choose another upstream",
                target.merge, target.remote
            );
            return (report.end(Outcome::UpstreamGone, message), None);
        }
        FetchOutcome::Refused => {
            return (
                report.end(Outcome::Refused, format!("{failure}; {local}")),
                None,
            );
        }
        _ => {
            return (
                report.end(Outcome::FetchFailed, format!("{failure}; {local}")),
                None,
            );
        }
    }
    let fetched = match fetched_id(root) {
        Ok(id) => id,
        Err(error) => {
            return (
                report.refused_after_fetch(&format!("the fetched id could not be read ({error})")),
                None,
            );
        }
    };
    report.fetched_id = Some(fetched.clone());

    event(Phase::Verifying);
    let _mutation = lock(context.mutation);
    if context.cancel.load(Ordering::Relaxed) {
        let message =
            format!("Fetched; the fast-forward was cancelled before it started. {LOCAL_KEPT}");
        return (report.end(Outcome::Cancelled, message), None);
    }
    let now = match remotes::read(root) {
        Ok(now) if remotes::fetch_settings(&now) == remotes::fetch_settings(&shown) => now,
        Ok(_) => {
            return (
                report.refused_after_fetch("the remote settings changed meanwhile"),
                None,
            );
        }
        Err(error) => return (report.refused_after_fetch(&error), None),
    };
    let target_now = match check(
        root,
        request.branches_token,
        request.refname,
        request.expected_id,
        &now,
    ) {
        Ok(target_now) if !target_now.same_upstream(&target) => {
            return (
                report.refused_after_fetch("the upstream changed meanwhile"),
                None,
            );
        }
        Ok(target_now) if target_now.tracking_id.as_ref() != Some(&fetched) => {
            return (
                report.refused_after_fetch(
                    "the remote-tracking ref moved after the fetch (another program fetched?)",
                ),
                None,
            );
        }
        Ok(target_now) => target_now,
        Err(error) => return (report.refused_after_fetch(&error), None),
    };
    let secrets = remotes::secrets(&now, &[]);
    let pending = Pending {
        root: root.to_owned(),
        operation_id: operation_id.to_owned(),
        branches_token: request.branches_token.to_owned(),
        remotes_token: now.remotes.token.clone(),
        target: target_now,
        tracking_before: report.tracking_before.clone(),
        fetched_id: fetched,
    };
    integrate(
        root,
        pending,
        request.upstream_id,
        context,
        &mut event,
        report,
        &secrets,
    )
}

/// Fast-forwards to the id `pull` fetched and returned as `NeedsConfirmation`, without fetching again, once
/// everything still reads as it did then.
pub(crate) fn confirm(
    root: &Path,
    pending: Pending,
    upstream_id: &str,
    context: &Context,
    progress: &mut dyn FnMut(Progress),
) -> Report {
    let mut report = Report::new(
        &pending.operation_id,
        &pending.target.refname,
        &pending.target.local_id,
    );
    report.remote = Some(pending.target.remote.clone());
    report.upstream = Some(pending.target.upstream.clone());
    report.tracking_before.clone_from(&pending.tracking_before);
    report.fetched_id = Some(pending.fetched_id.clone());
    let stale = |reason: &str| {
        format!("{reason}: pull again to see what the remote holds now. {LOCAL_KEPT}")
    };
    if upstream_id != pending.fetched_id {
        return report.end(
            Outcome::Refused,
            stale("This is not the commit that was fetched and shown"),
        );
    }
    let _mutation = lock(context.mutation);
    let now = match remotes::checked(root, &pending.remotes_token) {
        Ok(now) => now,
        Err(_) => {
            return report.end(
                Outcome::Refused,
                stale(
                    "The remotes or remote-tracking refs changed since the new commits were shown",
                ),
            );
        }
    };
    match check(
        root,
        &pending.branches_token,
        &pending.target.refname,
        &pending.target.local_id,
        &now,
    ) {
        Ok(target) if target == pending.target => {}
        Ok(_) => {
            return report.end(
                Outcome::Refused,
                stale("The upstream changed since it was shown"),
            );
        }
        Err(error) => {
            return report.end(
                Outcome::Refused,
                error.replace("Nothing was changed", LOCAL_KEPT),
            );
        }
    }
    let secrets = remotes::secrets(&now, &[]);
    let operation_id = pending.operation_id.clone();
    let mut event = |phase: Phase| {
        progress(Progress {
            operation_id: operation_id.clone(),
            phase,
            cancellable: false,
        });
    };
    let confirmed = pending.fetched_id.clone();
    integrate(
        root,
        pending,
        Some(&confirmed),
        context,
        &mut event,
        report,
        &secrets,
    )
    .0
}

/// Compares the branch with the fetched id and fast-forwards when it is strictly behind and the id is `confirmed`.
/// Called under the mutation lock, after every check.
fn integrate(
    root: &Path,
    pending: Pending,
    confirmed: Option<&str>,
    context: &Context,
    event: &mut dyn FnMut(Phase),
    mut report: Report,
    secrets: &[String],
) -> (Report, Option<Pending>) {
    let (target, upstream) = (&pending.target, pending.fetched_id.as_str());
    let local = target.local_id.as_str();
    let undetermined = |error: String| {
        format!(
            "the ancestry of '{}' could not be determined ({error})",
            target.name
        )
    };
    let is_ancestor = |a: &str, b: &str| -> Result<bool, String> {
        let (output, _) = execute(
            git_in(
                root,
                &["merge-base", "--is-ancestor", "--end-of-options", a, b],
            ),
            Collect::default(),
        )?;
        match output.status.code() {
            Some(0) => Ok(true),
            Some(1) => Ok(false),
            _ => Err(stderr_text(&output)),
        }
    };
    let behind = match counts(root, local, upstream) {
        Ok((ahead, behind)) => {
            (report.ahead, report.behind) = (Some(ahead), Some(behind));
            behind
        }
        Err(error) => return (report.refused_after_fetch(&undetermined(error)), None),
    };
    let name = &target.name;
    if local == upstream {
        let message = format!("'{name}' is up to date with {}", target.upstream);
        return (report.end(Outcome::UpToDate, message), None);
    }
    let relation = is_ancestor(local, upstream).and_then(|forward| {
        Ok(if forward {
            None
        } else if is_ancestor(upstream, local)? {
            Some(Outcome::Ahead)
        } else {
            let (output, _) = execute(
                git_in(root, &["merge-base", "--end-of-options", local, upstream]),
                Collect::default(),
            )?;
            match output.status.code() {
                Some(0) => Some(Outcome::Diverged),
                Some(1) if output.stdout.is_empty() => Some(Outcome::Unrelated),
                _ => return Err(stderr_text(&output)),
            }
        })
    });
    let relation = match relation {
        Ok(relation) => relation,
        Err(error) => return (report.refused_after_fetch(&undetermined(error)), None),
    };
    if let Some(outcome) = relation {
        let (upstream, ahead) = (&target.upstream, report.ahead.unwrap_or_default());
        let message = match outcome {
            Outcome::Ahead => format!(
                "'{name}' is ahead of {upstream} by {ahead} commit(s): nothing to pull. {LOCAL_KEPT}"
            ),
            Outcome::Diverged => format!(
                "'{name}' and {upstream} have diverged ({ahead} local, {behind} incoming commit(s)): a fast-forward \
                 is not possible; integrate them with merge or rebase (US5.2). {LOCAL_KEPT}"
            ),
            _ => format!(
                "'{name}' and {upstream} have no common history: GitMiro does not pull it. {LOCAL_KEPT}"
            ),
        };
        return (report.end(outcome, message), None);
    }
    match incoming(root, local, upstream) {
        Ok(commits) => (report.incoming, report.incoming_count) = (commits, Some(behind)),
        Err(error) => return (report.refused_after_fetch(&undetermined(error)), None),
    }
    if confirmed != Some(upstream) {
        let message = format!(
            "{} now holds {upstream}, not the commit you confirmed: review the {behind} incoming commit(s) and \
             confirm again. {LOCAL_KEPT}",
            target.upstream
        );
        return (
            report.end(Outcome::NeedsConfirmation, message),
            Some(pending),
        );
    }
    event(Phase::FastForwarding);
    let mut report = fast_forward(root, &pending, context, report, secrets);
    // Any cancel now came too late: `pull` returned `Cancelled` for one set before, under the lock.
    if context.cancel.load(Ordering::Relaxed) {
        let note = "A cancel arrived after the fast-forward had started; it was not applied";
        report.message = Some(match report.message.take() {
            Some(message) => format!("{message}. {note}"),
            None => note.to_owned(),
        });
    }
    (report, None)
}

/// `git merge --ff-only <id>`, then what Git reached, read back.
fn fast_forward(
    root: &Path,
    pending: &Pending,
    context: &Context,
    mut report: Report,
    secrets: &[String],
) -> Report {
    let (target, to) = (&pending.target, pending.fetched_id.as_str());
    let before = fetch::snapshot(root).ok();
    let orig_head_before = ref_id(root, "ORIG_HEAD").ok().flatten();
    let mut command = (context.git)();
    // `--no-squash`: `branch.<b>.mergeOptions=--squash` would otherwise beat `--ff-only` (measured). No
    // `--[no-]verify-signatures`: the user's policy applies (D4 rulings). `merge` has no submodule option:
    // `submodule.recurse=false` guards against a Git that would honour the setting.
    command
        .arg("-C")
        .arg(root)
        .args([
            "-c",
            "submodule.recurse=false",
            "merge",
            "--ff-only",
            "--no-squash",
            "--no-autostash",
            "--no-overwrite-ignore",
            "--no-edit",
            "--quiet",
            to,
        ])
        .env("LC_ALL", "C")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    // Not cancellable: only the commit timeout (a hook that never ends) stops it.
    let error = match execute(
        command,
        Collect {
            stop: Stop::After(GIT_COMMIT_TIMEOUT),
            ..Collect::default()
        },
    ) {
        Ok((output, _)) if output.status.success() => None,
        Ok((output, _)) => Some(
            [stderr_text(&output), stdout_text(&output)]
                .into_iter()
                .find(|text| !text.is_empty())
                .unwrap_or_else(|| format!("Git merge failed with {}", output.status)),
        ),
        Err(error) => Some(error),
    }
    .map(|error| remotes::redact_text(&error, secrets));
    report.orig_head = ref_id(root, "ORIG_HEAD").ok().flatten();
    if let (Some(before), Ok(after)) = (&before, fetch::snapshot(root)) {
        report.ref_changes = Some(fetch::diff(before, &after, "").0);
    }
    let said = error
        .clone()
        .unwrap_or_else(|| "Git reported success".to_owned());
    let now = match branches::read(root) {
        Ok(now) => now,
        Err(read_error) => {
            let message = format!(
                "Could not tell whether '{}' was fast-forwarded ({said}): the repository could not be read again \
                 ({read_error}). Reload it and review the status before going on",
                target.name
            );
            return report.end(Outcome::Unknown, message);
        }
    };
    report.new_id = now
        .branches
        .local
        .iter()
        .find(|branch| branch.refname == target.refname)
        .map(|branch| branch.id.clone());
    report.clean = Some(now.tracked_changes == 0 && !now.conflicts);
    report.head = Some(now.branches.head.clone());
    let on = |id: &str| matches!(&now.branches.head, Head::Attached { refname, id: at, .. } if *refname == target.refname && at == id);
    let name = &target.name;
    if on(to) {
        let message = match error {
            None => format!(
                "Fast-forwarded '{name}' from {} to {to} ({} commit(s))",
                target.local_id,
                report.incoming_count.unwrap_or_default()
            ),
            Some(error) => format!(
                "Fast-forwarded '{name}' to {to}, but Git reported an error afterwards: {error}"
            ),
        };
        let outcome = Outcome::FastForwarded;
        return report.end(outcome, message);
    }
    if on(&target.local_id) && now.branches.token == pending.branches_token && error.is_some() {
        // Git writes ORIG_HEAD before some of its checks refuse (an untracked file in the way, measured).
        let orig_head = match &report.orig_head {
            Some(id) if report.orig_head != orig_head_before => {
                format!(" Git set ORIG_HEAD to {id}.")
            }
            _ => String::new(),
        };
        return report.end(
            Outcome::Refused,
            format!("Git refused the fast-forward: {said}. {LOCAL_KEPT}.{orig_head}"),
        );
    }
    report.end(
        Outcome::MergeFailed,
        format!(
            "The fast-forward of '{name}' did not complete ({said}). HEAD is now {}; nothing was rolled back: \
             review the status before going on",
            match &now.branches.head {
                Head::Attached { name, id, .. } => format!("on '{name}' at {id}"),
                Head::Detached { id } => format!("detached at {id}"),
                Head::Unborn { name, .. } => format!("on '{name}', which has no commit"),
            }
        ),
    )
}

#[cfg(test)]
#[path = "pull_tests.rs"]
mod tests;
