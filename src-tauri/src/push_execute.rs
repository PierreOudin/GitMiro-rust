//! Execute one confirmed ref update through the frozen Git transport.
use super::{
    Intent, Issue, Mode, Pending, RemoteRef, Repository, Snapshot, Target, UnknownReason,
    observe_ref, source,
};
use crate::{
    Collect, Stop, collect_output, execute_ok, fetch, git_in, git_output, is_object_id,
    network_error,
};
use serde::Serialize;
use std::{
    path::Path,
    process::Output,
    sync::{Arc, Mutex, PoisonError, atomic::Ordering},
};

#[derive(Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Outcome {
    AlreadyUpToDate,
    FastForwarded,
    Published,
    ForceWithLeaseSucceeded,
    LeaseStale,
    NonFastForward,
    HookRejected,
    ServerRejected,
    CancelledBeforeLaunch,
    RemoteUnknown,
}

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
enum Phase {
    Preparing,
    Transferring,
    UpdatingLocalState,
    Finished,
}

#[derive(Clone, Serialize)]
pub(crate) struct Progress<'a> {
    operation_id: &'a str,
    phase: Phase,
    cancellable: bool,
}

#[derive(Serialize)]
pub(crate) struct PushReport {
    operation_id: String,
    #[serde(flatten)]
    target: Target,
    expected_remote: RemoteRef,
    outcome: Outcome,
    unknown_reason: Option<UnknownReason>,
    verification_token: Option<String>,
    tracking: Option<LocalUpdate>,
    upstream: Option<LocalUpdate>,
}

#[derive(Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
enum LocalUpdate {
    Updated { refname: String },
    Unchanged { refname: String },
    Skipped { message: &'static str },
    Unconfirmed { message: &'static str },
}

pub(super) struct Recovery {
    token: String,
    intent: Arc<Intent>,
    previous: RemoteRef,
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
enum Comparison {
    MatchesSource,
    MatchesPrevious,
    Different,
}

#[derive(Serialize)]
pub(crate) struct RemoteCheck {
    operation_id: String,
    #[serde(flatten)]
    target: Target,
    expected_remote: RemoteRef,
    remote_state: RemoteRef,
    comparison: Comparison,
}

pub(crate) fn confirmed_push(
    root: &Path,
    token: &str,
    typed_destination: Option<&str>,
    operation_id: &str,
    context: &fetch::Context<'_>,
    pending: &Mutex<Pending>,
    notify: &mut impl FnMut(Progress<'_>),
) -> Result<PushReport, Issue> {
    let mut progress = |phase| {
        notify(Progress {
            operation_id,
            phase,
            cancellable: matches!(phase, Phase::Preparing | Phase::Transferring),
        });
    };
    progress(Phase::Preparing);
    let result = run(
        root,
        token,
        typed_destination,
        operation_id,
        context,
        pending,
        &mut progress,
    );
    progress(Phase::Finished);
    result
}

fn run(
    root: &Path,
    token: &str,
    typed_destination: Option<&str>,
    operation_id: &str,
    context: &fetch::Context<'_>,
    pending: &Mutex<Pending>,
    progress: &mut impl FnMut(Phase),
) -> Result<PushReport, Issue> {
    let (intent, scratch, mut child, hook_refusal, tracking_before, mut report) = {
        let _mutation = context
            .mutation
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let mut pending = pending.lock().unwrap_or_else(PoisonError::into_inner);
        pending.check_confirmation(root, token, typed_destination)?;
        let Some((_, Snapshot::Confirmation { intent, remote, .. })) = pending.0.take() else {
            return Err(Issue::SnapshotStale);
        };
        let report = PushReport {
            operation_id: operation_id.to_owned(),
            target: intent.target.clone(),
            expected_remote: remote,
            outcome: Outcome::CancelledBeforeLaunch,
            unknown_reason: None,
            verification_token: None,
            tracking: None,
            upstream: None,
        };
        if context.cancel.load(Ordering::Relaxed) {
            return Ok(report);
        }
        let scratch =
            super::Scratch::new(&intent.repository.object_format).map_err(Issue::refused)?;
        let mut command = intent
            .transport
            .command(&scratch, root, (context.git)())
            .map_err(Issue::refused)?;
        let hook_refusal = intent
            .transport
            .install_push_hook(&scratch, root, &mut command)
            .map_err(Issue::refused)?;
        let expected = match &report.expected_remote {
            RemoteRef::Present { id } => id.as_str(),
            RemoteRef::Absent => "",
        };
        let lease = format!(
            "--force-with-lease={}:{}",
            intent.target.destination, expected
        );
        command
            .args([
                "-c",
                "push.negotiate=false",
                "push",
                "--porcelain",
                "--no-follow-tags",
                "--no-signed",
                "--recurse-submodules=no",
                "--receive-pack=git-receive-pack",
                &lease,
                "--",
                &intent.target.remote,
                &intent.target.refspec,
            ])
            .env("GIT_OBJECT_DIRECTORY", &intent.repository.objects)
            .env("GIT_HTTP_LOW_SPEED_LIMIT", "1")
            .env(
                "GIT_HTTP_LOW_SPEED_TIME",
                context.stall.as_secs().to_string(),
            );
        #[cfg(unix)]
        std::os::unix::process::CommandExt::process_group(&mut command, 0);
        let tracking_before = intent
            .tracking_ref
            .as_deref()
            .filter(|_| intent.transport.shares_fetch_destination())
            .and_then(|refname| tracking_id(root, refname).ok());
        if context.cancel.load(Ordering::Relaxed) {
            return Ok(report);
        }
        let child = command
            .spawn()
            .map_err(|_| Issue::unavailable("Could not start Git push"))?;
        (
            intent,
            scratch,
            child,
            hook_refusal,
            tracking_before,
            report,
        )
    };

    progress(Phase::Transferring);
    let collected = collect_output(
        &mut child,
        Collect {
            stop: Stop::WhenSet(context.cancel),
            ..Collect::default()
        },
    );
    let output = collected.as_ref().ok().map(|(output, _)| output);
    report.outcome = output
        .and_then(|output| classify(output, &report))
        .unwrap_or_else(|| {
            if output.is_some_and(|output| !output.status.success()) && hook_refusal.is_file() {
                Outcome::HookRejected
            } else {
                Outcome::RemoteUnknown
            }
        });
    drop(scratch);

    match report.outcome {
        Outcome::RemoteUnknown => {
            report.unknown_reason = Some(if context.cancel.load(Ordering::Relaxed) {
                UnknownReason::Cancelled
            } else if output.is_some_and(|output| {
                network_error(output, "push").starts_with("Authentication failed:")
            }) {
                UnknownReason::Authentication
            } else if output.is_some_and(|output| {
                let stderr = String::from_utf8_lossy(&output.stderr);
                stderr.contains("Operation too slow") || stderr.contains("Operation timed out")
            }) {
                UnknownReason::Timeout
            } else if output.is_some_and(|output| output.status.success()) {
                UnknownReason::InvalidResponse
            } else {
                UnknownReason::Transport
            });
            let token = uuid::Uuid::new_v4().to_string();
            report.verification_token = Some(token.clone());
            pending.lock().unwrap_or_else(PoisonError::into_inner).1 = Some(Recovery {
                token,
                intent,
                previous: report.expected_remote.clone(),
            });
        }
        // A tag publication changes no local ref (GM-103).
        Outcome::AlreadyUpToDate
        | Outcome::FastForwarded
        | Outcome::Published
        | Outcome::ForceWithLeaseSucceeded
            if intent.target.tag.is_none() =>
        {
            progress(Phase::UpdatingLocalState);
            let _mutation = context
                .mutation
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            update_local(root, &intent, tracking_before, &mut report);
        }
        _ => (),
    }
    Ok(report)
}

fn classify(output: &Output, report: &PushReport) -> Option<Outcome> {
    let text = std::str::from_utf8(&output.stdout).ok()?;
    let mut rows = text
        .lines()
        .filter(|line| line.as_bytes().get(1) == Some(&b'\t'));
    let mut row = rows.next()?.splitn(3, '\t');
    let (flag, refspec, summary) = (row.next()?, row.next()?, row.next()?);
    if rows.next().is_some() || refspec != report.target.refspec {
        return None;
    }
    if output.status.success() && text.lines().last() == Some("Done") {
        match flag {
            "=" if matches!(&report.expected_remote, RemoteRef::Present { id } if id == &report.target.source_id) => {
                Some(Outcome::AlreadyUpToDate)
            }
            // GM-103: the tag was observed absent, but another writer sent this
            // exact object first. Git wrote nothing; the remote holds our OID.
            "=" if report.target.tag.is_some() => Some(Outcome::AlreadyUpToDate),
            // Git checks equality before checking the lease. In this case
            // another writer already sent this OID, and Git wrote nothing.
            "=" => Some(Outcome::LeaseStale),
            " " if matches!(report.expected_remote, RemoteRef::Present { .. }) => {
                Some(Outcome::FastForwarded)
            }
            "*" if matches!(report.expected_remote, RemoteRef::Absent) => Some(Outcome::Published),
            "+" if report.target.mode == Mode::ForceWithLease => {
                Some(Outcome::ForceWithLeaseSucceeded)
            }
            _ => None,
        }
    } else if flag == "!" {
        if summary.starts_with("[rejected] (stale info)")
            || summary.starts_with("[rejected] (already exists)")
        {
            Some(Outcome::LeaseStale)
        } else if summary.starts_with("[rejected] (non-fast-forward)")
            || summary.starts_with("[rejected] (fetch first)")
        {
            Some(Outcome::NonFastForward)
        } else if summary.starts_with("[remote rejected]") {
            Some(Outcome::ServerRejected)
        } else {
            None
        }
    } else {
        None
    }
}

fn tracking_id(root: &Path, refname: &str) -> Result<Option<String>, ()> {
    let symbolic = git_output(root, &["symbolic-ref", "--quiet", refname]).map_err(|_| ())?;
    if symbolic.status.code() != Some(1) {
        return Err(());
    }
    let value = git_output(
        root,
        &[
            "rev-parse",
            "--verify",
            "--quiet",
            "--end-of-options",
            refname,
        ],
    )
    .map_err(|_| ())?;
    let id = crate::stdout_text(&value);
    match value.status.code() {
        Some(0) if is_object_id(&id) => Ok(Some(id)),
        Some(1) => Ok(None),
        _ => Err(()),
    }
}

fn update_local(
    root: &Path,
    intent: &Intent,
    before: Option<Option<String>>,
    report: &mut PushReport,
) {
    let skipped = |message| LocalUpdate::Skipped { message };
    let skip = if !intent.transport.shares_fetch_destination()
        && (intent.tracking_ref.is_some() || intent.request.set_upstream)
    {
        Some("The fetch destination is not the single confirmed push destination")
    } else if intent.tracking_ref.is_some() && before.is_none() {
        Some("The local tracking ref could not be read safely before push")
    } else if intent.tracking_ref.is_some() && intent.revalidate(root).is_err() {
        Some("The local branch or remote configuration changed during push")
    } else {
        None
    };
    if let Some(message) = skip {
        report.tracking = Some(skipped(message));
        if intent.request.set_upstream {
            report.upstream = Some(skipped(message));
        }
        return;
    }
    let (Some(tracking), Some(before)) = (&intent.tracking_ref, before) else {
        return;
    };
    let id = &intent.target.source_id;
    let old = before.unwrap_or_else(|| "0".repeat(id.len()));
    let update = if &old == id {
        matches!(tracking_id(root, tracking), Ok(Some(current)) if current == *id)
    } else {
        let command = git_in(root, &["update-ref", "--no-deref", tracking, id, &old]);
        execute_ok(command, Collect::default()).is_ok()
    };
    if !update {
        report.tracking = Some(LocalUpdate::Unconfirmed {
            message: "Could not confirm the local tracking ref update",
        });
        if intent.request.set_upstream {
            report.upstream = Some(skipped("The local tracking ref was not confirmed"));
        }
        return;
    }
    report.tracking = Some(if &old == id {
        LocalUpdate::Unchanged {
            refname: tracking.clone(),
        }
    } else {
        LocalUpdate::Updated {
            refname: tracking.clone(),
        }
    });
    if !intent.request.set_upstream {
        return;
    }
    if intent.revalidate(root).is_err()
        || !matches!(tracking_id(root, tracking), Ok(Some(current)) if current == *id)
    {
        report.upstream = Some(skipped(
            "The local branch or remote configuration changed after push",
        ));
        return;
    }
    let branch = intent
        .target
        .source_ref
        .strip_prefix("refs/heads/")
        .expect("checked branch ref");
    let mut command = git_in(
        root,
        &[
            "branch",
            &format!("--set-upstream-to={tracking}"),
            "--",
            branch,
        ],
    );
    command
        .env("GIT_ALLOW_PROTOCOL", "")
        .env("GIT_NO_LAZY_FETCH", "1");
    let written = execute_ok(command, Collect::default()).is_ok();
    let matches_target = || {
        source(root).is_ok_and(|(current, actual, upstream)| {
            current == intent.target.source_ref
                && actual == *id
                && upstream.as_deref() == Some(tracking)
        }) && super::Config::read(root).is_ok_and(|config| {
            config
                .values(&format!("branch.{branch}.remote"))
                .last()
                .flatten()
                == Some(intent.request.remote.as_str())
                && config
                    .values(&format!("branch.{branch}.merge"))
                    .eq([Some(intent.request.destination.as_str())])
        })
    };
    report.upstream = Some(if written && matches_target() {
        LocalUpdate::Updated {
            refname: tracking.clone(),
        }
    } else {
        LocalUpdate::Unconfirmed {
            message: "Could not confirm the upstream configuration",
        }
    });
}

pub(crate) fn recheck(
    root: &Path,
    token: &str,
    operation_id: &str,
    context: &fetch::Context<'_>,
    pending: &Mutex<Pending>,
) -> Result<RemoteCheck, Issue> {
    let (intent, previous) = {
        let pending = pending.lock().unwrap_or_else(PoisonError::into_inner);
        let recovery = pending
            .1
            .as_ref()
            .filter(|entry| entry.token == token && entry.intent.repository.root == root)
            .ok_or(Issue::SnapshotStale)?;
        (Arc::clone(&recovery.intent), recovery.previous.clone())
    };
    if Repository::read(root).ok().as_ref() != Some(&intent.repository) {
        return Err(Issue::SnapshotStale);
    }
    let observed = observe_ref(&intent, context)?;
    if Repository::read(root).ok().as_ref() != Some(&intent.repository)
        || pending
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .1
            .as_ref()
            .is_none_or(|recovery| recovery.token != token)
    {
        return Err(Issue::SnapshotStale);
    }
    let comparison = if matches!(&observed, RemoteRef::Present { id } if id == &intent.target.source_id)
    {
        Comparison::MatchesSource
    } else if observed == previous {
        Comparison::MatchesPrevious
    } else {
        Comparison::Different
    };
    Ok(RemoteCheck {
        operation_id: operation_id.to_owned(),
        target: intent.target.clone(),
        expected_remote: previous,
        remote_state: observed,
        comparison,
    })
}
