//! GM-87 (US5.3): list local and remote-tracking branches, create a branch and switch to it, switch to a local branch,
//! create a local branch from a remote-tracking one with its upstream. Contract, protections and limits:
//! `docs/gm87-branches-backend.md`.
//!
//! Every mutation is refused unless HEAD, the index and the working tree read as they did for the page's `token`
//! (from `list`), and its target ref still holds the object id the page showed. The new branch ref is created before
//! the switch, so a refused or failed switch only has to remove the ref it just created; `git switch` itself never
//! forces, merges, stashes or overwrites an ignored file (`--no-overwrite-ignore`).

use crate::{
    Collect, MAX_HISTORY_REFS_BYTES, conflict_blocks::fault, execute, execute_ok, git_in,
    git_output, history_head, is_object_id, optional_text, parse_status, stderr_text, stdout_text,
};
use serde::Serialize;
use std::{fs, path::Path};

const STALE: &str = "The repository changed since the branches were shown (HEAD, index or working tree). Nothing \
                     was changed; reload the branches and try again";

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
    let token = format!(
        "gm87-v1 {} {} {}",
        root.display(),
        head.token(),
        crate::conflict_blocks::object_id(root, &status, false)?
    );
    Ok(State {
        branches: Branches {
            head,
            local,
            remote,
            token,
        },
        conflicts,
    })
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
/// which is removed again when the switch does not happen.
fn switch(root: &Path, before: &State, name: &str, id: &str, created: bool) -> Result<(), String> {
    let (output, _) = match fault("switch") {
        Ok(()) => execute(
            git_in(
                root,
                &["switch", "--no-overwrite-ignore", "--no-guess", name],
            ),
            Collect::default(),
        )?,
        Err(error) => {
            let error = error.to_string();
            return Err(undo(root, before, created.then_some((name, id)), &error));
        }
    };
    let refname = format!("refs/heads/{name}");
    let after = head(root)?;
    let switched = matches!(&after, Head::Attached { refname: now, .. } if *now == refname);
    if !output.status.success() {
        let error = stderr_text(&output);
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

/// After a switch that did not happen: removes the branch this action created (`update-ref -d` with its old value:
/// only while it still points where it was created), and says whether anything else changed.
fn undo(root: &Path, before: &State, created: Option<(&str, &str)>, error: &str) -> String {
    let removed = created.map(|(name, id)| {
        let refname = format!("refs/heads/{name}");
        execute_ok(
            git_in(root, &["update-ref", "-d", &refname, id]),
            Collect::default(),
        )
        .is_ok()
    });
    let unchanged = read(root).is_ok_and(|now| now.branches.token == before.branches.token);
    let mut message = format!("Could not switch branches: {error}");
    match (created, removed) {
        (Some((name, _)), Some(false)) => message.push_str(&format!(
            ". The new branch '{name}' was created but is not checked out; switch to it or delete it"
        )),
        _ if unchanged => message.push_str(". Nothing was changed"),
        _ => {}
    }
    if !unchanged {
        message.push_str(
            ". Git stopped part-way: HEAD, the index or the working tree changed; review the status before going on",
        );
    }
    message
}

#[cfg(test)]
#[path = "branches_tests.rs"]
mod tests;
