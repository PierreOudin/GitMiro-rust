//! GM-87 (US5.3): list local and remote-tracking branches, create a branch and switch to it, switch to a local branch,
//! create a local branch from a remote-tracking one with its upstream. Contract, protections and limits:
//! `docs/gm87-branches-backend.md`.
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
use serde::Serialize;
use std::{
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
    fn token(&self) -> String {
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

struct State {
    branches: Branches,
    /// Unmerged index entries (a conflict, even without a merge in progress).
    conflicts: bool,
    /// Why the working tree could not be fingerprinted: every mutation is then refused.
    unverifiable: Option<String>,
}

impl State {
    /// Reads as `before` did, fingerprint included.
    fn same_as(&self, before: &State) -> bool {
        self.unverifiable.is_none() && self.branches.token == before.branches.token
    }
}

/// The branches, HEAD and the snapshot token. Writes nothing (not even the index's stat cache).
pub(crate) fn list(root: &Path) -> Result<Branches, String> {
    Ok(read(root)?.branches)
}

fn read(root: &Path) -> Result<State, String> {
    let head = head(root)?;
    let (local, remote) = refs(root, &head)?;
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
        unverifiable,
    })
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

fn refs(root: &Path, head: &Head) -> Result<(Vec<Branch>, Vec<Branch>), String> {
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
        let branch = Branch {
            refname: refname.to_owned(),
            name: short_name(refname).to_owned(),
            id: (*id).to_owned(),
            symbolic_target: (!symref.is_empty()).then(|| (*symref).to_owned()),
            current,
            upstream: (!upstream.is_empty()).then(|| tracking(upstream, track)),
            worktree,
        };
        if refname.starts_with("refs/heads/") {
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
fn checked(root: &Path, token: &str) -> Result<State, String> {
    let state = read(root)?;
    if let Some(error) = &state.unverifiable {
        return Err(format!(
            "The local changes could not be checked ({error}), so the switch cannot be confirmed safely. Nothing was \
             changed"
        ));
    }
    if state.branches.token != token {
        return Err(STALE.to_owned());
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
                "{operation} is in progress: finish or abort it before switching branches. Nothing was changed"
            ));
        }
    }
    if state.conflicts {
        return Err(
            "The index has unresolved conflicts: resolve them before switching branches. Nothing was changed"
                .to_owned(),
        );
    }
    Ok(state)
}

/// Refuses leaving a detached HEAD whose commits no branch, tag or remote-tracking ref keeps (only the reflog would).
fn check_leaving(root: &Path, head: &Head, target: &str) -> Result<(), String> {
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
    if !refname.starts_with("refs/heads/") {
        return Err("Only a local branch can be checked out. Nothing was changed".to_owned());
    }
    let branch = find(&state.branches.local, refname, expected_id)?;
    if let Some(worktree) = &branch.worktree {
        return Err(format!(
            "'{}' is checked out in another worktree ({worktree}). Nothing was changed",
            branch.name
        ));
    }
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
    switch(root, state, name, id, true)?;
    let Some(upstream) = upstream else {
        return Ok(());
    };
    let set_upstream = format!("--set-upstream-to={upstream}");
    fault("set-upstream")
        .map_err(|error| error.to_string())
        .and_then(|()| execute_ok(git_in(root, &["branch", &set_upstream, name]), Collect::default()).map(drop))
        .map_err(|error| {
            format!(
                "Switched to the new branch '{name}', but its upstream could not be set to '{}': {error}. Set the \
                 upstream again, or delete the branch",
                short_name(upstream)
            )
        })
}

/// `git switch` to the local branch `name`, expected to end on `id`. `created`: this action just created the branch,
/// which is removed again only when HEAD, read after Git stopped, shows the switch did not happen.
fn switch(root: &Path, before: &State, name: &str, id: &str, created: bool) -> Result<(), String> {
    // Fault points: `switch` before Git runs; `switch-output` after it ran, its outcome lost (timeout, broken pipe).
    let ran = fault("switch")
        .map_err(|error| error.to_string())
        .and_then(|()| {
            execute(
                git_in(
                    root,
                    &["switch", "--no-overwrite-ignore", "--no-guess", name],
                ),
                Collect::default(),
            )
        })
        .and_then(|(output, _)| {
            fault("switch-output")
                .map(|()| output)
                .map_err(|error| error.to_string())
        });
    let error = match ran {
        Ok(output) if output.status.success() => None,
        Ok(output) => Some(stderr_text(&output)),
        Err(error) => Some(error),
    };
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

#[cfg(test)]
#[path = "branches_tests.rs"]
mod tests;
