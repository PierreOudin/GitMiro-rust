//! GM-87 (US5.3): list local and remote-tracking branches, create a branch and switch to it, switch to a local branch,
//! create a local branch from a remote-tracking one with its upstream. GM-88: rename a local branch, delete one whose
//! commits another branch, tag or remote-tracking branch keeps, set or remove an upstream. Contracts, protections and
//! limits: `docs/gm87-branches-backend.md`, `docs/gm88-branches-backend.md`.
//!
//! Every mutation is refused unless HEAD, the index and the working tree read as they did for the page's `token`
//! (from `list`: the status plus the bytes of every changed or untracked file), and its target ref still holds the
//! object id the page showed. The new branch ref is created before the switch, so a refused or failed switch only has
//! to remove the ref it just created, once HEAD shows it is not on it; `git switch` itself never forces, merges,
//! stashes or overwrites an ignored file (`--no-overwrite-ignore`).

use crate::{
    Collect, MAX_HISTORY_REFS_BYTES, conflict_blocks::fault, execute, execute_ok, git_in,
    git_output, history_head, is_object_id, optional_text, parse_status, stderr_text, stdout_text,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
};

const STALE: &str = "The repository changed since the branches were shown (HEAD, index or working tree). Nothing \
                     was changed; reload the branches and try again";
/// Above this many bytes of changed and untracked files, no token is computed and every mutation is refused: hashing
/// them on each list would be slow, and a confirmation must not go through unverified.
const MAX_FINGERPRINT_BYTES: u64 = 256 * 1024 * 1024;

/// What HEAD stands on. `Unborn`: HEAD names a branch that has no commit yet (a new repository, an orphan branch).
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub(crate) enum Head {
    Attached {
        refname: String,
        name: String,
        id: String,
    },
    Detached {
        id: String,
    },
    Unborn {
        refname: String,
        name: String,
    },
}

impl Head {
    pub(crate) fn token(&self) -> String {
        match self {
            Head::Attached { refname, id, .. } => format!("attached {refname} {id}"),
            Head::Detached { id } => format!("detached {id}"),
            Head::Unborn { refname, .. } => format!("unborn {refname}"),
        }
    }
}

#[derive(Debug, PartialEq, Serialize)]
pub(crate) struct Upstream {
    /// `refs/remotes/<remote>/<branch>`, or `refs/heads/<branch>` for a local upstream.
    pub(crate) refname: String,
    pub(crate) name: String,
    /// The upstream is configured but its ref no longer exists (deleted on the remote and pruned).
    pub(crate) gone: bool,
    /// `None` when unknown (upstream gone); never a made-up 0.
    pub(crate) ahead: Option<u32>,
    pub(crate) behind: Option<u32>,
}

/// `branch.<name>.remote` and `branch.<name>.merge` as Git reads them (every config file), several values joined with
/// newlines as `git config --get-all` prints them. Present without an upstream when Git cannot map them to a ref.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
pub(crate) struct UpstreamConfig {
    pub(crate) remote: Option<String>,
    pub(crate) merge: Option<String>,
}

#[derive(Debug, PartialEq, Serialize)]
pub(crate) struct Branch {
    /// Full ref name, the identity the page sends back.
    pub(crate) refname: String,
    /// `refname` without `refs/heads/` or `refs/remotes/` (`feature/x`, `origin/feature/x`).
    pub(crate) name: String,
    /// Full object id of the commit it points to.
    pub(crate) id: String,
    /// The ref this one points to (`origin/HEAD` -> `refs/remotes/origin/main`): never a target of an action.
    pub(crate) symbolic_target: Option<String>,
    /// HEAD is this branch.
    pub(crate) current: bool,
    pub(crate) upstream: Option<Upstream>,
    /// The settings behind `upstream` (empty for remote-tracking branches): GM-88 changes them only while they read
    /// as shown.
    pub(crate) config: UpstreamConfig,
    /// Another worktree has this branch checked out: it cannot be checked out here.
    pub(crate) worktree: Option<String>,
}

#[derive(Debug, PartialEq, Serialize)]
pub(crate) struct Branches {
    pub(crate) head: Head,
    pub(crate) local: Vec<Branch>,
    pub(crate) remote: Vec<Branch>,
    /// HEAD, index and working tree as read now; every mutation requires it unchanged.
    pub(crate) token: String,
}

pub(crate) struct State {
    pub(crate) branches: Branches,
    /// Unmerged index entries (a conflict, even without a merge in progress).
    pub(crate) conflicts: bool,
    /// Status records of tracked files: staged or unstaged changes, conflicts included (GM-97).
    pub(crate) tracked_changes: usize,
    /// Untracked files (ignored ones are not counted).
    pub(crate) untracked: usize,
    /// Why the working tree could not be fingerprinted: every mutation is then refused.
    pub(crate) unverifiable: Option<String>,
    /// Every `branch.<name>.*` setting by branch name, also for a name no branch has (left by a failed rename or
    /// delete): what a rename or delete must move or remove, whatever the key.
    config: HashMap<String, Vec<Setting>>,
}

/// One `branch.<name>.<variable>` entry as Git reads it.
#[derive(Clone, Debug, PartialEq)]
struct Setting {
    /// The scope of its file: `local` (the repository's own config, the only one `git branch` edits), `worktree`,
    /// `global`, `system` or `command`.
    scope: String,
    /// As Git prints it, lower-cased: `remote`, `merge`, `rebase`, `pushremote`, `description`...
    variable: String,
    /// `None` for an entry without a value (`[branch "x"] flag`).
    value: Option<String>,
}

fn section<'a>(state: &'a State, name: &str) -> &'a [Setting] {
    state.config.get(name).map_or(&[], Vec::as_slice)
}

/// The settings `git branch --move` moves and `--delete` removes: the repository's own.
fn local_settings<'a>(state: &'a State, name: &str) -> Vec<&'a Setting> {
    section(state, name)
        .iter()
        .filter(|setting| setting.scope == "local")
        .collect()
}

/// `branch.x.rebase (local config), branch.x.pushremote (global config)`.
fn describe(name: &str, settings: &[&Setting]) -> String {
    settings
        .iter()
        .map(|setting| {
            format!(
                "branch.{name}.{} ({} config)",
                setting.variable, setting.scope
            )
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// `remote` and `merge` among a branch's settings, several values joined with newlines.
fn upstream_config(settings: &[Setting]) -> UpstreamConfig {
    let mut config = UpstreamConfig::default();
    for setting in settings {
        let field = match setting.variable.as_str() {
            "remote" => &mut config.remote,
            "merge" => &mut config.merge,
            _ => continue,
        };
        let value = setting.value.as_deref().unwrap_or_default();
        match field {
            Some(values) => {
                values.push('\n');
                values.push_str(value);
            }
            None => *field = Some(value.to_owned()),
        }
    }
    config
}

impl State {
    /// Reads as `before` did, fingerprint included.
    pub(crate) fn same_as(&self, before: &State) -> bool {
        self.unverifiable.is_none() && self.branches.token == before.branches.token
    }
}

/// The branches, HEAD and the snapshot token. Writes nothing (not even the index's stat cache).
pub(crate) fn list(root: &Path) -> Result<Branches, String> {
    Ok(read(root)?.branches)
}

pub(crate) fn read(root: &Path) -> Result<State, String> {
    let head = head(root)?;
    let config = branch_config(root)?;
    let (local, remote) = refs(root, &head, &config)?;
    let status = execute_ok(
        git_in(
            root,
            &[
                "--no-optional-locks",
                "status",
                "--porcelain=v2",
                "-z",
                "--untracked-files=all",
            ],
        ),
        Collect {
            stdout_limit: MAX_HISTORY_REFS_BYTES,
            ..Collect::default()
        },
    )?
    .stdout;
    let conflicts = parse_status(&status, false)?
        .unstaged
        .iter()
        .any(|entry| entry.kind == crate::StatusKind::Conflicting);
    let (tracked_changes, untracked) = changes(&status);
    let (token, unverifiable) = match fingerprint(root, &status) {
        Ok(fingerprint) => {
            let mut snapshot = status;
            snapshot.extend_from_slice(b"\0\0");
            snapshot.extend(fingerprint);
            let id = crate::conflict_blocks::object_id(root, &snapshot, false)?;
            (
                format!("gm87-v2 {} {} {id}", root.display(), head.token()),
                None,
            )
        }
        Err(error) => ("gm87-v2 unverifiable".to_owned(), Some(error)),
    };
    Ok(State {
        branches: Branches {
            head,
            local,
            remote,
            token,
        },
        conflicts,
        tracked_changes,
        untracked,
        unverifiable,
        config,
    })
}

/// Counts the records of `git status --porcelain=v2 -z`: tracked changes (`1`, `2`, `u`) and untracked files (`?`).
fn changes(status: &[u8]) -> (usize, usize) {
    let (mut tracked, mut untracked) = (0, 0);
    let mut records = status.split(|byte| *byte == 0);
    while let Some(record) = records.next() {
        match record.first() {
            Some(b'1' | b'u') => tracked += 1,
            Some(b'2') => {
                records.next(); // the original path of a rename
                tracked += 1;
            }
            Some(b'?') => untracked += 1,
            _ => {}
        }
    }
    (tracked, untracked)
}

/// Every `branch.<name>.<variable>` entry from every config file Git reads, in its order. The pattern is fixed: names
/// are split here, never put in a regular expression.
fn branch_config(root: &Path) -> Result<HashMap<String, Vec<Setting>>, String> {
    let (output, _) = execute(
        git_in(
            root,
            &["config", "-z", "--show-scope", "--get-regexp", r"^branch\."],
        ),
        Collect {
            stdout_limit: MAX_HISTORY_REFS_BYTES,
            ..Collect::default()
        },
    )?;
    // 1: no such setting.
    if !output.status.success() && output.status.code() != Some(1) {
        return Err(stderr_text(&output));
    }
    Ok(parse_branch_config(&output.stdout))
}

/// Reads `git config -z --show-scope --get-regexp`: `scope<NUL>key<LF>value<NUL>`, or `scope<NUL>key<NUL>` without a
/// value; a key holds no LF or NUL.
fn parse_branch_config(output: &[u8]) -> HashMap<String, Vec<Setting>> {
    let mut config = HashMap::<String, Vec<Setting>>::new();
    let output = String::from_utf8_lossy(output);
    let records: Vec<_> = output.split_terminator('\0').collect();
    for [scope, entry] in records.as_chunks::<2>().0 {
        let (key, value) = match entry.split_once('\n') {
            Some((key, value)) => (key, Some(value.to_owned())),
            None => (*entry, None),
        };
        // `branch.<name>.<variable>`; `branch.autoSetupMerge` and the like have no name.
        let Some((name, variable)) = key
            .strip_prefix("branch.")
            .and_then(|key| key.rsplit_once('.'))
        else {
            continue;
        };
        config.entry(name.to_owned()).or_default().push(Setting {
            scope: (*scope).to_owned(),
            variable: variable.to_owned(),
            value,
        });
    }
    config
}

/// What the status does not show: the bytes, type and executable bit of every untracked file and of every tracked
/// file whose working tree copy differs from the index (`.M`, `.T`, `.A` intent-to-add), whose status line stays the
/// same when they are edited again. An unchanged tracked file is left to Git: any edit makes it `.M`. Ignored files
/// are not in the status, so not here either (`--no-overwrite-ignore` protects them on a switch). Reads the files and
/// writes nothing (`hash-object` without `-w` or filters, no index refresh). An unreadable or vanished file, another
/// file type, or over `MAX_FINGERPRINT_BYTES` is an error, never a partial fingerprint.
fn fingerprint(root: &Path, status: &[u8]) -> Result<Vec<u8>, String> {
    let malformed = || "Malformed Git status record".to_owned();
    // (path, type and mode, read by hash-object)
    let mut entries = Vec::new();
    let mut stdin_paths = Vec::new();
    let mut size = 0;
    let mut records = status.split(|byte| *byte == 0);
    while let Some(record) = records.next() {
        let changed = |fields: usize| -> Result<Option<&[u8]>, String> {
            let fields: Vec<_> = record.splitn(fields, |byte| *byte == b' ').collect();
            let worktree = fields
                .get(1)
                .and_then(|xy| xy.get(1))
                .ok_or_else(malformed)?;
            Ok((!b".D".contains(worktree)).then(|| fields[fields.len() - 1]))
        };
        let path = match record.first() {
            Some(b'1') => changed(9)?,
            Some(b'2') => {
                records.next(); // the original path of a rename
                changed(10)?
            }
            Some(b'?') => Some(record.get(2..).ok_or_else(malformed)?),
            _ => None,
        };
        let Some(path) = path else { continue };
        let shown = String::from_utf8_lossy(path);
        let unreadable = |error: std::io::Error| format!("'{shown}' could not be read: {error}");
        let file =
            root.join(os_path(path).ok_or_else(|| format!("'{shown}' is not a valid path here"))?);
        let metadata = fs::symlink_metadata(&file).map_err(unreadable)?;
        let kind = metadata.file_type();
        let description = if kind.is_symlink() {
            // The target's own bytes: display() or a UTF-8 conversion maps different non-UTF-8 targets to one text.
            let target = fs::read_link(&file).map_err(unreadable)?;
            let mut description = b"link ".to_vec();
            description.extend_from_slice(target.as_os_str().as_encoded_bytes());
            description
        } else if kind.is_dir() {
            // A submodule or a nested repository: Git does not look inside it, nor does a switch.
            b"dir".to_vec()
        } else if kind.is_file() {
            size += metadata.len();
            quote(path, &mut stdin_paths);
            #[cfg(unix)]
            let executable =
                std::os::unix::fs::PermissionsExt::mode(&metadata.permissions()) & 0o111 != 0;
            #[cfg(not(unix))]
            let executable = false;
            if executable {
                b"file x".to_vec()
            } else {
                b"file".to_vec()
            }
        } else {
            return Err(format!("'{shown}' is not a file, a folder or a link"));
        };
        entries.push((path, description, kind.is_file()));
    }
    if size > MAX_FINGERPRINT_BYTES {
        return Err(format!(
            "the changed and untracked files hold over {} MiB",
            MAX_FINGERPRINT_BYTES / 1024 / 1024
        ));
    }
    let ids = if stdin_paths.is_empty() {
        String::new()
    } else {
        stdout_text(&execute_ok(
            git_in(root, &["hash-object", "--no-filters", "--stdin-paths"]),
            Collect {
                input: Some(&stdin_paths),
                stdout_limit: MAX_HISTORY_REFS_BYTES,
                ..Collect::default()
            },
        )?)
    };
    let invalid = || "Git returned invalid object IDs".to_owned();
    let mut ids = ids.lines();
    let mut fingerprint = Vec::new();
    for (path, description, hashed) in entries {
        fingerprint.extend_from_slice(path);
        fingerprint.push(0);
        fingerprint.extend(description);
        if hashed {
            let id = ids
                .next()
                .filter(|id| is_object_id(id))
                .ok_or_else(invalid)?;
            fingerprint.push(b' ');
            fingerprint.extend_from_slice(id.as_bytes());
        }
        fingerprint.push(0);
    }
    if ids.next().is_some() {
        return Err(invalid());
    }
    Ok(fingerprint)
}

/// Appends `path` as one `--stdin-paths` line, C-quoted so that no name can end the line or start Git's own quoting
/// (a leading `"`, a newline, a trailing CR).
fn quote(path: &[u8], out: &mut Vec<u8>) {
    out.push(b'"');
    for &byte in path {
        if byte < 0x20 || byte == 0x7f || byte == b'"' || byte == b'\\' {
            out.extend_from_slice(format!("\\{byte:03o}").as_bytes());
        } else {
            out.push(byte);
        }
    }
    out.extend_from_slice(b"\"\n");
}

/// A path from Git's output: any bytes on Unix, UTF-8 on Windows (Git for Windows writes UTF-8).
fn os_path(bytes: &[u8]) -> Option<PathBuf> {
    #[cfg(unix)]
    {
        Some(<std::ffi::OsStr as std::os::unix::ffi::OsStrExt>::from_bytes(bytes).into())
    }
    #[cfg(not(unix))]
    {
        std::str::from_utf8(bytes).ok().map(PathBuf::from)
    }
}

fn head(root: &Path) -> Result<Head, String> {
    let symbolic = optional_text(git_output(root, &["symbolic-ref", "--quiet", "HEAD"])?)?;
    let id = history_head(root)?;
    Ok(match (symbolic, id) {
        (Some(refname), Some(id)) => Head::Attached {
            name: short_name(&refname).to_owned(),
            refname,
            id,
        },
        (Some(refname), None) => Head::Unborn {
            name: short_name(&refname).to_owned(),
            refname,
        },
        (None, Some(id)) => Head::Detached { id },
        (None, None) => return Err("HEAD is neither a branch nor a commit".to_owned()),
    })
}

fn short_name(refname: &str) -> &str {
    refname
        .strip_prefix("refs/heads/")
        .or_else(|| refname.strip_prefix("refs/remotes/"))
        .unwrap_or(refname)
}

fn refs(
    root: &Path,
    head: &Head,
    config: &HashMap<String, Vec<Setting>>,
) -> Result<(Vec<Branch>, Vec<Branch>), String> {
    let mut command = git_in(
        root,
        &[
            "for-each-ref",
            "--format=%(refname)%00%(objectname)%00%(objecttype)%00%(symref)%00%(upstream)%00%(upstream:track)\
             %00%(worktreepath)%00",
            "refs/heads",
            "refs/remotes",
        ],
    );
    // `ahead`, `behind` and `gone` are translated otherwise.
    command.env("LC_ALL", "C");
    let output = execute_ok(
        command,
        Collect {
            stdout_limit: MAX_HISTORY_REFS_BYTES,
            ..Collect::default()
        },
    )?;
    let output = String::from_utf8_lossy(&output.stdout);
    let fields: Vec<_> = output.split('\0').collect();
    let here = fs::canonicalize(root).ok();
    let (mut local, mut remote) = (Vec::new(), Vec::new());
    // Each record ends with NUL then a newline, which starts the next record's first field.
    for [refname, id, kind, symref, upstream, track, worktree] in fields.as_chunks::<7>().0 {
        let refname = refname.trim_start_matches('\n');
        if *kind != "commit" || !is_object_id(id) {
            continue;
        }
        let current = matches!(head, Head::Attached { refname: on, .. } if on == refname);
        let worktree = (!worktree.is_empty()
            && fs::canonicalize(worktree)
                .ok()
                .zip(here.as_ref())
                .is_none_or(|(path, here)| path != *here))
        .then(|| (*worktree).to_owned());
        let is_local = refname.starts_with("refs/heads/");
        let name = short_name(refname);
        let branch = Branch {
            refname: refname.to_owned(),
            name: name.to_owned(),
            id: (*id).to_owned(),
            symbolic_target: (!symref.is_empty()).then(|| (*symref).to_owned()),
            current,
            upstream: (!upstream.is_empty()).then(|| tracking(upstream, track)),
            config: config
                .get(name)
                .filter(|_| is_local)
                .map_or_else(UpstreamConfig::default, |settings| {
                    upstream_config(settings)
                }),
            worktree,
        };
        if is_local {
            local.push(branch);
        } else {
            remote.push(branch);
        }
    }
    Ok((local, remote))
}

/// Reads `%(upstream:track)`: empty when in sync, `[gone]`, `[ahead N]`, `[behind N]`, `[ahead N, behind M]`.
fn tracking(refname: &str, track: &str) -> Upstream {
    let mut upstream = Upstream {
        refname: refname.to_owned(),
        name: short_name(refname).to_owned(),
        gone: track == "[gone]",
        ahead: None,
        behind: None,
    };
    if upstream.gone {
        return upstream;
    }
    let (mut ahead, mut behind) = (Some(0), Some(0));
    if let Some(counts) = track.strip_prefix('[').and_then(|t| t.strip_suffix(']')) {
        for count in counts.split(", ") {
            match count.split_once(' ') {
                Some(("ahead", n)) => ahead = n.parse().ok(),
                Some(("behind", n)) => behind = n.parse().ok(),
                _ => (ahead, behind) = (None, None),
            }
        }
    } else if !track.is_empty() {
        (ahead, behind) = (None, None);
    }
    (upstream.ahead, upstream.behind) = (ahead, behind);
    upstream
}

/// Reads the repository again under the mutation lock and refuses anything a branch switch must not run on.
pub(crate) fn checked(root: &Path, token: &str) -> Result<State, String> {
    let state = read(root)?;
    if state.unverifiable.is_none() && state.branches.token != token {
        return Err(STALE.to_owned());
    }
    refusal(root, &state)?;
    Ok(state)
}

/// Why a branch action, or a pull (GM-97), must not run on `state`: unverifiable local changes, an operation in
/// progress, unresolved conflicts.
pub(crate) fn refusal(root: &Path, state: &State) -> Result<(), String> {
    if let Some(error) = &state.unverifiable {
        return Err(format!(
            "The local changes could not be checked ({error}), so the action cannot be confirmed safely. Nothing was \
             changed"
        ));
    }
    let markers = [
        ("MERGE_HEAD", "A merge"),
        ("CHERRY_PICK_HEAD", "A cherry-pick"),
        ("REVERT_HEAD", "A revert"),
        ("rebase-merge", "A rebase"),
        ("rebase-apply", "A rebase or git am"),
        ("sequencer", "A cherry-pick or revert sequence"),
        ("BISECT_LOG", "A bisect"),
    ];
    let mut args = vec!["rev-parse", "--path-format=absolute"];
    for (marker, _) in markers {
        args.extend(["--git-path", marker]);
    }
    let paths = crate::git_text(root, &args)?;
    for ((_, operation), path) in markers.iter().zip(paths.lines()) {
        if Path::new(path).exists() {
            return Err(format!(
                "{operation} is in progress: finish or abort it before changing branches. Nothing was changed"
            ));
        }
    }
    if state.conflicts {
        return Err(
            "The index has unresolved conflicts: resolve them before changing branches. Nothing was changed"
                .to_owned(),
        );
    }
    Ok(())
}

/// Refuses leaving a detached HEAD whose commits no branch, tag or remote-tracking ref keeps (only the reflog would).
pub(crate) fn check_leaving(root: &Path, head: &Head, target: &str) -> Result<(), String> {
    let Head::Detached { id } = head else {
        return Ok(());
    };
    if id == target {
        return Ok(());
    }
    let orphan = crate::git_text(
        root,
        &[
            "rev-list",
            "--max-count=1",
            id,
            "--not",
            "--branches",
            "--tags",
            "--remotes",
        ],
    )?;
    if orphan.is_empty() {
        Ok(())
    } else {
        Err("HEAD is detached on commits that no branch holds; create a branch on HEAD first, or they would only be \
             kept by the reflog. Nothing was changed"
            .to_owned())
    }
}

/// Refuses a name Git would not take as a new branch, or one that collides with a local branch: same name ignoring
/// case (one ref file on Windows and macOS), or a folder/file clash (`feature` vs `feature/x`).
fn check_new_name(root: &Path, name: &str, state: &State) -> Result<(), String> {
    let invalid = || {
        Err(format!(
            "'{name}' is not a valid branch name. Nothing was changed"
        ))
    };
    // `@` is HEAD's shorthand: Git accepts it as a branch name, which then reads as HEAD everywhere.
    if name.is_empty()
        || name.len() > 1024
        || name.starts_with('-')
        || name == "@"
        || name.chars().any(char::is_control)
    {
        return invalid();
    }
    let (output, _) = execute(
        git_in(root, &["check-ref-format", "--branch", name]),
        Collect::default(),
    )?;
    // --branch expands `@{-1}` and the like: only a name printed back unchanged is a plain name.
    if !output.status.success() || stdout_text(&output) != name {
        return invalid();
    }
    let new = name.to_lowercase();
    let unborn = match &state.branches.head {
        Head::Unborn { name, .. } => Some(name.as_str()),
        _ => None,
    };
    for existing in state
        .branches
        .local
        .iter()
        .map(|b| b.name.as_str())
        .chain(unborn)
    {
        let existing_lower = existing.to_lowercase();
        if existing_lower == new {
            return Err(format!(
                "A branch named '{existing}' already exists. Nothing was changed"
            ));
        }
        if new.starts_with(&format!("{existing_lower}/"))
            || existing_lower.starts_with(&format!("{new}/"))
        {
            return Err(format!(
                "'{name}' clashes with the branch '{existing}' (a branch name cannot also be a folder of branch \
                 names). Nothing was changed"
            ));
        }
    }
    // Any key, any file: a new or renamed branch would take them over (a rename would also mix the repository's
    // own with its moved settings: two `rebase` values).
    let taken: Vec<_> = section(state, name).iter().collect();
    if !taken.is_empty() {
        return Err(format!(
            "Settings for '{name}' already exist ({}), left from an earlier branch: the branch would take them \
             over. Remove them first (`git config --remove-section branch.{name}` for the repository's own). \
             Nothing was changed",
            describe(name, &taken)
        ));
    }
    Ok(())
}

fn find<'a>(
    branches: &'a [Branch],
    refname: &str,
    expected_id: &str,
) -> Result<&'a Branch, String> {
    let branch = branches
        .iter()
        .find(|branch| branch.refname == refname)
        .ok_or_else(|| {
            format!(
                "'{}' no longer exists. Nothing was changed",
                short_name(refname)
            )
        })?;
    if branch.symbolic_target.is_some() {
        return Err(format!(
            "'{}' is a pointer to another branch, not a branch: choose the branch itself. Nothing was changed",
            branch.name
        ));
    }
    if branch.id != expected_id {
        return Err(format!(
            "'{}' moved since it was shown. Nothing was changed; reload the branches and try again",
            branch.name
        ));
    }
    Ok(branch)
}

/// Switches to the local branch `refname`, which must still point to `expected_id`.
pub(crate) fn checkout(
    root: &Path,
    refname: &str,
    expected_id: &str,
    token: &str,
) -> Result<(), String> {
    let state = checked(root, token)?;
    let branch = local_branch(&state, refname, expected_id)?;
    not_in_other_worktree(branch)?;
    check_leaving(root, &state.branches.head, expected_id)?;
    switch(root, &state, &branch.name, expected_id, false)
}

/// Creates the local branch `name` on the commit `start_id` (HEAD's id to branch from HEAD) and switches to it.
pub(crate) fn create(root: &Path, name: &str, start_id: &str, token: &str) -> Result<(), String> {
    let state = checked(root, token)?;
    check_new_name(root, name, &state)?;
    let commit = format!("{start_id}^{{commit}}");
    if !is_object_id(start_id)
        || optional_text(git_output(
            root,
            &["rev-parse", "--verify", "--quiet", &commit],
        )?)?
        .as_deref()
            != Some(start_id)
    {
        return Err(
            "The starting commit does not exist in this repository. Nothing was changed".to_owned(),
        );
    }
    check_leaving(root, &state.branches.head, start_id)?;
    create_and_switch(root, &state, name, start_id, None)
}

/// Creates the local branch `name` on the remote-tracking branch `remote_refname` (which must still point to
/// `expected_id`), switches to it and sets the remote-tracking branch as its upstream.
pub(crate) fn create_tracking(
    root: &Path,
    remote_refname: &str,
    expected_id: &str,
    name: &str,
    token: &str,
) -> Result<(), String> {
    let state = checked(root, token)?;
    if !remote_refname.starts_with("refs/remotes/") || remote_refname.ends_with("/HEAD") {
        return Err("Choose a remote-tracking branch. Nothing was changed".to_owned());
    }
    find(&state.branches.remote, remote_refname, expected_id)?;
    check_new_name(root, name, &state)?;
    check_leaving(root, &state.branches.head, expected_id)?;
    create_and_switch(root, &state, name, expected_id, Some(remote_refname))
}

fn create_and_switch(
    root: &Path,
    state: &State,
    name: &str,
    id: &str,
    upstream: Option<&str>,
) -> Result<(), String> {
    // The ref first (no index or working tree change): a `switch -c` that fails on the ref after updating the
    // working tree leaves it holding another commit's files under the old HEAD.
    execute_ok(
        git_in(root, &["branch", "--no-track", name, id]),
        Collect::default(),
    )
    .map_err(|error| format!("Could not create '{name}': {error}. Nothing was changed"))?;
    let switched = switch(root, state, name, id, true);
    let Some(upstream) = upstream else {
        return switched;
    };
    // A switch that happened but reported an error (a failing post-checkout hook) still gets its upstream.
    let refname = format!("refs/heads/{name}");
    if switched.is_err()
        && !matches!(head(root), Ok(Head::Attached { refname: now, .. }) if now == refname)
    {
        return switched;
    }
    let set_upstream = format!("--set-upstream-to={upstream}");
    let set = fault("set-upstream")
        .map_err(|error| error.to_string())
        .and_then(|()| {
            execute_ok(
                git_in(root, &["branch", &set_upstream, "--", name]),
                Collect::default(),
            )
            .map(drop)
        });
    let upstream = short_name(upstream);
    match (switched, set) {
        (Ok(()), Ok(())) => Ok(()),
        (Err(error), Ok(())) => Err(format!("{error}. Its upstream was set to '{upstream}'")),
        (switched, Err(error)) => Err(format!(
            "{}its upstream could not be set to '{upstream}': {error}. Set the upstream again, or delete the branch",
            match switched {
                Ok(()) => format!("Switched to the new branch '{name}', but "),
                Err(switched) => format!("{switched}. Also, "),
            }
        )),
    }
}

/// `git switch` to the local branch `name`, expected to end on `id`. `created`: this action just created the branch,
/// which is removed again only when HEAD, read after Git stopped, shows the switch did not happen.
fn switch(root: &Path, before: &State, name: &str, id: &str, created: bool) -> Result<(), String> {
    // Fault points: `switch` before Git runs; `switch-output` after it ran, its outcome lost (timeout, broken pipe).
    // `--`: a listed name may start with `-` (`refs/heads/--orphan=x` is a valid ref).
    let error = fault("switch")
        .err()
        .map(|error| error.to_string())
        .or_else(|| {
            run(
                root,
                &["switch", "--no-overwrite-ignore", "--no-guess", "--", name],
                "switch-output",
            )
        });
    // Whatever Git said, HEAD tells what it reached. Unreadable: nothing is removed, nothing is claimed unchanged.
    let after = match fault("switch-head")
        .map_err(|error| error.to_string())
        .and_then(|()| head(root))
    {
        Ok(after) => after,
        Err(head_error) => {
            let kept = if created {
                format!(" The new branch '{name}' was kept, as it may be checked out.")
            } else {
                String::new()
            };
            return Err(format!(
                "Could not tell whether the switch to '{name}' happened ({}): HEAD could not be read: \
                 {head_error}.{kept} Reload the repository and review the status before going on",
                error.as_deref().unwrap_or("Git reported success")
            ));
        }
    };
    let refname = format!("refs/heads/{name}");
    let switched = matches!(&after, Head::Attached { refname: now, .. } if *now == refname);
    if let Some(error) = error {
        return Err(if switched {
            // A post-checkout hook's exit status is git switch's own.
            format!("Switched to '{name}', but Git reported an error afterwards: {error}")
        } else {
            undo(root, before, created.then_some((name, id)), &error)
        });
    }
    match after {
        Head::Attached {
            refname: now,
            id: now_id,
            ..
        } if now == refname && now_id == id => Ok(()),
        Head::Attached {
            refname: now,
            id: now_id,
            ..
        } if now == refname => Err(format!(
            "Switched to '{name}', but it moved to {now_id} while switching (another program changed it)"
        )),
        after => Err(format!(
            "Git reported success but HEAD is not on '{name}' ({}); reload the repository",
            after.token()
        )),
    }
}

/// After a switch that did not happen (HEAD read after Git stopped is not on the branch): removes the branch this
/// action created (`update-ref -d` with its old value: only while it still points where it was created), and says
/// whether anything else changed.
fn undo(root: &Path, before: &State, created: Option<(&str, &str)>, error: &str) -> String {
    let removed = created.map(|(name, id)| {
        let refname = format!("refs/heads/{name}");
        execute_ok(
            git_in(root, &["update-ref", "-d", &refname, id]),
            Collect::default(),
        )
        .is_ok()
    });
    let now = read(root);
    let unchanged = now.as_ref().is_ok_and(|now| now.same_as(before));
    let mut message = format!("Could not switch branches: {error}");
    match (created, removed) {
        (Some((name, _)), Some(false)) => message.push_str(&format!(
            ". The new branch '{name}' was created but is not checked out; switch to it or delete it"
        )),
        _ if unchanged => message.push_str(". Nothing was changed"),
        _ => {}
    }
    match now {
        _ if unchanged => {}
        Ok(now) if now.unverifiable.is_none() => message.push_str(
            ". Git stopped part-way: HEAD, the index or the working tree changed; review the status before going on",
        ),
        _ => message.push_str(
            ". The working tree could not be read again to check it; review the status before going on",
        ),
    }
    message
}

fn not_in_other_worktree(branch: &Branch) -> Result<(), String> {
    match &branch.worktree {
        Some(worktree) => Err(format!(
            "'{}' is checked out in another worktree ({worktree}). Nothing was changed",
            branch.name
        )),
        None => Ok(()),
    }
}

/// The local branch `refname` as listed, still at `expected_id`.
fn local_branch<'a>(
    state: &'a State,
    refname: &str,
    expected_id: &str,
) -> Result<&'a Branch, String> {
    if !refname.starts_with("refs/heads/") {
        return Err("Choose a local branch. Nothing was changed".to_owned());
    }
    find(&state.branches.local, refname, expected_id)
}

/// Runs Git and returns its error, also when it could not start or its outcome was lost (`point`: a fault injected
/// after Git ran). The caller reads the repository again either way.
pub(crate) fn run(root: &Path, args: &[&str], point: &'static str) -> Option<String> {
    let ran = execute(git_in(root, args), Collect::default()).and_then(|(output, _)| {
        fault(point)
            .map(|()| output)
            .map_err(|error| error.to_string())
    });
    match ran {
        Ok(output) if output.status.success() => None,
        Ok(output) => Some(stderr_text(&output)),
        Err(error) => Some(error),
    }
}

/// The repository after Git stopped. Unreadable: nothing is claimed, changed or not.
fn read_after(root: &Path, what: &str, error: Option<&str>) -> Result<State, String> {
    fault("read-after")
        .map_err(|error| error.to_string())
        .and_then(|()| read(root))
        .map_err(|read_error| {
            format!(
                "Could not tell whether {what} ({}): the branches could not be read again: {read_error}. Reload the \
                 repository and review the branches before going on",
                error.unwrap_or("Git reported success")
            )
        })
}

/// Renames the local branch `refname` (still at `expected_id`) to `new_name` with `git branch --move`, never `-M`: the
/// commits, the reflog and the upstream settings move with it, HEAD follows when it is the current branch, the index
/// and the working tree are not touched.
pub(crate) fn rename(
    root: &Path,
    refname: &str,
    expected_id: &str,
    new_name: &str,
    token: &str,
) -> Result<(), String> {
    let state = checked(root, token)?;
    let branch = local_branch(&state, refname, expected_id)?;
    not_in_other_worktree(branch)?;
    check_new_name(root, new_name, &state)?;
    let error = run(
        root,
        &["branch", "--move", "--", &branch.name, new_name],
        "rename-output",
    );
    let what = format!("'{}' was renamed to '{new_name}'", branch.name);
    let now = read_after(root, &what, error.as_deref())?;
    renamed(&state, &now, branch, new_name, error)
}

/// Checks what the rename reached: the new ref on the same commit, the old one gone, the settings moved and HEAD
/// following the current branch; or nothing changed; or which part happened, and how to finish it.
fn renamed(
    before: &State,
    now: &State,
    old: &Branch,
    new_name: &str,
    error: Option<String>,
) -> Result<(), String> {
    let new_ref = format!("refs/heads/{new_name}");
    let at = |refname: &str| {
        now.branches
            .local
            .iter()
            .find(|branch| branch.refname == refname)
            .map(|branch| branch.id.as_str())
    };
    let (old_at, new_at) = (at(&old.refname), at(&new_ref));
    let head = if old.current {
        matches!(&now.branches.head, Head::Attached { refname, id, .. } if *refname == new_ref && *id == old.id)
    } else {
        now.branches.head == before.branches.head
    };
    // Every key and value of the repository's own section, in order: moved whole, or not at all.
    let moving = local_settings(before, &old.name);
    let (old_left, new_now) = (
        local_settings(now, &old.name),
        local_settings(now, new_name),
    );
    if old_at.is_none()
        && new_at == Some(old.id.as_str())
        && new_now == moving
        && old_left.is_empty()
        && head
    {
        return error.map_or(Ok(()), |error| {
            Err(format!(
                "Renamed '{}' to '{new_name}', but Git reported an error afterwards: {error}",
                old.name
            ))
        });
    }
    let error = error.unwrap_or_else(|| "Git reported success".to_owned());
    if old_at == Some(old.id.as_str())
        && new_at.is_none()
        && section(now, &old.name) == section(before, &old.name)
        && section(now, new_name).is_empty()
        && now.same_as(before)
    {
        return Err(format!(
            "Could not rename '{}': {error}. Nothing was changed",
            old.name
        ));
    }
    let state = |name: &str, at: Option<&str>| match at {
        Some(id) => format!("'{name}' is on {id}"),
        None => format!("'{name}' does not exist"),
    };
    let mut message = format!(
        "'{}' was only partly renamed to '{new_name}' ({error}). Now {}, {}, HEAD is {}",
        old.name,
        state(&old.name, old_at),
        state(new_name, new_at),
        now.branches.head.token()
    );
    if !moving.is_empty() && old_left == moving && new_now.is_empty() {
        message.push_str(&format!(
            "; the settings are still under '{0}' ({1}): move them with `git config --rename-section branch.{0} \
             branch.{new_name}`",
            old.name,
            describe(&old.name, &old_left)
        ));
    } else if new_now != moving || !old_left.is_empty() {
        message.push_str(&format!(
            "; the repository's settings now hold {} under '{}' and {} under '{new_name}'",
            if old_left.is_empty() {
                "nothing".to_owned()
            } else {
                describe(&old.name, &old_left)
            },
            old.name,
            if new_now.is_empty() {
                "nothing".to_owned()
            } else {
                describe(new_name, &new_now)
            },
        ));
    }
    if old_at.is_none() && new_at.is_none() {
        message.push_str(&format!(
            "; no name holds commit {0} any more: recreate the branch with `git branch {new_name} {0}`",
            old.id
        ));
    }
    message.push_str(". Reload the branches and review them before going on");
    Err(message)
}

/// Deletes the local branch `refname` (still at `expected_id`) with `git branch --delete`, never `-D`, and only when
/// every commit it holds is also held by another local branch, a tag or a remote-tracking branch: one kept only by the
/// reflog counts as lost. Git then applies its own check (merged into the upstream, or into HEAD without one).
pub(crate) fn delete(
    root: &Path,
    refname: &str,
    expected_id: &str,
    token: &str,
) -> Result<(), String> {
    let state = checked(root, token)?;
    let branch = local_branch(&state, refname, expected_id)?;
    if branch.current {
        return Err(format!(
            "'{}' is the current branch: switch to another branch before deleting it. Nothing was changed",
            branch.name
        ));
    }
    not_in_other_worktree(branch)?;
    // `--exclude` takes a glob; a branch name holds none of `*?[\`.
    let exclude = format!("--exclude={}", branch.name);
    let only_here = crate::git_text(
        root,
        &[
            "rev-list",
            "--count",
            &branch.id,
            "--not",
            &exclude,
            "--branches",
            "--tags",
            "--remotes",
        ],
    )?;
    if only_here != "0" {
        return Err(format!(
            "'{}' holds {only_here} commit(s) that no other branch, tag or remote-tracking branch holds: deleting it \
             would leave them only in the reflog. Merge or push them first. Nothing was changed",
            branch.name
        ));
    }
    let error = run(
        root,
        &["branch", "--delete", "--", &branch.name],
        "delete-output",
    );
    let what = format!("'{}' was deleted", branch.name);
    let now = read_after(root, &what, error.as_deref())?;
    deleted(&state, &now, branch, error)
}

fn deleted(
    before: &State,
    now: &State,
    branch: &Branch,
    error: Option<String>,
) -> Result<(), String> {
    let name = &branch.name;
    let left = local_settings(now, name);
    match now
        .branches
        .local
        .iter()
        .find(|after| after.refname == branch.refname)
    {
        // `git branch -d` deletes the ref, then warns but succeeds when it cannot remove the section. Settings of
        // other files (global, system) are not the branch's to remove: Git leaves them, so does GitMiro.
        None if !left.is_empty() => Err(format!(
            "Deleted '{name}' (it was on {}), but its settings remain in the repository config ({}){}: a new branch \
             named '{name}' would inherit them. Remove them with `git config --remove-section branch.{name}`",
            branch.id,
            describe(name, &left),
            error
                .map(|error| format!("; Git reported: {error}"))
                .unwrap_or_default()
        )),
        None => error.map_or(Ok(()), |error| {
            Err(format!(
                "Deleted '{name}' (it was on {}), but Git reported an error afterwards: {error}",
                branch.id
            ))
        }),
        Some(after) if after.id == branch.id => {
            let error = error.unwrap_or_else(|| "Git reported success".to_owned());
            if now.same_as(before) && section(now, name) == section(before, name) {
                Err(format!(
                    "Could not delete '{name}': {error}. Nothing was changed"
                ))
            } else {
                Err(format!(
                    "Could not delete '{name}': {error}. The branch was kept, but the repository changed meanwhile; \
                     reload and review it before going on"
                ))
            }
        }
        Some(after) => Err(format!(
            "'{name}' moved to {} while it was being deleted (another program changed it) and was kept. Reload the \
             branches and try again",
            after.id
        )),
    }
}

/// Sets the upstream of the local branch `refname` (still at `expected_id`) to `upstream`, a remote-tracking branch
/// or another local branch still at its id, or removes it (`None`). Refused unless its settings and upstream still
/// read as shown (`expected_config`, `expected_upstream`): the token does not cover the config. Never fetches,
/// creates a remote branch or switches.
pub(crate) fn set_upstream(
    root: &Path,
    refname: &str,
    expected_id: &str,
    expected_config: &UpstreamConfig,
    expected_upstream: Option<&str>,
    upstream: Option<(&str, &str)>,
    token: &str,
) -> Result<(), String> {
    let state = checked(root, token)?;
    let branch = local_branch(&state, refname, expected_id)?;
    if branch.config != *expected_config
        || branch.upstream.as_ref().map(|shown| shown.refname.as_str()) != expected_upstream
    {
        return Err(format!(
            "The upstream of '{}' changed since it was shown. Nothing was changed; reload the branches and try again",
            branch.name
        ));
    }
    let set_to;
    let args = match upstream {
        Some((target, target_id)) => {
            let candidates = if target.starts_with("refs/remotes/") && !target.ends_with("/HEAD") {
                &state.branches.remote
            } else if target.starts_with("refs/heads/") && target != refname {
                &state.branches.local
            } else {
                return Err(
                    "Choose a remote-tracking branch or another local branch as the upstream. Nothing was changed"
                        .to_owned(),
                );
            };
            find(candidates, target, target_id)?;
            set_to = format!("--set-upstream-to={target}");
            ["branch", set_to.as_str(), "--", branch.name.as_str()]
        }
        None if branch.config == UpstreamConfig::default() => {
            return Err(format!(
                "'{}' has no upstream. Nothing was changed",
                branch.name
            ));
        }
        None => ["branch", "--unset-upstream", "--", branch.name.as_str()],
    };
    let error = run(root, &args, "upstream-output");
    let what = format!("the upstream of '{}' was changed", branch.name);
    let now = read_after(root, &what, error.as_deref())?;
    upstream_changed(
        &state,
        &now,
        branch,
        upstream.map(|(target, _)| target),
        error,
    )
}

fn upstream_changed(
    before: &State,
    now: &State,
    branch: &Branch,
    target: Option<&str>,
    error: Option<String>,
) -> Result<(), String> {
    let name = &branch.name;
    let Some(after) = now
        .branches
        .local
        .iter()
        .find(|after| after.refname == branch.refname)
    else {
        return Err(format!(
            "'{name}' no longer exists after its upstream was changed ({}); reload the branches",
            error.as_deref().unwrap_or("Git reported success")
        ));
    };
    let (done, what) = match target {
        Some(target) => (
            after
                .upstream
                .as_ref()
                .is_some_and(|upstream| upstream.refname == target && !upstream.gone),
            format!("set to '{}'", short_name(target)),
        ),
        None => (
            after.config == UpstreamConfig::default(),
            "removed".to_owned(),
        ),
    };
    if done {
        return error.map_or(Ok(()), |error| {
            Err(format!(
                "The upstream of '{name}' was {what}, but Git reported an error afterwards: {error}"
            ))
        });
    }
    let error = error.unwrap_or_else(|| "Git reported success".to_owned());
    if section(now, name) == section(before, name)
        && after.upstream == branch.upstream
        && now.same_as(before)
    {
        return Err(format!(
            "Could not change the upstream of '{name}': {error}. Nothing was changed"
        ));
    }
    let value = |value: &Option<String>| {
        value
            .as_deref()
            .map_or("not set".to_owned(), |value| format!("'{value}'"))
    };
    Err(format!(
        "The upstream settings of '{name}' were only partly changed ({error}): branch.{name}.remote is {}, \
         branch.{name}.merge is {}. Set the upstream again, or remove it",
        value(&after.config.remote),
        value(&after.config.merge)
    ))
}

#[cfg(test)]
#[path = "branches_tests.rs"]
pub(crate) mod tests;
