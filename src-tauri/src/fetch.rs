//! GM-93 (US5.4): fetch one remote or every remote of the open repository, prune only when asked, report what each
//! fetch changed, and stop when the user cancels. Contracts: `docs/gm91-remotes-fetch-audit.md` sections 5.5 to 5.10, 8
//! and 9; Git behaviour measured in `docs/gm93/`.
//!
//! Every fetch is started by the user (no background, open or timer fetch). The remotes must still read as the page's
//! `token`, checked under the mutation lock; the remote's settings are read again before each remote. Git runs
//! with separate arguments, `--` before the name, and with options that override every setting able to widen what it
//! writes: the checked refspecs given explicitly with `--refmap=` (the configured ones are ignored), `--no-tags`,
//! `--no-prune-tags`, `--prune` or `--no-prune` as asked, `--upload-pack=git-upload-pack`, `--no-recurse-submodules`,
//! `--atomic`, no automatic maintenance, `remote.<name>.followRemoteHEAD=never` (GM-105) and `GIT_ALLOW_PROTOCOL`. What
//! changed is computed from the refs read before and after each remote, also after a failure or a cancellation; nothing
//! is claimed when they cannot be read.

use crate::{
    CLONE_PROTOCOLS, Collect, MAX_HISTORY_REFS_BYTES, Stop, execute, execute_ok, git_in,
    looks_like_option, network_error,
    remotes::{self, REF_FORMAT, RemoteRef, State},
};
use serde::Serialize;
use std::{
    collections::BTreeMap,
    path::Path,
    process::{Command, Stdio},
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

/// What happened to one remote of a fetch.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Outcome {
    /// Git is fetching it (progress events only).
    Running,
    Fetched,
    /// GitMiro or Git refused it for safety (refspec, URL, transport, changed settings); Git wrote nothing for it.
    Refused,
    Failed,
    /// The transfer stalled for longer than the stall limit, or the connection timed out.
    TimedOut,
    /// Cancelled while Git ran: `changes` says what Git wrote before it stopped.
    Cancelled,
    /// Cancelled before its turn: Git did not run for it.
    NotStarted,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub(crate) struct RefChange {
    pub(crate) refname: String,
    /// `None`: created.
    pub(crate) old_id: Option<String>,
    /// `None`: deleted (pruned).
    pub(crate) new_id: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub(crate) struct RemoteFetch {
    pub(crate) remote: String,
    pub(crate) outcome: Outcome,
    /// Changes under `refs/remotes/<name>/`, read before and after Git ran. `None` when Git did not run, or when the
    /// refs could not be read again (then `message` says so and nothing is claimed).
    pub(crate) changes: Option<Vec<RefChange>>,
    /// Refs outside that namespace that changed while Git ran: another program (a commit, a terminal), never the
    /// checked refspecs. `None` as for `changes`.
    pub(crate) other_changes: Option<Vec<RefChange>>,
    /// Why it was refused, failed or stopped, redacted.
    pub(crate) message: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub(crate) struct FetchReport {
    pub(crate) operation_id: String,
    pub(crate) prune: bool,
    /// One entry per remote, in config order (fetch all) or the one asked for.
    pub(crate) remotes: Vec<RemoteFetch>,
}

/// Sent as the `fetch-progress` event when a remote starts and when it ends. Git gives no reliable overall
/// percentage for a fetch, so progress is per remote (`index` of `total`), each remote indeterminate while it runs.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub(crate) struct FetchProgress {
    pub(crate) operation_id: String,
    pub(crate) remote: String,
    /// 1-based.
    pub(crate) index: usize,
    pub(crate) total: usize,
    pub(crate) outcome: Outcome,
}

/// The fetch or pull running in the app (one network operation at a time, GM-97 shares the slot), and a cancel that
/// arrived before its operation started (IPC calls may cross).
#[derive(Default)]
pub(crate) struct Fetches(Mutex<Slots>);

#[derive(Default)]
struct Slots {
    /// Pull and push also block the index and branch writers.
    running: Option<(String, Arc<AtomicBool>, Operation)>,
    cancelled_early: Option<String>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Operation {
    Fetch,
    Pull,
    Push,
}

/// The slot of the running fetch, freed when dropped, whatever the way the fetch ended.
pub(crate) struct Running<'a> {
    fetches: &'a Fetches,
    pub(crate) cancel: Arc<AtomicBool>,
}

impl Drop for Running<'_> {
    fn drop(&mut self) {
        self.fetches.slots().running = None;
    }
}

impl Fetches {
    fn slots(&self) -> std::sync::MutexGuard<'_, Slots> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Takes the slot for the fetch `operation_id`. One fetch or pull at a time; a cancel sent earlier for this id
    /// applies.
    pub(crate) fn start(&self, operation_id: &str) -> Result<Running<'_>, String> {
        self.take(operation_id, Operation::Fetch)
    }

    /// Takes the slot for the pull `operation_id` (GM-97), as `start`.
    pub(crate) fn start_pull(&self, operation_id: &str) -> Result<Running<'_>, String> {
        self.take(operation_id, Operation::Pull)
    }

    pub(crate) fn start_push(&self, operation_id: &str) -> Result<Running<'_>, String> {
        self.take(operation_id, Operation::Push)
    }

    fn take(&self, operation_id: &str, operation: Operation) -> Result<Running<'_>, String> {
        if operation_id.is_empty()
            || operation_id.len() > 64
            || !operation_id
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
        {
            return Err("Invalid fetch operation id".to_owned());
        }
        let mut slots = self.slots();
        if slots.running.is_some() {
            return Err(
                "A network operation is already running; wait for it to finish or cancel it"
                    .to_owned(),
            );
        }
        let early = slots.cancelled_early.take().as_deref() == Some(operation_id);
        let cancel = Arc::new(AtomicBool::new(early));
        slots.running = Some((operation_id.to_owned(), Arc::clone(&cancel), operation));
        Ok(Running {
            fetches: self,
            cancel,
        })
    }

    /// Cancels the fetch `operation_id`: stops its Git process tree and the remotes after it. Idempotent; never
    /// touches another operation. Returns whether that fetch was running; otherwise the cancel is kept for a fetch with
    /// this id that has not started yet.
    pub(crate) fn cancel(&self, operation_id: &str) -> bool {
        let mut slots = self.slots();
        match &slots.running {
            Some((id, cancel, _)) if id == operation_id => {
                cancel.store(true, Ordering::Relaxed);
                true
            }
            _ => {
                slots.cancelled_early = Some(operation_id.to_owned());
                false
            }
        }
    }

    pub(crate) fn is_running(&self) -> bool {
        self.slots().running.is_some()
    }

    pub(crate) fn pull_running(&self) -> bool {
        self.slots()
            .running
            .as_ref()
            .is_some_and(|(_, _, operation)| *operation == Operation::Pull)
    }

    pub(crate) fn push_running(&self) -> bool {
        self.slots()
            .running
            .as_ref()
            .is_some_and(|(_, _, operation)| *operation == Operation::Push)
    }
}

/// How a fetch runs Git: `git_command` in the app; tests add their own `-c` settings (no credential helper).
pub(crate) struct Context<'a> {
    pub(crate) git: fn() -> Command,
    /// The index/config writers' lock, held while the request is checked.
    pub(crate) mutation: &'a Mutex<()>,
    pub(crate) cancel: &'a AtomicBool,
    /// An HTTP transfer receiving nothing for this long fails (`GIT_HTTP_LOW_SPEED_*`).
    pub(crate) stall: Duration,
}

/// Fetches `remote`, or every remote in config order when `None`, one after the other: a failed or refused remote does
/// not stop the next ones, a cancel stops the running one and starts no other. `Err` only when nothing ran (stale
/// token, unknown remote, unreadable remotes).
pub(crate) fn fetch(
    root: &Path,
    token: &str,
    remote: Option<&str>,
    prune: bool,
    operation_id: &str,
    context: &Context,
    progress: &mut dyn FnMut(FetchProgress),
) -> Result<FetchReport, String> {
    let (shown, names) = {
        let _mutation = context
            .mutation
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let state = remotes::checked(root, token)?;
        let names: Vec<String> = match remote {
            Some(name) => vec![remotes::find(&state, name)?.0.name.clone()],
            None => state.raw.iter().map(|raw| raw.name.clone()).collect(),
        };
        (state, names)
    };
    let total = names.len();
    let mut report = FetchReport {
        operation_id: operation_id.to_owned(),
        prune,
        remotes: Vec::new(),
    };
    for (index, name) in names.into_iter().enumerate() {
        let mut event = |outcome| {
            progress(FetchProgress {
                operation_id: operation_id.to_owned(),
                remote: name.clone(),
                index: index + 1,
                total,
                outcome,
            });
        };
        let result = if context.cancel.load(Ordering::Relaxed) {
            not_run(
                &name,
                Outcome::NotStarted,
                "Not fetched: the fetch was cancelled before its turn".to_owned(),
            )
        } else {
            event(Outcome::Running);
            fetch_one(root, &shown, &name, prune, None, context)
        };
        event(result.outcome);
        report.remotes.push(result);
    }
    Ok(report)
}

fn not_run(name: &str, outcome: Outcome, message: String) -> RemoteFetch {
    RemoteFetch {
        remote: name.to_owned(),
        outcome,
        changes: None,
        other_changes: None,
        message: Some(message),
    }
}

/// Every ref of the repository.
pub(crate) fn snapshot(root: &Path) -> Result<Vec<RemoteRef>, String> {
    let output = execute_ok(
        git_in(root, &["for-each-ref", REF_FORMAT]),
        Collect {
            stdout_limit: MAX_HISTORY_REFS_BYTES,
            ..Collect::default()
        },
    )?;
    Ok(remotes::parse_refs(&output.stdout))
}

/// The refs that differ, by name, split into those under `namespace` and the others.
pub(crate) fn diff(
    before: &[RemoteRef],
    after: &[RemoteRef],
    namespace: &str,
) -> (Vec<RefChange>, Vec<RefChange>) {
    let index = |refs: &[RemoteRef]| -> BTreeMap<String, RemoteRef> {
        refs.iter()
            .map(|reference| (reference.refname.clone(), reference.clone()))
            .collect()
    };
    let (old, new) = (index(before), index(after));
    let mut names: Vec<&String> = old.keys().chain(new.keys()).collect();
    names.sort();
    names.dedup();
    names
        .into_iter()
        .filter(|name| old.get(*name) != new.get(*name))
        .map(|name| RefChange {
            refname: name.clone(),
            old_id: old.get(name).map(|reference| reference.id.clone()),
            new_id: new.get(name).map(|reference| reference.id.clone()),
        })
        .partition(|change| change.refname.starts_with(namespace))
}

/// A URL Git may fetch from for an existing remote, as rewritten by `insteadOf`: the clone transports, no remote
/// helper, nothing ssh or Git could read as an option. Unlike add (`check_url` in remotes.rs), a password in the URL
/// and a relative path are kept for remotes configured outside GitMiro (owner decision, audit 7.5): Git resolves the
/// path against the working tree, where GitMiro runs it.
pub(crate) fn check_fetch_url(url: &str) -> Result<(), String> {
    let refused = |why: &str| Err(format!("its URL {why}"));
    let transport_end = url
        .find(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.')))
        .unwrap_or(url.len());
    if url.is_empty() || url.chars().any(char::is_control) {
        return refused("is empty or holds control characters");
    }
    if url.starts_with('-') {
        return refused("starts with '-', which Git could read as an option");
    }
    if url[transport_end..].starts_with("::") {
        return refused(
            "names a remote helper (<transport>::); GitMiro fetches over HTTPS, HTTP, SSH or a local path only",
        );
    }
    if let Some((scheme, rest)) = url.split_once("://") {
        let authority = rest.split('/').next().unwrap_or_default();
        let (user_info, host) = authority.rsplit_once('@').unwrap_or(("", authority));
        let user = user_info.split(':').next().unwrap_or_default();
        let scheme = scheme.to_ascii_lowercase();
        if !CLONE_PROTOCOLS.contains(&scheme.as_str()) {
            return refused(&format!(
                "uses '{scheme}://'; GitMiro fetches over HTTPS, HTTP, SSH or a local path only"
            ));
        }
        if (host.is_empty() && scheme != "file")
            || looks_like_option(host)
            || looks_like_option(user)
        {
            return refused("has a host or user that ssh could read as an option");
        }
        return Ok(());
    }
    if Path::new(url).is_absolute() {
        return Ok(());
    }
    // scp-like `[user@]host:path` when a colon comes before any slash, else a relative local path.
    match url.split_once(':') {
        Some((host, _)) if !host.contains(['/', '\\']) => {
            let name = host.rsplit_once('@').map_or(host, |(_, name)| name);
            let user = host.rsplit_once('@').map_or("", |(user, _)| user);
            if name.len() <= 1 {
                refused("could be a drive-relative Windows path or an SSH host; write it in full")
            } else if looks_like_option(name) || looks_like_option(user) {
                refused("has a host or user that ssh could read as an option")
            } else {
                Ok(())
            }
        }
        _ => Ok(()),
    }
}

/// The variable that carries `never` to `--config-env=remote.<name>.followRemoteHEAD` (GM-105).
const FOLLOW_REMOTE_HEAD: &str = "GITMIRO_FOLLOW_REMOTE_HEAD";

/// Git's messages (LC_ALL=C) for a transfer that stalled or a connection that timed out.
const TIMEOUT_ERRORS: [&str; 3] = ["Operation too slow", "timed out", "Timeout was reached"];

/// Fetches the remote `name`. `required` (GM-97): a remote ref, `refs/heads/<x>`, that must exist on the remote. It is
/// added first as a refspec without destination: it writes nothing but `FETCH_HEAD` (first line, forced with
/// `--write-fetch-head`), and when the remote no longer has it the whole fetch fails before writing any ref
/// (`couldn't find remote ref`), so a stale remote-tracking ref is never taken for the remote's state.
pub(crate) fn fetch_one(
    root: &Path,
    shown: &State,
    name: &str,
    prune: bool,
    required: Option<&str>,
    context: &Context,
) -> RemoteFetch {
    let refused = |message: String| not_run(name, Outcome::Refused, message);
    // The settings again, right before Git runs: a remote changed since the page showed it is not fetched. An upstream
    // set meanwhile (`branch.*`) does not change what Git fetches or writes, so it does not stop the next remotes.
    let state = match remotes::read(root) {
        Ok(state) => state,
        Err(error) => {
            return not_run(
                name,
                Outcome::Failed,
                format!("Could not read the remotes: {error}"),
            );
        }
    };
    let secrets = remotes::secrets(&state, &[]);
    let redact = |text: &str| remotes::redact_text(text, &secrets);
    if remotes::fetch_settings(&state) != remotes::fetch_settings(shown)
        || state.effective != shown.effective
    {
        return refused(
            "Not fetched: the remote settings changed since they were shown; reload the remotes and try again"
                .to_owned(),
        );
    }
    let (raw, listed) = match remotes::find(&state, name) {
        Ok(found) => found,
        Err(error) => return refused(error),
    };
    if let Some(reason) = &listed.fetch_blocked {
        return refused(redact(&format!(
            "GitMiro does not fetch '{name}': {reason}"
        )));
    }
    // What Git contacts: the first URL, after `insteadOf`.
    let url = match remotes::effective_urls(root, name) {
        Ok(urls) => urls.into_iter().next().unwrap_or_default(),
        Err(error) => {
            return not_run(
                name,
                Outcome::Failed,
                redact(&format!("Could not read the URL of '{name}': {error}")),
            );
        }
    };
    if let Err(reason) = check_fetch_url(&url) {
        return refused(redact(&format!(
            "GitMiro does not fetch '{name}': {reason}"
        )));
    }
    let before = match snapshot(root) {
        Ok(refs) => refs,
        Err(error) => {
            return not_run(
                name,
                Outcome::Failed,
                format!("Not fetched: the refs could not be read: {error}"),
            );
        }
    };

    let mut command = (context.git)();
    command
        .arg("-C")
        .arg(root)
        // GM-105: Git 2.48 and 2.49 also apply followRemoteHEAD (default "create") to refspecs given on the command
        // line, so they create or move refs/remotes/<name>/HEAD outside the checked refspecs; Git 2.50 limits it to the
        // configured ones (git c834d1a7). `--config-env` (Git 2.31+) splits at the last '=', so any remote name works,
        // and adds to the inherited command-line settings after them, so it wins without touching GIT_CONFIG_*.
        .arg(format!(
            "--config-env=remote.{name}.followRemoteHEAD={FOLLOW_REMOTE_HEAD}"
        ))
        .env(FOLLOW_REMOTE_HEAD, "never")
        .arg("fetch")
        .args([
            "--atomic",
            "--refmap=",
            "--upload-pack=git-upload-pack",
            "--no-recurse-submodules",
            "--no-tags",
            "--no-prune-tags",
            "--no-auto-maintenance",
            "--no-write-commit-graph",
            if prune { "--prune" } else { "--no-prune" },
        ])
        .args(required.map(|_| "--write-fetch-head"))
        .args(["--", name])
        .args(required)
        .args(&raw.refspecs)
        .env("LC_ALL", "C")
        .env("GIT_ALLOW_PROTOCOL", CLONE_PROTOCOLS.join(":"))
        .env("GIT_HTTP_LOW_SPEED_LIMIT", "1")
        .env(
            "GIT_HTTP_LOW_SPEED_TIME",
            context.stall.as_secs().to_string(),
        )
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    // Its own process group, so a cancel also stops its transport, index-pack and credential helper.
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut command, 0);
    let ran = execute(
        command,
        Collect {
            allow_truncated_stdout: true,
            stop: Stop::WhenSet(context.cancel),
            ..Collect::default()
        },
    );

    let (outcome, message) = match &ran {
        Ok((output, _)) if output.status.success() => (Outcome::Fetched, None),
        Ok((output, _)) => {
            let error = network_error(output, "fetch");
            let outcome = if TIMEOUT_ERRORS.iter().any(|text| error.contains(text)) {
                Outcome::TimedOut
            } else if error.contains("not allowed") && error.contains("transport") {
                Outcome::Refused
            } else {
                Outcome::Failed
            };
            (outcome, Some(error))
        }
        Err(_) if context.cancel.load(Ordering::Relaxed) => {
            (Outcome::Cancelled, Some("Fetch cancelled".to_owned()))
        }
        Err(error) => (Outcome::Failed, Some(error.clone())),
    };
    let namespace = remotes::namespace(name);
    let (changes, other_changes, message) = match snapshot(root) {
        Ok(after) => {
            let (inside, outside) = diff(&before, &after, &namespace);
            (Some(inside), Some(outside), message)
        }
        Err(error) => (
            None,
            None,
            Some(format!(
                "{}The refs could not be read again ({error}), so what this fetch changed is unknown; reload the \
                 repository before going on",
                message
                    .map(|message| format!("{message}. "))
                    .unwrap_or_default()
            )),
        ),
    };
    RemoteFetch {
        remote: name.to_owned(),
        outcome,
        changes,
        other_changes,
        message: message.map(|message| redact(&message)),
    }
}

#[cfg(test)]
#[path = "fetch_tests.rs"]
mod tests;
