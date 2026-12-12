//! GM-81: the whole-side resolution (Keep current / Keep incoming) with the guarantees of the block resolver (GM-80).
//! Design and limits: `docs/gm80-conflict-resolution.md`, section "Whole-side resolution".
//!
//! The diff of a conflicting file carries a snapshot token (stages, and the working tree entry: missing, a file with
//! its mode and object id, a link and its target, a folder). Keeping a side is refused unless the same reading gives
//! the same token, then again under Git's `index.lock`. Whatever stands at the path (edits made by hand included) is
//! moved, never copied or overwritten, into the backup folder of GM-80 before the side is checked out in its place by
//! `git checkout-index`, which refuses to write over anything; the index changes last, by renaming a checked copy.

use crate::conflict_blocks::{
    Backup, IndexLock, fault, object_id, snapshot_token, split_index, write_new,
};
use crate::{
    Collect, ConflictSide, ConflictStage, RepositoryStatus, check_git_path, execute_ok, git_in,
    git_path_os_string, has_conflict_stages, index_stages, repository_status, reveal::Revealed,
    stdout_text,
};
use std::{
    collections::BTreeMap,
    ffi::OsString,
    fs, io,
    path::{Path, PathBuf},
    process::Stdio,
};

const STALE: &str = "The conflict changed since it was shown (file or index entries). Nothing was changed; reload \
                     the conflict";

/// What stands at the conflict's path in the working tree.
#[derive(Debug, PartialEq)]
enum Entry {
    Missing,
    /// A regular file: executable (Unix only), size, object id of its exact bytes.
    File {
        executable: bool,
        size: u64,
        object: String,
    },
    /// A symbolic link (or a junction) and its target.
    Link(Vec<u8>),
    Folder,
    /// A link or a file on the way to the path, or a special file: never touched.
    Blocked,
}

impl Entry {
    fn token(&self) -> String {
        match self {
            Entry::Missing => "missing".to_owned(),
            Entry::File {
                executable,
                size,
                object,
            } => format!("file {} {size} {object}", file_mode(*executable)),
            Entry::Link(target) => format!("symlink {}", hex(target)),
            Entry::Folder => "folder".to_owned(),
            Entry::Blocked => "blocked".to_owned(),
        }
    }
}

fn file_mode(executable: bool) -> &'static str {
    if executable { "100755" } else { "100644" }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn side_name(side: ConflictSide) -> &'static str {
    match side {
        ConflictSide::Current => "current",
        ConflictSide::Incoming => "incoming",
    }
}

struct Snapshot {
    token: String,
    stages: BTreeMap<u8, ConflictStage>,
    /// The entry's path, when something stands there.
    file: Option<PathBuf>,
    entry: Entry,
}

/// The token of a conflicting file, given with its diff; reads only.
pub(crate) fn token(root: &Path, path_bytes: &[u8]) -> Result<String, String> {
    Ok(read(root, path_bytes)?.token)
}

fn read(root: &Path, path_bytes: &[u8]) -> Result<Snapshot, String> {
    check_git_path(path_bytes)?;
    let stages = index_stages(root, path_bytes, None)?;
    if !has_conflict_stages(&stages) {
        return Err("The selected file is no longer in conflict".to_owned());
    }
    // Real folders only on the way, as GM-78 and GM-80 walk it.
    let (_, item) = crate::reveal::resolve(root, path_bytes, |path| fs::symlink_metadata(path))?;
    let (file, entry) = match item {
        Ok(file) => {
            let entry = entry(root, &file)?;
            (Some(file), entry)
        }
        Err(Revealed::Missing) => (None, Entry::Missing),
        Err(_) => (None, Entry::Blocked),
    };
    let token = snapshot_token("gm81-v1", root, path_bytes, &stages, &entry.token(), &[]);
    Ok(Snapshot {
        token,
        stages,
        file,
        entry,
    })
}

fn entry(root: &Path, file: &Path) -> Result<Entry, String> {
    let metadata = match fs::symlink_metadata(file) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Entry::Missing),
        Err(error) => return Err(format!("Could not read the file: {}", error.kind())),
    };
    if metadata.is_symlink() {
        let target = fs::read_link(file)
            .map_err(|error| format!("Could not read the link: {}", error.kind()))?;
        #[cfg(unix)]
        let target = std::os::unix::ffi::OsStrExt::as_bytes(target.as_os_str()).to_vec();
        #[cfg(not(unix))]
        let target = target.to_string_lossy().into_owned().into_bytes();
        return Ok(Entry::Link(target));
    }
    if metadata.is_dir() {
        return Ok(Entry::Folder);
    }
    if !metadata.is_file() {
        return Ok(Entry::Blocked);
    }
    #[cfg(unix)]
    let executable = std::os::unix::fs::MetadataExt::mode(&metadata) & 0o111 != 0;
    #[cfg(not(unix))]
    let executable = false;
    // Read by Git from the file, whatever its size: nothing is held in memory.
    let mut command = git_in(root, &["hash-object", "--no-filters", "--"]);
    command.arg(file);
    Ok(Entry::File {
        executable,
        size: metadata.len(),
        object: stdout_text(&execute_ok(command, Collect::default())?),
    })
}

/// Keeps one side: its entry becomes the path's only (stage 0) index entry and is checked out in the working tree, or
/// the path is removed from both when that side deleted it. Refused, with nothing changed, unless the conflict reads
/// exactly as it did for `token`. A submodule's folder is never touched (only its index entry changes).
pub(crate) fn keep_side(
    root: &Path,
    path_bytes: &[u8],
    side: ConflictSide,
    token: &str,
) -> Result<RepositoryStatus, String> {
    let snapshot = read(root, path_bytes)?;
    if snapshot.token != token {
        return Err(STALE.to_owned());
    }
    let name = side_name(side);
    let target = snapshot.stages.get(match side {
        ConflictSide::Current => &2,
        ConflictSide::Incoming => &3,
    });
    let target_mode = target.map(|stage| stage.mode.as_slice());
    let gitlink = snapshot
        .stages
        .values()
        .any(|stage| stage.mode == b"160000");
    let refuse = |reason: &str| Err(format!("{reason}. Nothing was changed"));
    // Whether the entry at the path is moved to the backup folder.
    let replaces = match (&snapshot.entry, target_mode) {
        (Entry::Blocked, _) => {
            return refuse(
                "A link, a file or a special file stands on the way to this path; GitMiro does not resolve it",
            );
        }
        (_, Some(mode)) if !matches!(mode, b"100644" | b"100755" | b"120000" | b"160000") => {
            return refuse("GitMiro does not resolve this kind of index entry");
        }
        (Entry::Missing, _) => false,
        // A submodule's folder stays as it is: only its index entry changes.
        (Entry::Folder, _) if gitlink => false,
        (_, Some(b"160000")) => {
            return refuse(
                "A file stands where the submodule's folder should be; GitMiro does not replace it",
            );
        }
        (Entry::Folder, _) => {
            return refuse(
                "A folder stands at this path; GitMiro never replaces or deletes a folder. Move it elsewhere, then \
                 try again",
            );
        }
        (Entry::File { .. } | Entry::Link(_), _) => true,
    };
    let checkout = target_mode.is_some_and(|mode| mode != b"160000");
    if split_index(root)? {
        return refuse(
            "This repository uses a split index (core.splitIndex), which GitMiro does not stage into",
        );
    }
    let mut lock = IndexLock::acquire(root)?;
    // No other Git can write the index while the lock is held: these are the stages the page showed.
    if index_stages(root, path_bytes, None)? != snapshot.stages {
        return Err(STALE.to_owned());
    }
    let target_id = target.map(|stage| String::from_utf8_lossy(&stage.object_id).into_owned());
    let staged = target_mode.zip(target_id.as_deref());
    let copy = lock
        .stage(root, path_bytes, staged)
        .map_err(|error| format!("{error}; nothing was changed"))?;
    let backup = match (&snapshot.file, replaces) {
        (Some(file), true) => {
            // What will stand at the path: the side as Git checks it out (a link's target is its blob), or nothing.
            let written = match staged {
                None => "-".to_owned(),
                Some((b"120000", id)) => id.to_owned(),
                Some((_, id)) => checkout_object_id(root, path_bytes, id)?,
            };
            Some((
                file.as_path(),
                move_aside(root, path_bytes, file, &snapshot.entry, &written, name)?,
            ))
        }
        _ => None,
    };
    let backed_up = |(original, _): &(PathBuf, PathBuf)| {
        format!(
            ". The previous content is backed up as {} (move it back to restore it)",
            original.display()
        )
    };
    if checkout && let Err(error) = checkout_index(root, path_bytes, &copy) {
        return Err(match &backup {
            Some((file, (original, description))) if put_back(original, file) => {
                let _ = fs::remove_file(description);
                format!(
                    "Could not write the {name} side ({error}); the file was put back. Nothing was changed"
                )
            }
            Some((_, backup)) => format!(
                "Could not write the {name} side ({error}); the conflict is still in the index{}",
                backed_up(backup)
            ),
            None => format!(
                "Could not write the {name} side ({error}); the conflict is still in the index"
            ),
        });
    }
    lock.commit().map_err(|error| {
        let note = backup.as_ref().map(|(_, backup)| backed_up(backup)).unwrap_or_default();
        if checkout || backup.is_some() {
            format!(
                "The working tree now holds the {name} side, but it was not staged: {error}. The conflict is still \
                 in the index{note}"
            )
        } else {
            format!("Could not stage the {name} side: {error}. Nothing was changed")
        }
    })?;
    repository_status(root)
}

/// Moves the entry at `file` into the backup folder as `<id>.orig` (a rename: the entry itself, whatever it holds,
/// never a copy), checks it is the entry the page saw, then publishes `<id>.txt`. Returns both paths. On any failure
/// the entry is put back and nothing is changed.
fn move_aside(
    root: &Path,
    path_bytes: &[u8],
    file: &Path,
    entry: &Entry,
    written: &str,
    side: &str,
) -> Result<(PathBuf, PathBuf), String> {
    let (kind, mode, size, object) = match entry {
        Entry::File {
            executable,
            size,
            object,
        } => ("file", file_mode(*executable), *size, object.clone()),
        Entry::Link(target) => (
            "symlink",
            "120000",
            target.len() as u64,
            object_id(root, target, false)?,
        ),
        _ => unreachable!("only files and links are moved"),
    };
    let backup = Backup::prepare(
        root,
        path_bytes,
        &format!(
            "kind {kind}\nmode {mode}\nsize {size}\nobject {object}\nwritten-object {written}\naction keep-{side}\n"
        ),
    )?;
    let original = backup.dir.join(format!("{}.orig", backup.id));
    let description = backup.dir.join(format!("{}.txt", backup.id));
    fs::rename(file, &original).map_err(|error| match error.raw_os_error() {
        #[cfg(windows)]
        Some(32 | 33) => {
            "Another program has the file open; nothing was changed. Close it and try again"
                .to_owned()
        }
        _ if error.kind() == io::ErrorKind::NotFound => STALE.to_owned(),
        _ => format!(
            "Could not move the file into the backup folder ({}); nothing was changed",
            error.kind()
        ),
    })?;
    let finish = || -> Result<(), String> {
        // Written between the check and the move: it is put back, never replaced.
        if self::entry(root, &original)? != *entry {
            return Err(STALE.to_owned());
        }
        let failed = |step: &str, error: io::Error| {
            format!(
                "Could not back up the file before resolving ({step}: {}); nothing was changed",
                error.kind()
            )
        };
        #[cfg(unix)]
        fs::File::open(&backup.dir)
            .and_then(|dir| dir.sync_all())
            .map_err(|error| failed("flushing the backup folder", error))?;
        write_new(
            &backup.dir,
            &format!("{}.txt", backup.id),
            backup.description.as_bytes(),
        )
        .map_err(|error| failed("writing the backup", error))?;
        if fs::read(&description).map_err(|error| failed("checking the backup", error))?
            != backup.description.as_bytes()
        {
            return Err("The backup does not read back as written; nothing was changed".to_owned());
        }
        Ok(())
    };
    if let Err(error) = finish() {
        if put_back(&original, file) {
            let _ = fs::remove_file(&description);
            return Err(error);
        }
        return Err(format!(
            "{error}. The entry could not be put back; it is in {}",
            original.display()
        ));
    }
    Ok((original, description))
}

/// Moves a backup back to `file`, unless something else stands there now.
// ponytail: checked then renamed, not atomic (std has no rename that refuses to replace); a file created at the path
// in between would be replaced.
fn put_back(original: &Path, file: &Path) -> bool {
    matches!(fs::symlink_metadata(file), Err(error) if error.kind() == io::ErrorKind::NotFound)
        && fs::rename(original, file).is_ok()
}

/// The object id of `blob` as `git checkout` writes it at this path (end-of-line conversion, filters), piped from
/// `cat-file --filters` into `hash-object`: no size limit, nothing held in memory.
fn checkout_object_id(root: &Path, path_bytes: &[u8], blob: &str) -> Result<String, String> {
    let mut path = OsString::from("--path=");
    path.push(git_path_os_string(path_bytes)?);
    let mut cat = git_in(root, &["cat-file", "--filters"]);
    cat.arg(path).arg(blob).stderr(Stdio::null());
    let mut cat = cat
        .spawn()
        .map_err(|error| format!("Could not start Git: {error}"))?;
    let mut hash = git_in(root, &["hash-object", "--no-filters", "--stdin"]);
    hash.stdin(cat.stdout.take().expect("piped by git_in"));
    let hashed = execute_ok(hash, Collect::default());
    let converted = cat.wait().is_ok_and(|status| status.success());
    let id = stdout_text(&hashed?);
    if !converted
        || !matches!(id.len(), 40 | 64)
        || !id.bytes().all(|byte| byte.is_ascii_hexdigit())
    {
        return Err(
            "Git could not convert the side for the working tree; nothing was changed".to_owned(),
        );
    }
    Ok(id)
}

/// Checks the path out of the index copy `index`. Without `-f`, Git refuses to write over anything that stands there.
fn checkout_index(root: &Path, path_bytes: &[u8], index: &Path) -> Result<(), String> {
    fault("checkout").map_err(|error| error.to_string())?;
    let mut command = git_in(root, &["checkout-index", "--"]);
    command
        .arg(git_path_os_string(path_bytes)?)
        .env("GIT_INDEX_FILE", index);
    execute_ok(command, Collect::default()).map(drop)
}

#[cfg(test)]
#[path = "conflict_side_tests.rs"]
mod tests;
