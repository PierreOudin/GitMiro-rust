//! GM-80: resolving a conflicting file block by block, with a preview and an optional edit by hand. Design and
//! guarantees: `docs/gm80-conflict-resolution.md`.
//!
//! The blocks come from the index stages (1 base, 2 current, 3 incoming), never from the markers in the working tree:
//! Git diffs the base against each side (histogram), and `merge` groups the changes that overlap or touch into
//! conflict blocks, as Git's and JGit's three-way merges do. Lines keep their exact bytes; the result is rebuilt here
//! from the page's choices, never from text the page sends back (except an edit by hand, which is encoded with the
//! file's line ending and refused for files whose bytes a text area cannot carry).
//!
//! Writing is guarded by a snapshot token (stages, working tree bytes, attributes) computed again before anything is
//! written, then by Git's own `index.lock`, held while the stages are checked, the file is written and the index is
//! replaced. The file's bytes are backed up durably in the Git directory before they are replaced, since they may hold
//! edits made by hand before the conflict was shown.

use crate::{
    Collect, ConflictStage, MAX_GIT_STDOUT_BYTES, RepositoryStatus, check_git_path, execute_ok,
    git_in, git_path, git_path_os_string, has_conflict_stages, index_stages, is_object_id,
    read_blob, repository_status, stdout_text,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    ffi::OsString,
    fs,
    io::{self, Read, Seek, Write},
    ops::Range,
    path::{Path, PathBuf},
};

/// A side larger than this is refused, as `conflict_versions` calls it too large to preview.
const MAX_SIDE_BYTES: usize = MAX_GIT_STDOUT_BYTES;
/// The working tree file usually holds both sides and the markers.
const MAX_WORKTREE_BYTES: usize = 4 * MAX_SIDE_BYTES;
const STALE: &str = "The conflict changed since it was shown (file content, index or attributes). Nothing was \
                     written; reload the conflict";
/// Attributes that change how Git reads or writes this file; all of them are part of the snapshot.
const ATTRIBUTES: [&str; 6] = [
    "filter",
    "merge",
    "text",
    "eol",
    "ident",
    "working-tree-encoding",
];

/// A run of lines both sides agree on (unchanged, or changed by one side only, or changed the same way), or a
/// conflict block. Lines are shown as text and keep their line ending; a file that is not UTF-8 is shown with
/// replacement characters, but only its exact bytes are ever written.
#[derive(Debug, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(crate) enum Chunk {
    Common {
        lines: Vec<String>,
    },
    Conflict {
        current: Vec<String>,
        incoming: Vec<String>,
    },
}

#[derive(Debug, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub(crate) enum ConflictBlocks {
    Ready {
        /// What the page saw; `apply` refuses to write when the same reading gives another token.
        token: String,
        chunks: Vec<Chunk>,
        /// Added after a line that had none (the end of a side) when another line follows it.
        newline: &'static str,
        /// Why the result cannot be edited by hand; block choices still work.
        edit_blocker: Option<&'static str>,
    },
    /// The file is in conflict but cannot be resolved by blocks; the whole-side choice still can.
    Unsupported { reason: String },
}

/// What the page asks to write.
#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(crate) enum Resolution {
    /// One entry per conflict block; `None` is a block the user has not decided yet, and is refused.
    Blocks { choices: Vec<Option<BlockChoice>> },
    /// The result edited by hand.
    Text { text: String },
}

/// The lines kept from each side of a block, by index in that side, in file order. Both empty is "keep neither":
/// a decision, unlike an undecided block (`None`).
#[derive(Clone, Debug, Deserialize)]
pub(crate) struct BlockChoice {
    pub(crate) current: Vec<u32>,
    pub(crate) incoming: Vec<u32>,
    pub(crate) incoming_first: bool,
}

#[derive(Debug, PartialEq)]
enum Part<'a> {
    Common(Vec<&'a [u8]>),
    Conflict(Vec<&'a [u8]>, Vec<&'a [u8]>),
}

/// A change from the base to one side, in lines.
#[derive(Clone, Debug, PartialEq)]
struct Edit {
    base: Range<usize>,
    side: Range<usize>,
}

/// Everything a resolution is computed from, read again on every call.
struct Conflict {
    token: String,
    file: PathBuf,
    stages: BTreeMap<u8, ConflictStage>,
    /// The mode the resolved entry gets.
    mode: Vec<u8>,
    /// Base (empty when both sides added the file), current and incoming blobs.
    blobs: [Vec<u8>; 3],
    worktree: Vec<u8>,
}

/// `Ok(Err(reason))`: the file is in conflict, but not one this module resolves.
type Checked<T> = Result<Result<T, String>, String>;

fn unsupported<T>(reason: &str) -> Checked<T> {
    Ok(Err(reason.to_owned()))
}

pub(crate) fn conflict_blocks(root: &Path, path_bytes: &[u8]) -> Result<ConflictBlocks, String> {
    let conflict = match read_conflict(root, path_bytes)? {
        Ok(conflict) => conflict,
        Err(reason) => return Ok(ConflictBlocks::Unsupported { reason }),
    };
    let parts = parts(root, &conflict)?;
    let (newline, edit_blocker) = line_endings(&conflict.blobs);
    let text = |lines: &[&[u8]]| -> Vec<String> {
        lines
            .iter()
            .map(|line| String::from_utf8_lossy(line).into_owned())
            .collect()
    };
    let chunks = parts
        .iter()
        .map(|part| match part {
            Part::Common(lines) => Chunk::Common { lines: text(lines) },
            Part::Conflict(current, incoming) => Chunk::Conflict {
                current: text(current),
                incoming: text(incoming),
            },
        })
        .collect();
    Ok(ConflictBlocks::Ready {
        token: conflict.token,
        chunks,
        newline,
        edit_blocker,
    })
}

/// Writes the resolution to the working tree file and, with `stage`, makes it the file's only index entry. Refused,
/// with nothing written, unless the conflict reads exactly as it did for `token`.
pub(crate) fn apply(
    root: &Path,
    path_bytes: &[u8],
    token: &str,
    resolution: &Resolution,
    stage: bool,
) -> Result<RepositoryStatus, String> {
    let conflict = read_conflict(root, path_bytes)??;
    if conflict.token != token {
        return Err(STALE.to_owned());
    }
    let parts = parts(root, &conflict)?;
    let (newline, edit_blocker) = line_endings(&conflict.blobs);
    let content = match resolution {
        Resolution::Blocks { choices } => resolve(&parts, choices, newline)?,
        Resolution::Text { text } => encode(text, newline, edit_blocker)?,
    };
    if let Some(line) = conflict_marker_line(&content) {
        return Err(format!(
            "Line {line} of the result is a conflict marker (<<<<<<<, ||||||| or >>>>>>>); nothing was written"
        ));
    }
    if stage && split_index(root)? {
        return Err("This repository uses a split index (core.splitIndex), which GitMiro does not stage into; \
                    write the file only, then stage it"
            .to_owned());
    }
    let mut lock = IndexLock::acquire(root)?;
    // No other Git can write the index while the lock is held: these are the stages the page showed.
    if index_stages(root, path_bytes, None)? != conflict.stages {
        return Err(STALE.to_owned());
    }
    // The resolution as a blob (repository form), then as Git would check it out (end-of-line conversion,
    // working-tree-encoding, ident), converted by Git itself.
    let blob = object_id(root, &content, true)?;
    let on_disk = checkout_form(root, path_bytes, &blob)?;
    // The file's bytes, possibly edited by hand before the conflict was shown, are kept before anything is replaced:
    // described now, saved from the bytes read again through the opened (on Windows, locked) handle.
    let backup = Backup::prepare(
        root,
        path_bytes,
        &format!(
            "size {}\nobject {}\nwritten-object {}\naction {}\n",
            conflict.worktree.len(),
            object_id(root, &conflict.worktree, false)?,
            object_id(root, &on_disk, false)?,
            if stage {
                "write-and-stage"
            } else {
                "write-only"
            }
        ),
    )?;
    let (handle, original) = open_checked(&conflict.file, &conflict.worktree)?;
    let backup = backup.save(Some(&original), "written")?;
    write_over(handle, &original, &on_disk, &blob, &backup)?;
    if stage {
        lock.stage(root, path_bytes, Some((&conflict.mode, &blob)))
            .and_then(|_| lock.commit())
            .map_err(|error| {
                format!(
                    "The resolution was written to the file but not staged: {error}. Its previous content is backed \
                     up as {}",
                    backup.display()
                )
            })?;
    } else {
        drop(lock);
    }
    repository_status(root)
}

fn read_conflict(root: &Path, path_bytes: &[u8]) -> Checked<Conflict> {
    check_git_path(path_bytes)?;
    let stages = index_stages(root, path_bytes, None)?;
    if !has_conflict_stages(&stages) {
        return Err("The selected file is no longer in conflict".to_owned());
    }
    let (Some(current), Some(incoming)) = (stages.get(&2), stages.get(&3)) else {
        return unsupported(
            "One side deleted the file: resolve it with Keep current or Keep incoming",
        );
    };
    let base = stages.get(&1);
    let modes = || {
        [base, Some(current), Some(incoming)]
            .into_iter()
            .flatten()
            .map(|stage| stage.mode.as_slice())
    };
    if modes().any(|mode| mode == b"160000") {
        return unsupported(
            "Submodule conflicts can only be resolved with Keep current or Keep incoming",
        );
    }
    if modes().any(|mode| mode == b"120000") {
        return unsupported(
            "Symbolic link conflicts can only be resolved with Keep current or Keep incoming",
        );
    }
    if modes().any(|mode| mode != b"100644" && mode != b"100755") {
        return unsupported(
            "This kind of index entry can only be resolved with Keep current or Keep incoming",
        );
    }
    // As a merge does: the side that changed the mode wins; both changing it is a conflict of its own.
    let mode = if current.mode == incoming.mode
        || base.is_some_and(|base| base.mode == current.mode)
    {
        incoming.mode.clone()
    } else if base.is_some_and(|base| base.mode == incoming.mode) {
        current.mode.clone()
    } else {
        return unsupported(
            "The sides disagree on the executable bit: resolve it with Keep current or Keep incoming",
        );
    };
    let attributes = attributes(root, path_bytes)?;
    let value = |name: &str| {
        attributes
            .iter()
            .find(|(attribute, _)| attribute == name)
            .map(|(_, value)| value.as_str())
    };
    if !matches!(value("filter"), Some("unspecified" | "unset")) {
        return unsupported(
            "Files with a filter attribute (such as Git LFS) can only be resolved with Keep current or Keep incoming",
        );
    }
    if value("merge") == Some("unset") {
        return unsupported(
            "This file is marked binary (-merge) in .gitattributes: resolve it with Keep current or Keep incoming",
        );
    }
    let mut blobs: [Vec<u8>; 3] = Default::default();
    for (blob, stage) in blobs.iter_mut().zip([base, Some(current), Some(incoming)]) {
        let Some(stage) = stage else { continue };
        let Some(bytes) = read_blob(root, &stage.object_id)? else {
            return unsupported(
                "A version exceeds the 512 KiB limit: resolve it with Keep current or Keep incoming",
            );
        };
        if bytes.contains(&0) {
            return unsupported(
                "Binary files can only be resolved with Keep current or Keep incoming",
            );
        }
        *blob = bytes;
    }
    let file = match worktree_file(root, path_bytes)? {
        Ok(file) => file,
        Err(reason) => return Ok(Err(reason)),
    };
    let worktree =
        fs::read(&file).map_err(|error| format!("Could not read the file: {}", error.kind()))?;
    if worktree.len() > MAX_WORKTREE_BYTES {
        return unsupported(
            "The file exceeds the 2 MiB limit: resolve it with Keep current or Keep incoming",
        );
    }
    let token = snapshot_token(
        "gm80-v1",
        root,
        path_bytes,
        &stages,
        &format!("{} {}", worktree.len(), object_id(root, &worktree, false)?),
        &attributes,
    );
    Ok(Ok(Conflict {
        token,
        file,
        stages,
        mode,
        blobs,
        worktree,
    }))
}

/// Everything a resolution depends on, as plain text: the repository, the path, every stage's mode and object id,
/// the working tree entry (GM-80: the file's size and object id) and the attributes Git reads or writes it with.
pub(crate) fn snapshot_token(
    version: &str,
    root: &Path,
    path_bytes: &[u8],
    stages: &BTreeMap<u8, ConflictStage>,
    worktree: &str,
    attributes: &[(String, String)],
) -> String {
    use std::fmt::Write as _;
    let mut token = format!(
        "{version}\nroot {}\npath {}",
        root.display(),
        hex(path_bytes)
    );
    for stage in 0..=3 {
        match stages.get(&stage) {
            Some(entry) => write!(
                token,
                "\nstage{stage} {} {}",
                String::from_utf8_lossy(&entry.mode),
                String::from_utf8_lossy(&entry.object_id)
            ),
            None => write!(token, "\nstage{stage} -"),
        }
        .unwrap();
    }
    write!(token, "\nworktree {worktree}").unwrap();
    for (name, value) in attributes {
        write!(token, "\nattr {name} {value}").unwrap();
    }
    token
}

/// The file in the working tree, reached through real folders only (as GM-78 walks it), and a regular file.
fn worktree_file(root: &Path, path_bytes: &[u8]) -> Checked<PathBuf> {
    let (_, item) = crate::reveal::resolve(root, path_bytes, |path| fs::symlink_metadata(path))?;
    let Ok(file) = item else {
        return unsupported(
            "The file is missing from the working tree, or a link is on its way: resolve it with Keep current or \
             Keep incoming",
        );
    };
    match fs::symlink_metadata(&file) {
        Ok(metadata) if metadata.is_file() => Ok(Ok(file)),
        Ok(_) => unsupported(
            "The working tree holds a link or a folder at this path: resolve it with Keep current or Keep incoming",
        ),
        Err(error) => Err(format!("Could not read the file: {}", error.kind())),
    }
}

fn attributes(root: &Path, path_bytes: &[u8]) -> Result<Vec<(String, String)>, String> {
    let input = [path_bytes, b"\0"].concat();
    let mut args = vec!["check-attr", "--stdin", "-z"];
    args.extend(ATTRIBUTES);
    let output = execute_ok(
        git_in(root, &args),
        Collect {
            input: Some(&input),
            ..Collect::default()
        },
    )?;
    // path NUL attribute NUL value NUL, once per attribute.
    let fields: Vec<_> = output.stdout.split(|byte| *byte == 0).collect();
    let attributes: Vec<_> = fields
        .as_chunks::<3>()
        .0
        .iter()
        .map(|[_, name, value]| {
            (
                String::from_utf8_lossy(name).into_owned(),
                String::from_utf8_lossy(value).into_owned(),
            )
        })
        .collect();
    if attributes.len() != ATTRIBUTES.len() {
        return Err("Git returned invalid attributes".to_owned());
    }
    Ok(attributes)
}

/// The object id of `bytes` as a blob, taken as they are (no filter); `write` also stores the blob.
pub(crate) fn object_id(root: &Path, bytes: &[u8], write: bool) -> Result<String, String> {
    let args: &[&str] = if write {
        &["hash-object", "-w", "--no-filters", "--stdin"]
    } else {
        &["hash-object", "--no-filters", "--stdin"]
    };
    let id = stdout_text(&execute_ok(
        git_in(root, args),
        Collect {
            input: Some(bytes),
            ..Collect::default()
        },
    )?);
    if !is_object_id(&id) {
        return Err("Git returned an invalid object ID".to_owned());
    }
    Ok(id)
}

pub(crate) fn split_index(root: &Path) -> Result<bool, String> {
    let output = execute_ok(
        git_in(root, &["rev-parse", "--shared-index-path"]),
        Collect::default(),
    )?;
    Ok(!stdout_text(&output).is_empty())
}

/// `blob` as `git checkout` would write it at this path.
fn checkout_form(root: &Path, path_bytes: &[u8], blob: &str) -> Result<Vec<u8>, String> {
    let mut path = OsString::from("--path=");
    path.push(git_path_os_string(path_bytes)?);
    let mut command = git_in(root, &["cat-file", "--filters"]);
    command.arg(path).arg(blob);
    Ok(execute_ok(
        command,
        Collect {
            stdout_limit: MAX_WORKTREE_BYTES,
            ..Collect::default()
        },
    )?
    .stdout)
}

/// The lines of `bytes`, each with its line ending; the last one may have none.
fn lines(bytes: &[u8]) -> Vec<&[u8]> {
    bytes.split_inclusive(|byte| *byte == b'\n').collect()
}

fn parts<'a>(root: &Path, conflict: &'a Conflict) -> Result<Vec<Part<'a>>, String> {
    let [base, current, incoming] = conflict.blobs.each_ref().map(|blob| lines(blob));
    let base_stage = conflict.stages.get(&1);
    let current_edits = edits(root, base_stage, &conflict.stages[&2], &base, &current)?;
    let incoming_edits = edits(root, base_stage, &conflict.stages[&3], &base, &incoming)?;
    Ok(merge(&current, &incoming, &current_edits, &incoming_edits))
}

/// The changes from the base to one side, from `git diff` of the two blobs (histogram, as Kotlin's JGit merge, and
/// no indent heuristic, which JGit does not have). Without a base (both sides added the file) the side is one
/// insertion.
fn edits(
    root: &Path,
    base: Option<&ConflictStage>,
    side: &ConflictStage,
    base_lines: &[&[u8]],
    side_lines: &[&[u8]],
) -> Result<Vec<Edit>, String> {
    let Some(base) = base else {
        return Ok(if side_lines.is_empty() {
            Vec::new()
        } else {
            vec![Edit {
                base: 0..0,
                side: 0..side_lines.len(),
            }]
        });
    };
    if base.object_id == side.object_id {
        return Ok(Vec::new());
    }
    let id = |stage: &ConflictStage| String::from_utf8_lossy(&stage.object_id).into_owned();
    let (base_id, side_id) = (id(base), id(side));
    let mut command = git_in(
        root,
        &[
            "diff",
            "--no-ext-diff",
            "--no-textconv",
            "--text",
            "--no-color",
            "--histogram",
            "--no-indent-heuristic",
            "--unified=0",
            "--inter-hunk-context=0",
            &base_id,
            &side_id,
            "--",
        ],
    );
    command.env_remove("GIT_DIFF_OPTS");
    let output = execute_ok(
        command,
        Collect {
            // Every line of both blobs, with a one-byte prefix each.
            stdout_limit: 4 * MAX_SIDE_BYTES + 64 * 1024,
            ..Collect::default()
        },
    )?;
    let invalid = || "Git returned a diff that does not match the conflict".to_owned();
    // Only hunk headers start with "@@": diff lines start with '+', '-', ' ' or '\', file headers with their names.
    let mut edits = Vec::new();
    for line in output.stdout.split(|byte| *byte == b'\n') {
        let Some(header) = line.strip_prefix(b"@@ -") else {
            continue;
        };
        let end = header
            .windows(3)
            .position(|window| window == b" @@")
            .ok_or_else(invalid)?;
        let ranges = std::str::from_utf8(&header[..end]).map_err(|_| invalid())?;
        let (old, new) = ranges.split_once(" +").ok_or_else(invalid)?;
        edits.push(Edit {
            base: hunk_range(old).ok_or_else(invalid)?,
            side: hunk_range(new).ok_or_else(invalid)?,
        });
    }
    check_edits(&edits, base_lines, side_lines)
        .then_some(edits)
        .ok_or_else(invalid)
}

/// `start,count` of a hunk header as a 0-based range; a count of 0 names the position after line `start`.
fn hunk_range(text: &str) -> Option<Range<usize>> {
    let (start, count) = match text.split_once(',') {
        Some((start, count)) => (start.parse::<usize>().ok()?, count.parse::<usize>().ok()?),
        None => (text.parse().ok()?, 1),
    };
    Some(if count == 0 {
        start..start
    } else {
        start.checked_sub(1)?..start - 1 + count
    })
}

/// Whether `edits` turn `base` into `side`: in order, in bounds, and every line outside them the same on both.
fn check_edits(edits: &[Edit], base: &[&[u8]], side: &[&[u8]]) -> bool {
    let tail = Edit {
        base: base.len()..base.len(),
        side: side.len()..side.len(),
    };
    let (mut base_at, mut side_at) = (0, 0);
    for edit in edits.iter().chain([&tail]) {
        if edit.base.start < base_at
            || edit.side.start < side_at
            || edit.base.end > base.len()
            || edit.side.end > side.len()
            || edit.base.start - base_at != edit.side.start - side_at
            || base[base_at..edit.base.start] != side[side_at..edit.side.start]
        {
            return false;
        }
        (base_at, side_at) = (edit.base.end, edit.side.end);
    }
    true
}

/// Three-way merge of two sides from their edits of the same base. Edits of both sides that overlap or touch (one
/// ending on the line where the other starts, or two insertions at the same place) form one region, as in Git's
/// `xdl_merge` and JGit's `MergeAlgorithm`. A region changed by one side, or by both the same way, is common; otherwise
/// it is a conflict, without the lines both sides start or end it with.
fn merge<'a>(
    current: &[&'a [u8]],
    incoming: &[&'a [u8]],
    current_edits: &[Edit],
    incoming_edits: &[Edit],
) -> Vec<Part<'a>> {
    let mut parts = Vec::new();
    // Positions in the base, current and incoming lines.
    let (mut base_at, mut current_at, mut incoming_at) = (0, 0, 0);
    let mut current_edits = current_edits.iter().peekable();
    let mut incoming_edits = incoming_edits.iter().peekable();
    loop {
        let start = match (current_edits.peek(), incoming_edits.peek()) {
            (None, None) => break,
            (Some(edit), None) | (None, Some(edit)) => edit.base.start,
            (Some(left), Some(right)) => left.base.start.min(right.base.start),
        };
        // Lines no side changed.
        let unchanged = start - base_at;
        push_common(&mut parts, &current[current_at..current_at + unchanged]);
        current_at += unchanged;
        incoming_at += unchanged;
        // Where each side was last aligned with the base: (base line, side line).
        let (mut current_aligned, mut incoming_aligned) =
            ((start, current_at), (start, incoming_at));
        let (mut current_changed, mut incoming_changed) = (false, false);
        let mut end = start;
        loop {
            if let Some(edit) = current_edits.next_if(|edit| edit.base.start <= end) {
                end = end.max(edit.base.end);
                current_aligned = (edit.base.end, edit.side.end);
                current_changed = true;
            } else if let Some(edit) = incoming_edits.next_if(|edit| edit.base.start <= end) {
                end = end.max(edit.base.end);
                incoming_aligned = (edit.base.end, edit.side.end);
                incoming_changed = true;
            } else {
                break;
            }
        }
        let current_end = current_aligned.1 + (end - current_aligned.0);
        let incoming_end = incoming_aligned.1 + (end - incoming_aligned.0);
        let current_lines = &current[current_at..current_end];
        let incoming_lines = &incoming[incoming_at..incoming_end];
        match (current_changed, incoming_changed) {
            (true, true) if current_lines != incoming_lines => {
                push_conflict(&mut parts, current_lines, incoming_lines)
            }
            (true, _) => push_common(&mut parts, current_lines),
            _ => push_common(&mut parts, incoming_lines),
        }
        (base_at, current_at, incoming_at) = (end, current_end, incoming_end);
    }
    push_common(&mut parts, &current[current_at..]);
    parts
}

fn push_common<'a>(parts: &mut Vec<Part<'a>>, lines: &[&'a [u8]]) {
    if lines.is_empty() {
        return;
    }
    match parts.last_mut() {
        Some(Part::Common(common)) => common.extend_from_slice(lines),
        _ => parts.push(Part::Common(lines.to_vec())),
    }
}

fn push_conflict<'a>(parts: &mut Vec<Part<'a>>, current: &[&'a [u8]], incoming: &[&'a [u8]]) {
    let prefix = current
        .iter()
        .zip(incoming)
        .take_while(|(left, right)| left == right)
        .count();
    let suffix = current[prefix..]
        .iter()
        .rev()
        .zip(incoming[prefix..].iter().rev())
        .take_while(|(left, right)| left == right)
        .count();
    push_common(parts, &current[..prefix]);
    parts.push(Part::Conflict(
        current[prefix..current.len() - suffix].to_vec(),
        incoming[prefix..incoming.len() - suffix].to_vec(),
    ));
    push_common(parts, &current[current.len() - suffix..]);
}

/// The line ending added between a line that had none and the next one, and why the result cannot be edited by hand:
/// a text area only holds Unicode text with `\n` line breaks, so a file that is not UTF-8, mixes line endings or has
/// a lone `\r` could not be written back as it was.
fn line_endings(blobs: &[Vec<u8>; 3]) -> (&'static str, Option<&'static str>) {
    let (mut crlf, mut lf, mut lone_cr) = (false, false, false);
    for line in blobs.iter().flat_map(|blob| lines(blob)) {
        let body = match line.strip_suffix(b"\n") {
            Some(body) => match body.strip_suffix(b"\r") {
                Some(body) => {
                    crlf = true;
                    body
                }
                None => {
                    lf = true;
                    body
                }
            },
            None => line,
        };
        lone_cr |= body.contains(&b'\r');
    }
    let newline = if crlf && !lf { "\r\n" } else { "\n" };
    let blocker = if blobs.iter().any(|blob| std::str::from_utf8(blob).is_err()) {
        Some(
            "This file is not valid UTF-8: it is shown with replacement characters and can only be resolved with block choices, which keep its exact bytes",
        )
    } else if crlf && lf || lone_cr {
        Some(
            "This file mixes line endings: it can only be resolved with block choices, which keep each line's exact bytes",
        )
    } else {
        None
    };
    (newline, blocker)
}

/// The resolved file from block choices: common lines, then each block's kept lines.
fn resolve(
    parts: &[Part],
    choices: &[Option<BlockChoice>],
    newline: &str,
) -> Result<Vec<u8>, String> {
    let blocks = parts
        .iter()
        .filter(|part| matches!(part, Part::Conflict(..)))
        .count();
    if choices.len() != blocks {
        return Err(STALE.to_owned());
    }
    let undecided = choices.iter().filter(|choice| choice.is_none()).count();
    if undecided > 0 {
        return Err(format!(
            "{undecided} of {blocks} conflict blocks are still undecided; nothing was written"
        ));
    }
    let mut kept = Vec::new();
    let mut choices = choices.iter().flatten();
    for part in parts {
        match part {
            Part::Common(lines) => kept.extend_from_slice(lines),
            Part::Conflict(current, incoming) => {
                let choice = choices.next().expect("one choice per block");
                let current = pick(current, &choice.current)?;
                let incoming = pick(incoming, &choice.incoming)?;
                let (first, second) = if choice.incoming_first {
                    (incoming, current)
                } else {
                    (current, incoming)
                };
                kept.extend(first);
                kept.extend(second);
            }
        }
    }
    Ok(join(&kept, newline))
}

/// The lines at `indices`, which must be in bounds and strictly increasing (each line once, in file order).
fn pick<'a>(lines: &[&'a [u8]], indices: &[u32]) -> Result<Vec<&'a [u8]>, String> {
    if indices.windows(2).any(|pair| pair[0] >= pair[1])
        || indices
            .last()
            .is_some_and(|last| *last as usize >= lines.len())
    {
        return Err("Invalid block choice".to_owned());
    }
    Ok(indices.iter().map(|index| lines[*index as usize]).collect())
}

/// Only the last line of a side can lack its line ending; a line after it needs one.
fn join(lines: &[&[u8]], newline: &str) -> Vec<u8> {
    let mut bytes = Vec::new();
    for (index, line) in lines.iter().enumerate() {
        bytes.extend_from_slice(line);
        if index + 1 < lines.len() && !line.ends_with(b"\n") {
            bytes.extend_from_slice(newline.as_bytes());
        }
    }
    bytes
}

/// A result edited by hand, with the file's line ending.
fn encode(text: &str, newline: &str, blocker: Option<&str>) -> Result<Vec<u8>, String> {
    if let Some(blocker) = blocker {
        return Err(blocker.to_owned());
    }
    let text = text.replace("\r\n", "\n");
    if text.contains('\r') {
        return Err("The edited text has a carriage return without a line feed".to_owned());
    }
    Ok(if newline == "\r\n" {
        text.replace('\n', "\r\n")
    } else {
        text
    }
    .into_bytes())
}

/// The first line (1-based) that is a conflict marker as Git writes them: 7 or more `<`, `|` or `>`, then the end of
/// the line or a space. A `=======` line alone is ordinary text (a Markdown underline); within a conflict the start
/// marker is found first.
fn conflict_marker_line(bytes: &[u8]) -> Option<usize> {
    bytes
        .split(|byte| *byte == b'\n')
        .position(|line| {
            let line = line.strip_suffix(b"\r").unwrap_or(line);
            b"<|>".iter().any(|marker| {
                let run = line.iter().take_while(|byte| *byte == marker).count();
                run >= 7 && matches!(line.get(run), None | Some(b' ' | b'\t'))
            })
        })
        .map(|index| index + 1)
}

/// Opens the working tree file for writing and checks it still holds `expected`; returns the handle and the bytes read
/// from it. On Windows the file is opened without sharing write or delete access, so no other program can write,
/// replace or delete it until the handle is closed; elsewhere locks are advisory and the check and the write are only
/// milliseconds apart (see the doc).
fn open_checked(file: &Path, expected: &[u8]) -> Result<(fs::File, Vec<u8>), String> {
    let mut options = fs::OpenOptions::new();
    options.read(true).write(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // FILE_SHARE_READ only; FILE_FLAG_OPEN_REPARSE_POINT opens a link itself, never its target.
        options.share_mode(0x1).custom_flags(0x0020_0000);
    }
    let mut handle = options.open(file).map_err(|error| match error.raw_os_error() {
        #[cfg(windows)]
        Some(32 | 33) => "Another program has the file open; nothing was written. Close it and try again".to_owned(),
        _ if error.kind() == io::ErrorKind::PermissionDenied => {
            "Permission denied: the file cannot be written (read-only or locked); nothing was written".to_owned()
        }
        _ if error.kind() == io::ErrorKind::NotFound => STALE.to_owned(),
        _ => format!("Could not open the file: {}; nothing was written", error.kind()),
    })?;
    let opened = handle
        .metadata()
        .map_err(|error| format!("Could not read the file: {}", error.kind()))?;
    #[cfg(unix)]
    let replaced = {
        // No O_NOFOLLOW in std: the path must still name the very file that was opened.
        use std::os::unix::fs::MetadataExt;
        !fs::symlink_metadata(file).is_ok_and(|on_path| {
            on_path.is_file() && on_path.ino() == opened.ino() && on_path.dev() == opened.dev()
        })
    };
    #[cfg(not(unix))]
    let replaced = false;
    if !opened.is_file() || replaced {
        return Err(STALE.to_owned());
    }
    // A write in place would also change every other name of the file, maybe outside the repository.
    // ponytail: Unix only; std reads no link count on Windows (documented limit).
    #[cfg(unix)]
    if std::os::unix::fs::MetadataExt::nlink(&opened) > 1 {
        return Err(
            "The file has other hard links, which the resolution would change too; nothing was written"
                .to_owned(),
        );
    }
    let mut current = Vec::new();
    (&mut handle)
        .take(MAX_WORKTREE_BYTES as u64 + 1)
        .read_to_end(&mut current)
        .map_err(|error| format!("Could not read the file: {}", error.kind()))?;
    if current != expected {
        return Err(STALE.to_owned());
    }
    Ok((handle, current))
}

/// Writes `new` over the opened file, which holds `old`. A write that fails after it started puts `old` back.
fn write_over(
    mut handle: fs::File,
    old: &[u8],
    new: &[u8],
    blob: &str,
    backup: &Path,
) -> Result<(), String> {
    let write = |handle: &mut fs::File, bytes: &[u8], faults: bool| -> io::Result<()> {
        if faults {
            fault("before-write")?;
        }
        handle.rewind()?;
        let (head, tail) = bytes.split_at(bytes.len() / 2);
        handle.write_all(head)?;
        if faults {
            fault("mid-write")?;
        }
        handle.write_all(tail)?;
        handle.set_len(bytes.len() as u64)?;
        handle.sync_all()
    };
    write(&mut handle, new, true).map_err(|error| {
        let restored = write(&mut handle, old, false).is_ok();
        format!(
            "Could not write the file ({}); {}. The conflict is still in the index, the resolution is saved as blob \
             {blob} and the previous content is backed up as {}",
            error.kind(),
            if restored {
                "its previous content was put back"
            } else {
                "it may be incomplete"
            },
            backup.display()
        )
    })
}

/// Where the bytes a resolution replaces are kept: GitMiro's folder in the Git directory of this working tree (per
/// linked worktree), never in the working tree, so Git never lists, tracks or stages them. Kept until deleted by hand.
const BACKUP_DIR: &str = "gitmiro/conflict-backups";

/// A backup of the working tree entry: described before the file is opened (every Git call is made then), saved once
/// the bytes read from the opened file are checked, so only file writes stand between the check and the write. The
/// whole-side resolution (`conflict_side.rs`) moves the entry in instead of copying its bytes.
pub(crate) struct Backup {
    pub(crate) dir: PathBuf,
    pub(crate) id: String,
    pub(crate) description: String,
}

impl Backup {
    /// Creates the folder and starts the description; `details` (`key value` lines) describe the entry backed up and
    /// what replaces it.
    pub(crate) fn prepare(root: &Path, path_bytes: &[u8], details: &str) -> Result<Self, String> {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let dir = git_path(root, BACKUP_DIR).map_err(|error| {
            format!("Could not find the backup folder ({error}); nothing was written")
        })?;
        private_dir(&dir)?;
        let created = utc(std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default());
        let id = format!(
            "{created}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        );
        let description = format!(
            "gitmiro-conflict-backup 1\nid {id}\ncreated {created}\nrepository {}\npath {}\npath-hex {}\n{details}",
            root.display().to_string().escape_debug(),
            String::from_utf8_lossy(path_bytes).escape_debug(),
            hex(path_bytes)
        );
        Ok(Self {
            dir,
            id,
            description,
        })
    }

    /// Saves `original` as `<id>.orig` (unless the entry was moved there already, `None`) and the description as
    /// `<id>.txt`, flushes the folder (Unix), then reads both back. Each is written to a new private temporary file,
    /// flushed to disk, then published under its name by a hard link, which fails if the name exists: a published
    /// name only ever holds complete bytes, and the `.txt` (published last) marks a complete backup. Returns the
    /// backup's path without extension. Any failure refuses the resolution before the working tree or the index is
    /// touched; `nothing` ends the error ("written", "changed").
    pub(crate) fn save(&self, original: Option<&[u8]>, nothing: &str) -> Result<PathBuf, String> {
        let failed = |step: &str, error: io::Error| {
            format!(
                "Could not back up the file before writing ({step}: {}); nothing was {nothing}",
                error.kind()
            )
        };
        let files: Vec<_> = original
            .map(|bytes| (format!("{}.orig", self.id), bytes))
            .into_iter()
            .chain([(format!("{}.txt", self.id), self.description.as_bytes())])
            .collect();
        for (name, bytes) in &files {
            write_new(&self.dir, name, bytes)
                .map_err(|error| failed("writing the backup", error))?;
        }
        #[cfg(unix)]
        fs::File::open(&self.dir)
            .and_then(|dir| dir.sync_all())
            .map_err(|error| failed("flushing the backup folder", error))?;
        for (name, bytes) in &files {
            if fs::read(self.dir.join(name))
                .map_err(|error| failed("checking the backup", error))?
                != *bytes
            {
                return Err(format!(
                    "The backup does not read back as written; nothing was {nothing}"
                ));
            }
        }
        Ok(self.dir.join(&self.id))
    }
}

/// Creates the backup folder, private to the user on Unix (0700); refuses one that is a link or that others can read.
/// On Windows it inherits the access rights of the Git directory, which already holds every version of the file.
fn private_dir(dir: &Path) -> Result<(), String> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    let not_private =
        "The backup folder is not private (a link, or readable by others); nothing was written";
    builder.create(dir).map_err(|error| {
        format!(
            "Could not create the backup folder ({}); nothing was written",
            error.kind()
        )
    })?;
    let metadata = fs::symlink_metadata(dir).map_err(|error| {
        format!(
            "Could not read the backup folder ({}); nothing was written",
            error.kind()
        )
    })?;
    if !metadata.is_dir() {
        return Err(not_private.to_owned());
    }
    #[cfg(unix)]
    if std::os::unix::fs::MetadataExt::mode(&metadata) & 0o077 != 0 {
        return Err(not_private.to_owned());
    }
    Ok(())
}

/// Creates `dir/name` holding `bytes`, never replacing a file (see `Backup::save`). The temporary file is removed on success
/// and failure alike; only a crash leaves it, never under the published name.
pub(crate) fn write_new(dir: &Path, name: &str, bytes: &[u8]) -> io::Result<()> {
    let temporary = dir.join(format!("{name}.tmp"));
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = options.open(&temporary)?;
    let mut publish = || {
        let (head, tail) = bytes.split_at(bytes.len() / 2);
        file.write_all(head)?;
        fault("backup-write")?;
        file.write_all(tail)?;
        file.sync_all()?;
        fs::hard_link(&temporary, dir.join(name))
    };
    let published = publish();
    drop(file);
    let _ = fs::remove_file(&temporary);
    published
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// A UTC time as ISO 8601 basic format with milliseconds (`20261212T130501.123Z`): sortable, and valid in file names.
fn utc(since_epoch: std::time::Duration) -> String {
    let seconds = since_epoch.as_secs();
    // Days to civil date (Howard Hinnant's `civil_from_days`), for days after 1970.
    let days = seconds / 86_400 + 719_468;
    let (era, day_of_era) = (days / 146_097, days % 146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_index = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_index + 2) / 5 + 1;
    let month = if month_index < 10 {
        month_index + 3
    } else {
        month_index - 9
    };
    let year = year_of_era + era * 400 + u64::from(month <= 2);
    let time = seconds % 86_400;
    format!(
        "{year:04}{month:02}{day:02}T{:02}{:02}{:02}.{:03}Z",
        time / 3_600,
        time % 3_600 / 60,
        time % 60,
        since_epoch.subsec_millis()
    )
}

#[cfg(test)]
thread_local! {
    /// Test fault injection: the named point fails with an error, or panics when `true` (a simulated crash: the
    /// error handling after that point does not run).
    static FAULT: std::cell::Cell<Option<(&'static str, bool)>> = const { std::cell::Cell::new(None) };
}

/// A deterministic failure point for tests; nothing outside them.
pub(crate) fn fault(point: &'static str) -> io::Result<()> {
    #[cfg(test)]
    if let Some((at, crash)) = FAULT.get()
        && at == point
    {
        assert!(!crash, "simulated crash at {point}");
        return Err(io::Error::other("injected fault"));
    }
    let _ = point;
    Ok(())
}

/// Git's `index.lock`, created exclusively as Git creates it: while it exists, no other Git process writes the index.
/// Dropping it removes the lock (and the working copy of the index) unless `commit` made the copy the index.
pub(crate) struct IndexLock {
    index: PathBuf,
    lock: PathBuf,
    copy: Option<PathBuf>,
}

impl IndexLock {
    pub(crate) fn acquire(root: &Path) -> Result<Self, String> {
        let index = git_path(root, "index")?;
        let mut lock = index.clone().into_os_string();
        lock.push(".lock");
        let lock = PathBuf::from(lock);
        match fs::OpenOptions::new().write(true).create_new(true).open(&lock) {
            Ok(_) => Ok(Self { index, lock, copy: None }),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Err(
                "Another Git process is using the index (index.lock exists); nothing was written. Try again once it \
                 has finished, or delete .git/index.lock if no Git process is running"
                    .to_owned(),
            ),
            Err(error) => Err(format!("Could not lock the index: {}; nothing was written", error.kind())),
        }
    }

    /// In a copy of the index, makes `entry` (mode, object id) the only (stage 0) entry of the path, or with `None`
    /// removes every entry of the path; checks the copy and returns its path. The index itself is unchanged.
    pub(crate) fn stage(
        &mut self,
        root: &Path,
        path_bytes: &[u8],
        entry: Option<(&[u8], &str)>,
    ) -> Result<PathBuf, String> {
        let mut copy = self.index.clone().into_os_string();
        copy.push(format!(".gitmiro-{}", std::process::id()));
        let copy = PathBuf::from(copy);
        self.copy = Some(copy.clone());
        fs::copy(&self.index, &copy)
            .map_err(|error| format!("Could not copy the index: {}", error.kind()))?;
        // `--force-remove` drops every stage of the path, whatever the object format (SHA-1 or SHA-256).
        let info = entry.map(|(mode, blob)| {
            let mut info = [mode, b" ", blob.as_bytes(), b"\t", path_bytes].concat();
            info.push(0);
            info
        });
        let mut command = match &info {
            Some(_) => git_in(root, &["update-index", "-z", "--index-info"]),
            None => {
                let mut command = git_in(root, &["update-index", "--force-remove", "--"]);
                command.arg(git_path_os_string(path_bytes)?);
                command
            }
        };
        command.env("GIT_INDEX_FILE", &copy);
        execute_ok(
            command,
            Collect {
                input: info.as_deref(),
                ..Collect::default()
            },
        )?;
        let expected: BTreeMap<_, _> = entry
            .map(|(mode, blob)| {
                (
                    0,
                    ConflictStage {
                        mode: mode.to_vec(),
                        object_id: blob.as_bytes().to_vec(),
                    },
                )
            })
            .into_iter()
            .collect();
        if index_stages(root, path_bytes, Some(&copy))? != expected {
            return Err("Git did not stage the resolution as expected".to_owned());
        }
        Ok(copy)
    }

    /// Renames the copy `stage` made over the index while the lock is still held.
    pub(crate) fn commit(mut self) -> Result<(), String> {
        let copy = self.copy.take().expect("stage runs before commit");
        let renamed = fault("stage")
            .map_err(|error| error.to_string())
            .and_then(|()| {
                fs::rename(&copy, &self.index)
                    .map_err(|error| format!("Could not replace the index: {}", error.kind()))
            });
        if renamed.is_err() {
            self.copy = Some(copy);
        }
        renamed
    }
}

impl Drop for IndexLock {
    fn drop(&mut self) {
        if let Some(copy) = &self.copy {
            let _ = fs::remove_file(copy);
        }
        let _ = fs::remove_file(&self.lock);
    }
}

#[cfg(test)]
#[path = "conflict_blocks_tests.rs"]
pub(crate) mod tests;
