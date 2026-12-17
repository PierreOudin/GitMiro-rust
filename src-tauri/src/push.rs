//! GM-98 preparation and confirmation. All data that could authorize a
//! future push is held by Rust, and remote refs come only from an observation.
#[path = "push_execute.rs"]
mod execution;
pub(crate) use execution::{Progress, PushReport, RemoteCheck, confirmed_push, recheck};

use crate::{
    Collect, Stop,
    branches::UpstreamConfig,
    execute, fetch, git_in, git_output, is_object_id, network_error,
    push_transport::{Config, Scratch, Transport, unsupported_repo_env},
    remotes, tags,
};
use serde::{Deserialize, Serialize};
use std::{
    io::ErrorKind,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, PoisonError, atomic::Ordering},
};

#[derive(Clone, Copy, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Mode {
    Normal,
    ForceWithLease,
}

#[derive(Clone, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct Request {
    remote: String,
    destination: String,
    mode: Mode,
    #[serde(default)]
    set_upstream: bool,
}

#[derive(Debug, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(crate) enum Issue {
    SnapshotStale,
    SecurityRefusal { message: String },
    RemoteUnknown { reason: UnknownReason },
    ConfirmationMismatch,
    Unavailable { message: String },
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum UnknownReason {
    Authentication,
    Cancelled,
    Timeout,
    Transport,
    InvalidResponse,
}

impl Issue {
    fn refused(message: impl Into<String>) -> Self {
        Self::SecurityRefusal {
            message: message.into(),
        }
    }

    pub(crate) fn unavailable(message: impl Into<String>) -> Self {
        Self::Unavailable {
            message: message.into(),
        }
    }
}

#[derive(Clone, Serialize)]
pub(crate) struct Target {
    source_ref: String,
    source_id: String,
    remote: String,
    destination: String,
    refspec: String,
    push_url: String,
    current_upstream: Option<String>,
    mode: Mode,
    set_upstream: bool,
    proposed_tracking_ref: Option<String>,
    upstream_unavailable_reason: Option<UpstreamUnavailableReason>,
    /// GM-103: set for a tag publication only; branch DTOs keep their GM-98 shape.
    #[serde(skip_serializing_if = "Option::is_none")]
    tag: Option<TagSource>,
}

/// The local tag a publication sends: the direct ref object (the tag object of an
/// annotated tag, never its peeled commit), under the same name on the remote.
#[derive(Clone, PartialEq, Serialize)]
pub(crate) struct TagSource {
    name: String,
    mode: tags::TagMode,
    object_type: String,
    target_object_type: Option<String>,
    commit_id: Option<String>,
}

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
enum UpstreamUnavailableReason {
    FetchDestinationNotShared,
}

#[derive(Serialize)]
pub(crate) struct LocalPreview {
    #[serde(flatten)]
    target: Target,
    preview_token: String,
    remote_state: &'static str,
}

#[derive(Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub(crate) enum RemoteRef {
    Present { id: String },
    Absent,
}

#[derive(Clone, PartialEq, Eq, Serialize)]
pub(crate) struct GraphAnalysis {
    remote_is_ancestor: Option<bool>,
    outgoing_count: usize,
    outgoing_ids: Vec<String>,
    lost_count: usize,
    lost_ids: Vec<String>,
    total_count: usize,
}

#[derive(Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub(crate) enum Preparation {
    Confirmable {
        confirmation_token: String,
        /// `None` for a tag publication, which has no history to prove.
        graph: Option<GraphAnalysis>,
    },
    SecurityRefusal {
        message: String,
        graph: Option<GraphAnalysis>,
    },
    /// GM-103: the remote tag already has the exact local object id; nothing to push.
    AlreadyPublished,
}

#[derive(Serialize)]
pub(crate) struct RemoteObservation {
    operation_id: String,
    #[serde(flatten)]
    target: Target,
    remote_state: RemoteRef,
    preparation: Preparation,
}

#[derive(Serialize)]
pub(crate) struct Confirmation {
    #[serde(flatten)]
    target: Target,
    remote_state: RemoteRef,
    graph: Option<GraphAnalysis>,
}

#[derive(PartialEq, Eq)]
struct Repository {
    root: PathBuf,
    git_dir: PathBuf,
    common_dir: PathBuf,
    objects: PathBuf,
    object_format: String,
}

impl Repository {
    fn read(root: &Path) -> Result<Self, String> {
        if unsupported_repo_env() {
            return Err("The Git environment overrides repository or history paths".to_owned());
        }
        let error = "Could not identify the push repository";
        let output = git_output(
            root,
            &[
                "rev-parse",
                "--path-format=absolute",
                "--absolute-git-dir",
                "--git-common-dir",
                "--git-path",
                "objects",
                "--show-object-format",
            ],
        )
        .map_err(|_| error)?;
        if !output.status.success() {
            return Err(error.to_owned());
        }
        let text = std::str::from_utf8(&output.stdout).map_err(|_| error)?;
        let lines: Vec<_> = text.lines().collect();
        let [git_dir, common_dir, objects, object_format] = lines.as_slice() else {
            return Err(error.to_owned());
        };
        let paths = [git_dir, common_dir, objects].map(PathBuf::from);
        if !paths.iter().all(|path| path.is_absolute())
            || !matches!(*object_format, "sha1" | "sha256")
        {
            return Err(error.to_owned());
        }
        let [git_dir, common_dir, objects] = paths;
        Ok(Self {
            root: root.to_owned(),
            git_dir,
            common_dir,
            objects,
            object_format: (*object_format).to_owned(),
        })
    }

    fn check_history(&self) -> Result<(), String> {
        for (path, message) in [
            (
                self.common_dir.join("shallow"),
                "Cannot prove ancestry in a shallow repository",
            ),
            (
                self.common_dir.join("info/grafts"),
                "Cannot prove ancestry with grafts configured",
            ),
        ] {
            match std::fs::symlink_metadata(path) {
                Ok(_) => return Err(message.to_owned()),
                Err(error) if error.kind() == ErrorKind::NotFound => (),
                Err(_) => return Err("Cannot check Git history metadata".to_owned()),
            }
        }
        Ok(())
    }
}

struct Intent {
    repository: Repository,
    request: Request,
    target: Target,
    upstream_config: UpstreamConfig,
    transport: Transport,
    tracking_ref: Option<String>,
}

impl Intent {
    fn read(root: &Path, request: Request) -> Result<Self, Issue> {
        if !request.destination.starts_with("refs/heads/")
            || !valid_ref(root, &request.destination)?
        {
            return Err(Issue::refused(
                "The destination must be an exact branch ref",
            ));
        }
        if !valid_ref(
            root,
            &format!("refs/remotes/{}/gitmiro-check", request.remote),
        )? {
            return Err(Issue::refused("Invalid push remote name"));
        }
        let repository = Repository::read(root).map_err(Issue::refused)?;
        let (refname, id, current_upstream) = source(root)?;
        let config = Config::read(root).map_err(Issue::refused)?;
        let branch = refname
            .strip_prefix("refs/heads/")
            .expect("source is a branch ref");
        let upstream_setting = |key| {
            let key = format!("branch.{branch}.{key}");
            let values: Vec<_> = config.values(&key).map(Option::unwrap_or_default).collect();
            (!values.is_empty()).then(|| values.join("\n"))
        };
        let upstream_config = UpstreamConfig {
            remote: upstream_setting("remote"),
            merge: upstream_setting("merge"),
        };
        let transport = Transport::capture(root, &repository.common_dir, &request.remote, &config)
            .map_err(Issue::refused)?;
        let shares_fetch_destination = transport.shares_fetch_destination();
        let can_set_upstream = shares_fetch_destination && request.set_upstream;
        let tracking_ref = remotes::push_tracking_ref(
            config.entries(),
            &request.remote,
            &request.destination,
            can_set_upstream,
        )
        .map_err(Issue::refused)?;
        let tracking_ref = match tracking_ref {
            Some(tracking) if valid_ref(root, &tracking)? && !tracking.ends_with("/HEAD") => {
                Some(tracking)
            }
            _ if can_set_upstream => {
                return Err(Issue::refused(
                    "The proposed upstream tracking ref is invalid",
                ));
            }
            _ => None,
        };
        let proposed_tracking_ref = can_set_upstream.then(|| tracking_ref.clone()).flatten();
        let target = Target {
            source_ref: refname,
            refspec: format!("{id}:{}", request.destination),
            source_id: id,
            remote: request.remote.clone(),
            destination: request.destination.clone(),
            push_url: transport.display_url(),
            current_upstream,
            mode: request.mode,
            set_upstream: request.set_upstream,
            proposed_tracking_ref,
            upstream_unavailable_reason: (!shares_fetch_destination)
                .then_some(UpstreamUnavailableReason::FetchDestinationNotShared),
            tag: None,
        };
        Ok(Self {
            repository,
            request,
            target,
            upstream_config,
            transport,
            tracking_ref,
        })
    }

    /// GM-103: publish the local tag `refname` under the same name. No remote
    /// is contacted; the transport is frozen exactly as for a branch push.
    fn read_tag(root: &Path, remote: &str, refname: &str) -> Result<Self, Issue> {
        let refused = || {
            Issue::refused(
                "Only a direct local tag that resolves to a readable object can be published",
            )
        };
        let name = refname
            .strip_prefix("refs/tags/")
            .filter(|name| !name.is_empty() && !name.chars().any(char::is_control))
            .ok_or_else(|| Issue::refused("The tag must be an exact ref under refs/tags/"))?;
        if !valid_ref(root, refname)? {
            return Err(Issue::refused(
                "The tag must be an exact ref under refs/tags/",
            ));
        }
        if !valid_ref(root, &format!("refs/remotes/{remote}/gitmiro-check"))? {
            return Err(Issue::refused("Invalid push remote name"));
        }
        let repository = Repository::read(root).map_err(Issue::refused)?;
        // Grafts or a shallow boundary change which objects Git packs.
        repository.check_history().map_err(Issue::refused)?;
        let tag = tags::read_one(root, refname)
            .map_err(|_| refused())?
            .ok_or_else(|| Issue::refused("The local tag does not exist"))?;
        let (Some(id), Some(object_type), Some(mode), true, None, Some(true)) = (
            tag.ref_object_id,
            tag.ref_object_type,
            tag.mode,
            tag.resolved,
            tag.symbolic_target,
            tag.name.as_deref().map(|tag_name| tag_name == name),
        ) else {
            return Err(refused());
        };
        if !is_object_id(&id) {
            return Err(refused());
        }
        let config = Config::read(root).map_err(Issue::refused)?;
        let transport = Transport::capture(root, &repository.common_dir, remote, &config)
            .map_err(Issue::refused)?;
        let request = Request {
            remote: remote.to_owned(),
            destination: refname.to_owned(),
            mode: Mode::Normal,
            set_upstream: false,
        };
        let target = Target {
            source_ref: refname.to_owned(),
            refspec: format!("{id}:{refname}"),
            source_id: id,
            remote: remote.to_owned(),
            destination: refname.to_owned(),
            push_url: transport.display_url(),
            current_upstream: None,
            mode: Mode::Normal,
            set_upstream: false,
            proposed_tracking_ref: None,
            upstream_unavailable_reason: None,
            tag: Some(TagSource {
                name: name.to_owned(),
                mode,
                object_type,
                target_object_type: tag.target_object_type,
                commit_id: tag.commit_id,
            }),
        };
        Ok(Self {
            repository,
            request,
            target,
            upstream_config: UpstreamConfig::default(),
            transport,
            tracking_ref: None,
        })
    }

    fn revalidate(&self, root: &Path) -> Result<(), Issue> {
        let current = match self.target.tag {
            Some(_) => Self::read_tag(root, &self.request.remote, &self.target.source_ref),
            None => Self::read(root, self.request.clone()),
        }
        .map_err(|_| Issue::SnapshotStale)?;
        if self.repository != current.repository
            || self.target.tag != current.target.tag
            || self.target.source_ref != current.target.source_ref
            || self.target.source_id != current.target.source_id
            || self.target.current_upstream != current.target.current_upstream
            || self.target.proposed_tracking_ref != current.target.proposed_tracking_ref
            || self.upstream_config != current.upstream_config
            || self.transport != current.transport
            || self.tracking_ref != current.tracking_ref
        {
            return Err(Issue::SnapshotStale);
        }
        Ok(())
    }
}

fn source(root: &Path) -> Result<(String, String, Option<String>), Issue> {
    let refused = || Issue::refused("Push requires a current branch with a local commit");
    let head = git_output(root, &["symbolic-ref", "--quiet", "HEAD"]).map_err(|_| refused())?;
    let refname = crate::stdout_text(&head);
    if !head.status.success() || !refname.starts_with("refs/heads/") {
        return Err(refused());
    }
    // Read only the current ref and its upstream, without status or tracking
    // ancestry walks, which could inspect missing objects in a partial clone.
    let mut command = git_in(
        root,
        &[
            "for-each-ref",
            "--format=%(HEAD)%00%(refname)%00%(objecttype)%00%(objectname)%00%(upstream)",
            "--",
            &refname,
        ],
    );
    command
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_ALLOW_PROTOCOL", "");
    let output = crate::execute_ok(command, Collect::default()).map_err(|_| refused())?;
    let text = std::str::from_utf8(&output.stdout).map_err(|_| refused())?;
    for line in text.lines() {
        let fields: Vec<_> = line.split('\0').collect();
        if let ["*", current, "commit", id, upstream] = fields.as_slice()
            && *current == refname
            && is_object_id(id)
        {
            return Ok((
                refname,
                (*id).to_owned(),
                upstream
                    .starts_with("refs/")
                    .then(|| (*upstream).to_owned()),
            ));
        }
    }
    Err(refused())
}

fn valid_ref(root: &Path, name: &str) -> Result<bool, Issue> {
    if name.contains('\0') {
        return Ok(false);
    }
    git_output(root, &["check-ref-format", name])
        .map(|output| output.status.success())
        .map_err(|_| Issue::unavailable("Could not validate a push ref"))
}

#[derive(Default)]
pub(crate) struct Pending(Option<(String, Snapshot)>, Option<execution::Recovery>);

enum Snapshot {
    Preview(Arc<Intent>),
    Confirmation {
        intent: Arc<Intent>,
        remote: RemoteRef,
        graph: Option<GraphAnalysis>,
    },
}

impl Pending {
    fn replace(&mut self, snapshot: Snapshot) -> String {
        let token = uuid::Uuid::new_v4().to_string();
        self.0 = Some((token.clone(), snapshot));
        token
    }

    fn get(&self, root: &Path, token: &str) -> Result<&Snapshot, Issue> {
        self.0
            .as_ref()
            .filter(|(current, snapshot)| {
                let intent = match snapshot {
                    Snapshot::Preview(intent) | Snapshot::Confirmation { intent, .. } => intent,
                };
                current == token && intent.repository.root == root
            })
            .map(|(_, snapshot)| snapshot)
            .ok_or(Issue::SnapshotStale)
    }

    pub(crate) fn preview(&mut self, root: &Path, request: Request) -> Result<LocalPreview, Issue> {
        self.prepare(|| Intent::read(root, request))
    }

    /// GM-103: local preparation of the publication of `refname`; no remote is contacted.
    pub(crate) fn tag_preview(
        &mut self,
        root: &Path,
        remote: &str,
        refname: &str,
    ) -> Result<LocalPreview, Issue> {
        self.prepare(|| Intent::read_tag(root, remote, refname))
    }

    fn prepare(
        &mut self,
        read: impl FnOnce() -> Result<Intent, Issue>,
    ) -> Result<LocalPreview, Issue> {
        self.0 = None;
        let intent = Arc::new(read()?);
        let target = intent.target.clone();
        let preview_token = self.replace(Snapshot::Preview(intent));
        Ok(LocalPreview {
            target,
            preview_token,
            remote_state: "unknown",
        })
    }

    pub(crate) fn validate(
        &mut self,
        root: &Path,
        token: &str,
        typed_destination: Option<&str>,
    ) -> Result<Confirmation, Issue> {
        self.check_confirmation(root, token, typed_destination)?;
        let Snapshot::Confirmation {
            intent,
            remote,
            graph,
        } = self.get(root, token)?
        else {
            return Err(Issue::SnapshotStale);
        };
        Ok(Confirmation {
            target: intent.target.clone(),
            remote_state: remote.clone(),
            graph: graph.clone(),
        })
    }

    fn check_confirmation(
        &mut self,
        root: &Path,
        token: &str,
        typed_destination: Option<&str>,
    ) -> Result<(), Issue> {
        let Snapshot::Confirmation {
            intent,
            remote,
            graph,
        } = self.get(root, token)?
        else {
            return Err(Issue::SnapshotStale);
        };
        if intent.revalidate(root).is_err()
            || graph.as_ref().is_some_and(|graph| {
                analyze_graph(&intent.repository, &intent.target.source_id, remote).as_ref()
                    != Ok(graph)
            })
        {
            self.0 = None;
            return Err(Issue::SnapshotStale);
        }
        if intent.request.mode == Mode::ForceWithLease
            && typed_destination != intent.request.destination.strip_prefix("refs/heads/")
        {
            return Err(Issue::ConfirmationMismatch);
        }
        Ok(())
    }
}

pub(crate) fn observe(
    root: &Path,
    token: &str,
    operation_id: &str,
    context: &fetch::Context<'_>,
    pending: &Mutex<Pending>,
) -> Result<RemoteObservation, Issue> {
    let intent = {
        let _mutation = context
            .mutation
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let mut pending = pending.lock().unwrap_or_else(PoisonError::into_inner);
        let Snapshot::Preview(intent) = pending.get(root, token)? else {
            return Err(Issue::SnapshotStale);
        };
        let intent = Arc::clone(intent);
        if let Err(stale) = intent.revalidate(root) {
            pending.0 = None;
            return Err(stale);
        }
        intent
    };

    let remote_state = observe_ref(&intent, context)?;
    let _mutation = context
        .mutation
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let mut pending = pending.lock().unwrap_or_else(PoisonError::into_inner);
    pending.get(root, token)?;
    pending.0 = None;
    intent.revalidate(root)?;
    let preparation = if intent.target.tag.is_some() {
        // Only an observed absence can become a creation; a remote tag is never replaced.
        match &remote_state {
            RemoteRef::Absent => Preparation::Confirmable {
                confirmation_token: pending.replace(Snapshot::Confirmation {
                    intent: Arc::clone(&intent),
                    remote: RemoteRef::Absent,
                    graph: None,
                }),
                graph: None,
            },
            RemoteRef::Present { id } if *id == intent.target.source_id => {
                Preparation::AlreadyPublished
            }
            RemoteRef::Present { .. } => Preparation::SecurityRefusal {
                message: "The remote already has a different object under this tag name. GitMiro \
                          never replaces or deletes a remote tag"
                    .to_owned(),
                graph: None,
            },
        }
    } else {
        match analyze_graph(&intent.repository, &intent.target.source_id, &remote_state) {
            Err(message) => Preparation::SecurityRefusal {
                message,
                graph: None,
            },
            Ok(graph) => {
                let refusal = match (intent.request.mode, &remote_state, graph.remote_is_ancestor) {
                    (Mode::Normal, _, Some(false)) => Some("Normal push requires a fast-forward"),
                    (Mode::ForceWithLease, RemoteRef::Absent, _) => {
                        Some("Force-with-lease requires an existing remote branch")
                    }
                    _ => None,
                };
                match refusal {
                    Some(message) => Preparation::SecurityRefusal {
                        message: message.to_owned(),
                        graph: Some(graph),
                    },
                    None => Preparation::Confirmable {
                        confirmation_token: pending.replace(Snapshot::Confirmation {
                            intent: Arc::clone(&intent),
                            remote: remote_state.clone(),
                            graph: Some(graph.clone()),
                        }),
                        graph: Some(graph),
                    },
                }
            }
        }
    };
    Ok(RemoteObservation {
        operation_id: operation_id.to_owned(),
        target: intent.target.clone(),
        remote_state,
        preparation,
    })
}

fn observe_ref(intent: &Intent, context: &fetch::Context<'_>) -> Result<RemoteRef, Issue> {
    let unknown = |reason| Issue::RemoteUnknown { reason };
    let cancelled = || context.cancel.load(Ordering::Relaxed);
    if cancelled() {
        return Err(unknown(UnknownReason::Cancelled));
    }
    let scratch = Scratch::new(&intent.repository.object_format).map_err(Issue::refused)?;
    let mut command = intent
        .transport
        .command(&scratch, &intent.repository.root, (context.git)())
        .map_err(Issue::refused)?;
    command
        .args([
            "ls-remote",
            "--refs",
            "--upload-pack=git-upload-pack",
            "--",
            &intent.target.remote,
            &intent.target.destination,
        ])
        .env("GIT_HTTP_LOW_SPEED_LIMIT", "1")
        .env(
            "GIT_HTTP_LOW_SPEED_TIME",
            context.stall.as_secs().to_string(),
        );
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut command, 0);
    let (output, _) = execute(
        command,
        Collect {
            stop: Stop::WhenSet(context.cancel),
            ..Collect::default()
        },
    )
    .map_err(|_| {
        unknown(if cancelled() {
            UnknownReason::Cancelled
        } else {
            UnknownReason::Transport
        })
    })?;
    let stderr = String::from_utf8_lossy(&output.stderr);
    if stderr.contains("[Git output was cut:") {
        return Err(unknown(UnknownReason::InvalidResponse));
    }
    if !output.status.success() {
        if [301, 302, 303, 307, 308].iter().any(|status| {
            stderr.contains(&format!("returned error: {status}"))
                || stderr.contains(&format!("http_code = {status}"))
        }) {
            return Err(Issue::refused(
                "HTTP redirects are disabled for push destination verification",
            ));
        }
        if stderr.contains("transport '") && stderr.contains("' not allowed") {
            return Err(Issue::refused(
                "The Git transport protocol is disabled by policy",
            ));
        }
        // Classify with the existing Git mapping but never return text from a
        // remote, credential helper or SSH program: it may print credentials.
        let reason = if network_error(&output, "verify the push destination")
            .starts_with("Authentication failed:")
        {
            UnknownReason::Authentication
        } else {
            UnknownReason::Transport
        };
        return Err(unknown(reason));
    }
    let invalid = || unknown(UnknownReason::InvalidResponse);
    let text = std::str::from_utf8(&output.stdout).map_err(|_| invalid())?;
    let mut observed = RemoteRef::Absent;
    for line in text.lines() {
        let (id, name) = line.split_once('\t').ok_or_else(invalid)?;
        if name != intent.target.destination {
            // ls-remote patterns can also match a slash-delimited suffix.
            continue;
        }
        if !matches!(observed, RemoteRef::Absent)
            || !is_object_id(id)
            || id.bytes().all(|byte| byte == b'0')
        {
            return Err(invalid());
        }
        observed = RemoteRef::Present { id: id.to_owned() };
    }
    Ok(observed)
}

fn analyze_graph(
    repository: &Repository,
    source: &str,
    observed: &RemoteRef,
) -> Result<GraphAnalysis, String> {
    repository.check_history()?;
    let remote = match observed {
        RemoteRef::Present { id } => Some(id.as_str()),
        RemoteRef::Absent => None,
    };
    if !is_object_id(source)
        || remote.is_some_and(|id| id.len() != source.len() || !is_object_id(id))
    {
        return Err("The source and remote commit IDs have incompatible formats".to_owned());
    }
    let scratch = Scratch::new(&repository.object_format)?;
    let graph_command = || {
        let mut command = scratch.command(&repository.root, crate::git_command());
        command
            .env("GIT_OBJECT_DIRECTORY", &repository.objects)
            .env("GIT_ALLOW_PROTOCOL", "")
            .args(["-c", "core.commitGraph=false"]);
        command
    };
    for id in std::iter::once(source).chain(remote) {
        let mut command = graph_command();
        command.args(["cat-file", "-t", id]);
        let (output, _) =
            execute(command, Collect::default()).map_err(|_| "Could not inspect commit objects")?;
        if !output.status.success() || crate::stdout_text(&output) != "commit" {
            return Err("Cannot prove history; a commit object is missing or invalid".to_owned());
        }
    }
    let range = remote.map_or_else(|| source.to_owned(), |id| format!("{source}...{id}"));
    let mut command = graph_command();
    command.args(["rev-list", "--topo-order", "--left-right", &range, "--"]);
    let (output, _) = execute(
        command,
        Collect {
            stdout_limit: 8 * 1024 * 1024,
            ..Collect::default()
        },
    )
    .map_err(|_| "Could not enumerate the complete push history")?;
    if !output.status.success() {
        return Err("Cannot prove history; required commit objects may be missing".to_owned());
    }
    let text = std::str::from_utf8(&output.stdout).map_err(|_| "Invalid Git history output")?;
    let mut outgoing_ids = Vec::new();
    let mut lost_ids = Vec::new();
    for line in text.lines() {
        let (bucket, id) = match line.as_bytes().first() {
            Some(b'<') => (&mut outgoing_ids, &line[1..]),
            Some(b'>') if remote.is_none() => (&mut outgoing_ids, &line[1..]),
            Some(b'>') => (&mut lost_ids, &line[1..]),
            _ => return Err("Invalid Git history output".to_owned()),
        };
        if id.len() != source.len() || !is_object_id(id) {
            return Err("Invalid Git history output".to_owned());
        }
        bucket.push(id.to_owned());
    }
    Ok(GraphAnalysis {
        remote_is_ancestor: remote.map(|_| lost_ids.is_empty()),
        outgoing_count: outgoing_ids.len(),
        lost_count: lost_ids.len(),
        total_count: outgoing_ids.len() + lost_ids.len(),
        outgoing_ids,
        lost_ids,
    })
}

#[cfg(test)]
#[path = "push_tests.rs"]
mod tests;
