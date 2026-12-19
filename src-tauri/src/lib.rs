use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::OsString,
    fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    process::{Child, Command, Output, Stdio},
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};
use tauri::{Emitter, Manager};

mod branches;
mod conflict_blocks;
mod conflict_side;
mod fetch;
mod pull;
mod push;
mod push_transport;
mod remotes;
mod reveal;
mod settings;
mod tags;

const MAX_GIT_STDOUT_BYTES: usize = 512 * 1024;
const MAX_GIT_STDERR_BYTES: usize = 16 * 1024;
const COMMIT_PAGE_SIZE: usize = 500;
const MAX_GRAPH_LANES: usize = 4096;
/// Reference listings grow with the repository (about 100 bytes per ref), so they get a larger cap than diffs.
const MAX_HISTORY_REFS_BYTES: usize = 16 * 1024 * 1024;
/// How long to wait for Git's pipes to close after Git itself has exited.
const PIPE_DRAIN_GRACE: Duration = Duration::from_secs(3);
const GIT_TIMEOUT: Duration = Duration::from_secs(120);
/// Commits may run slow hooks or wait for a signing prompt.
const GIT_COMMIT_TIMEOUT: Duration = Duration::from_secs(600);
/// A clone has no overall time limit (a large repository over a slow link takes what it takes); the user can cancel
/// it. An HTTP transfer that receives nothing for this long is abandoned by Git itself (`http.lowSpeedTime`).
const GIT_CLONE_STALL_TIMEOUT: Duration = Duration::from_secs(10 * 60);

/// Git command that never creates a console window (the release build uses the GUI subsystem, so each spawn would otherwise allocate a console host).
fn git_command() -> Command {
    let mut command = Command::new("git");
    // Threat model: an opened repository may come from an untrusted source (unzipped copy, shared drive) whose
    // .git/config and hooks Git will honor. Hardened here and in the callers: core.fsmonitor (runs on status),
    // log.showSignature (runs gpg.program on log), diff.external and textconv (--no-ext-diff, --no-textconv),
    // prompts and inherited stdin, hangs (timeouts).
    // NOT hardened, as with the Git CLI itself: hooks (pre-commit and friends on commit, and post-index-change,
    // which runs whenever Git writes the index: status refreshing stat-dirty entries, add, rm, reset, checkout),
    // gpg programs on commit, and filter.<name>.clean/smudge commands (status, add, diff, checkout).
    // Opening a repository from an untrusted source therefore runs its configuration, even before any click.
    // Possible follow-ups: -c core.hooksPath=<nowhere> on every call but commit, and a "trust this repository"
    // prompt before the first status.
    command.args([
        "-c",
        "core.fsmonitor=false",
        "-c",
        "log.showSignature=false",
    ]);
    command.env("GIT_TERMINAL_PROMPT", "0");
    command.stdin(Stdio::null()); // callers that feed Git override this with a pipe
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut command, 0x0800_0000); // CREATE_NO_WINDOW
    command
}

#[derive(Clone, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
enum ReferenceKind {
    Local,
    Remote,
    Tag,
}

#[derive(Clone, Deserialize, Serialize)]
struct GitReference {
    id: String,
    name: String,
    kind: ReferenceKind,
}

#[derive(Clone, Deserialize, Serialize)]
struct HistoryRefs {
    tips: Vec<String>,
    references: Vec<GitReference>,
}

#[derive(Serialize)]
struct Commit {
    id: String,
    subject: String,
    author: String,
    date: String,
    parents: Vec<String>,
    lane: usize,
    passing_lanes: Vec<usize>,
    merging_lanes: Vec<usize>,
    forking_off_lanes: Vec<usize>,
    child_count: usize,
    references: Vec<GitReference>,
}

/// The lanes still reserved for a parent commit, carried from one history page to the next.
type GraphState = BTreeMap<usize, String>;

#[derive(Serialize)]
struct RepositorySummary {
    path: String,
    name: String,
    branch: String,
    history_head: Option<String>,
    history_refs: HistoryRefs,
    status: RepositoryStatus,
    commit: CommitMetadata,
    #[serde(flatten)]
    page: CommitPage,
}

#[derive(Clone, Default, Deserialize, Serialize)]
struct CommitIdentity {
    name: Option<String>,
    email: Option<String>,
}

#[derive(Serialize)]
struct CommitMetadata {
    draft: String,
    previous_message: Option<String>,
    local_identity: CommitIdentity,
    global_identity: CommitIdentity,
}

#[derive(Default, Serialize)]
struct RepositoryStatus {
    staged: Vec<StatusEntry>,
    unstaged: Vec<StatusEntry>,
    truncated: bool,
    /// A merge is waiting for its commit; it can be committed with an empty index.
    merging: bool,
}

#[derive(Clone, Copy, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
enum StatusGroup {
    Staged,
    Unstaged,
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
enum ConflictSide {
    Current,
    Incoming,
}

#[derive(Serialize)]
#[serde(rename_all = "lowercase")]
enum FileDiffKind {
    Text,
    Binary,
    Submodule,
    Conflict,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
enum ConflictVersionKind {
    Text,
    Binary,
    Submodule,
    Deleted,
    TooLarge,
}

#[derive(Serialize)]
struct ConflictVersion {
    kind: ConflictVersionKind,
    content: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct ConflictStage {
    mode: Vec<u8>,
    object_id: Vec<u8>,
}

#[derive(Serialize)]
struct FileDiff {
    kind: FileDiffKind,
    patch: Option<String>,
    current: Option<ConflictVersion>,
    incoming: Option<ConflictVersion>,
    /// The diff header up to the first `@@` (full blob ids and modes); `apply_diff_selection` refuses a selection made
    /// on another one. For a conflict, the token `resolve_conflict_file` checks (GM-81). `None` for binary diffs.
    snapshot: Option<String>,
    /// Only for `Text` diffs; empty when Git printed something the parser does not take (a type change).
    hunks: Vec<Hunk>,
}

#[derive(Debug, PartialEq, Serialize)]
struct Hunk {
    old_start: u32,
    new_start: u32,
    lines: Vec<DiffLine>,
}

#[derive(Debug, PartialEq, Serialize)]
struct DiffLine {
    kind: LineKind,
    /// The line without its prefix and its `\n`; a `\r` stays, as the blob holds it.
    text: String,
    /// Followed by `\ No newline at end of file`.
    no_newline: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
enum LineKind {
    Context,
    Added,
    Removed,
}

/// Lines picked in one hunk, by position in `Hunk.lines`; a whole hunk is all its added and removed lines.
#[derive(Deserialize)]
struct HunkSelection {
    hunk: u32,
    lines: Vec<u32>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
struct StatusEntry {
    path: String,
    path_bytes: Vec<u8>,
    kind: StatusKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
enum StatusKind {
    Added,
    Modified,
    Removed,
    Conflicting,
}

#[derive(Serialize)]
struct CommitPage {
    commits: Vec<Commit>,
    has_more_commits: bool,
    graph_state: GraphState,
}

fn read_capped(
    mut reader: impl Read,
    limit: usize,
    overflow: Option<Arc<AtomicBool>>,
) -> io::Result<(Vec<u8>, bool)> {
    let mut bytes = Vec::with_capacity(limit.min(8192));
    let mut truncated = false;
    let mut chunk = [0; 8192];
    loop {
        let read = reader.read(&mut chunk)?;
        if read == 0 {
            break;
        }
        let remaining = limit.saturating_sub(bytes.len());
        bytes.extend_from_slice(&chunk[..read.min(remaining)]);
        if read > remaining {
            truncated = true;
            if let Some(overflow) = &overflow {
                overflow.store(true, Ordering::Relaxed);
            }
        }
    }
    Ok((bytes, truncated))
}

/// How `collect_output` feeds and bounds a Git process. The default: no input, at most `MAX_GIT_STDOUT_BYTES` of
/// output (more is an error), `GIT_TIMEOUT`.
struct Collect<'a> {
    input: Option<&'a [u8]>,
    /// Keep the first `stdout_limit` bytes instead of failing.
    allow_truncated_stdout: bool,
    /// Stop Git as soon as its output passes `stdout_limit`.
    kill_on_truncated_stdout: bool,
    stdout_limit: usize,
    stop: Stop<'a>,
}

impl Default for Collect<'_> {
    fn default() -> Self {
        Self {
            input: None,
            allow_truncated_stdout: false,
            kill_on_truncated_stdout: false,
            stdout_limit: MAX_GIT_STDOUT_BYTES,
            stop: Stop::After(GIT_TIMEOUT),
        }
    }
}

/// Stops Git and the processes it started (a hook, a filter, a signing program, a clone's transport and index-pack):
/// `Child::kill` alone leaves them running. The kill is forced, so Git cannot clean up after itself: a timed-out write
/// command can leave `.git/index.lock` behind, and the next write then fails until that file is removed. Outside
/// Windows a clone runs in its own process group (`run_clone`), killed whole; for other commands no such group
/// exists, so only Git is killed (a group of their own would stop a terminal prompt with SIGTTIN under `tauri dev`).
fn kill_process_tree(child: &mut Child) {
    #[cfg(unix)]
    {
        // "--" first: procps-ng 4.0.4 (Ubuntu 24.04) reads "-1234" as "-1", which kills every process of the user.
        let _ = Command::new("kill")
            .args(["-9", "--", &format!("-{}", child.id())])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    #[cfg(windows)]
    {
        let system_root = std::env::var_os("SystemRoot").unwrap_or_else(|| "C:/Windows".into());
        let mut taskkill = Command::new(
            Path::new(&system_root)
                .join("System32")
                .join("taskkill.exe"),
        );
        taskkill
            .args(["/PID", &child.id().to_string(), "/T", "/F"])
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        std::os::windows::process::CommandExt::creation_flags(&mut taskkill, 0x0800_0000); // CREATE_NO_WINDOW
        let _ = taskkill.status();
    }
    let _ = child.kill();
}

/// When `collect_output` stops a Git that is still running.
enum Stop<'a> {
    After(Duration),
    /// No time limit: only when the flag is set (a clone the user cancels).
    WhenSet(&'a AtomicBool),
}

/// Reads Git's output and waits for it to exit; the `bool` is whether stdout was truncated.
fn collect_output(child: &mut Child, options: Collect) -> Result<(Output, bool), String> {
    let Collect {
        input,
        allow_truncated_stdout,
        kill_on_truncated_stdout,
        stdout_limit,
        stop,
    } = options;
    let stdout = child.stdout.take().expect("piped stdout");
    let stderr = child.stderr.take().expect("piped stderr");
    let stdout_overflow = Arc::new(AtomicBool::new(false));
    let stdout_reader_overflow = kill_on_truncated_stdout.then(|| Arc::clone(&stdout_overflow));
    // Results travel over channels so that waiting for them can be bounded (see below).
    let (stdout_tx, stdout_rx) = mpsc::channel();
    let (stderr_tx, stderr_rx) = mpsc::channel();
    thread::spawn(move || {
        let _ = stdout_tx.send(read_capped(stdout, stdout_limit, stdout_reader_overflow));
    });
    thread::spawn(move || {
        let _ = stderr_tx.send(read_capped(stderr, MAX_GIT_STDERR_BYTES, None));
    });
    // Written on its own thread: a hook can run for a long time before Git reads stdin, and Git can exit without
    // reading it (rejecting hook). Its own exit status and stderr then explain the failure, so write errors are ignored.
    if let Some(input) = input {
        let mut stdin = child.stdin.take().expect("piped stdin");
        let input = input.to_vec();
        thread::spawn(move || {
            let _ = stdin.write_all(&input);
        });
    }
    // Poll instead of blocking in wait() so a hung Git (credential or signing prompt, stuck hook) can be killed.
    let started = Instant::now();
    let mut delay = Duration::from_micros(250);
    let mut killed_on_overflow = false;
    let status = loop {
        if !killed_on_overflow && stdout_overflow.load(Ordering::Relaxed) {
            killed_on_overflow = true;
            kill_process_tree(child);
        }
        let stopped = match stop {
            Stop::After(timeout) if started.elapsed() >= timeout => Some(format!(
                "Git did not finish within {} seconds and was stopped",
                timeout.as_secs()
            )),
            Stop::WhenSet(flag) if flag.load(Ordering::Relaxed) => {
                Some("Clone cancelled".to_owned())
            }
            _ => None,
        };
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                if let Some(error) = stopped {
                    kill_process_tree(child);
                    let _ = child.wait();
                    // The readers and the writer are left to finish on their own: a process that escaped the kill
                    // may still hold the pipes.
                    return Err(error);
                }
                thread::sleep(delay);
                // Commands are noticed within 2 ms; one without a time limit (a clone) is polled 20 times a second
                // once it has run for a second.
                let cap = match stop {
                    Stop::WhenSet(_) if started.elapsed() >= Duration::from_secs(1) => {
                        Duration::from_millis(50)
                    }
                    _ => Duration::from_millis(2),
                };
                delay = (delay * 2).min(cap);
            }
            Err(error) => {
                kill_process_tree(child);
                let _ = child.wait();
                return Err(format!("Could not wait for Git: {error}"));
            }
        }
    };
    // Git has exited, but a process it started (a hook running `cmd &`) can keep the pipes open for as long as it
    // lives. Do not wait for it past a short grace: the exit status is what matters then.
    let drain_deadline = Instant::now() + PIPE_DRAIN_GRACE;
    let mut pipes_held_open = false;
    // Waits for a reader thread until the deadline; a pipe still open then reads as empty.
    let mut drain = |receiver: &mpsc::Receiver<io::Result<(Vec<u8>, bool)>>,
                     what: &str|
     -> Result<(Vec<u8>, bool), String> {
        match receiver.recv_timeout(drain_deadline.saturating_duration_since(Instant::now())) {
            Ok(result) => result.map_err(|error| format!("Could not read {what}: {error}")),
            Err(mpsc::RecvTimeoutError::Timeout) => {
                pipes_held_open = true;
                Ok((Vec::new(), false))
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => Err(format!("Could not read {what}")),
        }
    };
    let (stdout, stdout_truncated) = drain(&stdout_rx, "Git output")?;
    let (mut stderr, stderr_truncated) = drain(&stderr_rx, "Git error output")?;
    if pipes_held_open {
        stderr.extend_from_slice(
            b"
[Git output was cut: a process started by Git kept its pipes open]",
        );
    }

    if stdout_truncated && !allow_truncated_stdout {
        return Err(format!(
            "Git output exceeded the {} KiB limit",
            stdout_limit / 1024
        ));
    }
    if stderr_truncated {
        stderr.extend_from_slice(b"\n[Git error output truncated]");
    }
    Ok((
        Output {
            status,
            stdout,
            stderr,
        },
        stdout_truncated,
    ))
}

/// `git -C path args`, with its output piped.
fn git_in(path: &Path, args: &[&str]) -> Command {
    let mut command = git_command();
    command
        .arg("-C")
        .arg(path)
        .args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    command
}

fn execute(mut command: Command, options: Collect) -> Result<(Output, bool), String> {
    if options.input.is_some() {
        command.stdin(Stdio::piped());
    }
    let mut child = command.spawn().map_err(|error| {
        if error.kind() == io::ErrorKind::NotFound {
            "Git was not found: install Git and make sure it is on the PATH".to_owned()
        } else {
            format!("Could not start Git: {error}")
        }
    })?;
    collect_output(&mut child, options)
}

/// The output of a Git that succeeded; otherwise its error output is the error.
fn execute_ok(command: Command, options: Collect) -> Result<Output, String> {
    let (output, _) = execute(command, options)?;
    if output.status.success() {
        Ok(output)
    } else {
        Err(stderr_text(&output))
    }
}

fn git_output(path: &Path, args: &[&str]) -> Result<Output, String> {
    Ok(execute(git_in(path, args), Collect::default())?.0)
}

fn git_text(path: &Path, args: &[&str]) -> Result<String, String> {
    execute_ok(git_in(path, args), Collect::default()).map(|output| stdout_text(&output))
}

fn stdout_text(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout)
        .trim_end_matches(['\r', '\n'])
        .to_owned()
}

fn stderr_text(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).trim().to_owned()
}

/// Stdout of a Git that succeeded, `None` when it failed silently (`--quiet` on a missing ref), else its error.
fn optional_text(output: Output) -> Result<Option<String>, String> {
    if output.status.success() {
        Ok(Some(stdout_text(&output)))
    } else if output.stderr.is_empty() {
        Ok(None)
    } else {
        Err(stderr_text(&output))
    }
}

fn parse_commits(output: &str) -> Vec<Commit> {
    let fields: Vec<_> = output.split('\0').collect();
    fields
        .as_chunks::<5>()
        .0
        .iter()
        .filter(|fields| !fields[0].trim_matches(['\r', '\n']).is_empty())
        .map(|fields| Commit {
            id: fields[0].trim_matches(['\r', '\n']).to_owned(),
            parents: fields[1].split_whitespace().map(str::to_owned).collect(),
            subject: fields[2].trim_end().to_owned(),
            author: fields[3].trim_end().to_owned(),
            date: fields[4].trim_end_matches(['\r', '\n']).to_owned(),
            lane: 0,
            passing_lanes: Vec::new(),
            merging_lanes: Vec::new(),
            forking_off_lanes: Vec::new(),
            child_count: 0,
            references: Vec::new(),
        })
        .collect()
}

fn parse_status(output: &[u8], truncated: bool) -> Result<RepositoryStatus, String> {
    let output = if truncated {
        output
            .iter()
            .rposition(|byte| *byte == 0)
            .map_or(&[][..], |end| &output[..=end])
    } else {
        output
    };
    let mut status = RepositoryStatus {
        truncated,
        ..RepositoryStatus::default()
    };
    let mut records = output.split(|byte| *byte == 0);
    while let Some(record) = records.next().filter(|record| !record.is_empty()) {
        let record_type = record[0];
        if record_type == b'#' || record_type == b'!' {
            continue;
        }
        if record_type == b'?' {
            let path = record
                .strip_prefix(b"? ")
                .ok_or_else(|| "Malformed Git status record".to_owned())?;
            status.unstaged.push(status_entry(path, StatusKind::Added));
            continue;
        }

        let field_count = match record_type {
            b'1' => 9,
            b'2' => 10,
            b'u' => 11,
            _ => return Err("Unsupported Git status record".to_owned()),
        };
        let fields = record
            .splitn(field_count, |byte| *byte == b' ')
            .collect::<Vec<_>>();
        if fields.len() != field_count
            || fields[1].len() != 2
            || fields.last().is_none_or(|p| p.is_empty())
        {
            return Err("Malformed Git status record".to_owned());
        }
        let original_path = if record_type == b'2' {
            match records.next().filter(|path| !path.is_empty()) {
                Some(path) => Some(path),
                None if truncated => break,
                None => return Err("Malformed Git rename record".to_owned()),
            }
        } else {
            None
        };

        let pair = fields[1];
        if record_type == b'u' || pair.contains(&b'U') {
            status.unstaged.push(status_entry(
                fields[field_count - 1],
                StatusKind::Conflicting,
            ));
            continue;
        }
        add_status_entry(
            &mut status.staged,
            pair[0],
            fields[field_count - 1],
            original_path,
        )?;
        add_status_entry(
            &mut status.unstaged,
            pair[1],
            fields[field_count - 1],
            original_path,
        )?;
    }
    for entries in [&mut status.staged, &mut status.unstaged] {
        entries.sort_by(|left, right| left.path_bytes.cmp(&right.path_bytes));
    }
    Ok(status)
}

fn add_status_entry(
    entries: &mut Vec<StatusEntry>,
    code: u8,
    path: &[u8],
    original_path: Option<&[u8]>,
) -> Result<(), String> {
    if code == b'.' {
        return Ok(());
    }
    if code == b'R' {
        let original_path =
            original_path.ok_or_else(|| "Malformed Git rename record".to_owned())?;
        entries.push(status_entry(path, StatusKind::Added));
        entries.push(status_entry(original_path, StatusKind::Removed));
    } else {
        let kind = match code {
            b'A' | b'C' | b'?' => StatusKind::Added,
            b'D' => StatusKind::Removed,
            _ => StatusKind::Modified,
        };
        entries.push(status_entry(path, kind));
    }
    Ok(())
}

fn status_entry(path: &[u8], kind: StatusKind) -> StatusEntry {
    StatusEntry {
        path: display_git_path(path),
        path_bytes: path.to_vec(),
        kind,
    }
}

fn display_git_path(path: &[u8]) -> String {
    use std::fmt::Write as _;

    let mut result = String::new();
    let mut remaining = path;
    while let Err(error) = std::str::from_utf8(remaining) {
        let valid = error.valid_up_to();
        append_display_text(
            &mut result,
            std::str::from_utf8(&remaining[..valid]).unwrap(),
        );
        let invalid = error
            .error_len()
            .unwrap_or_else(|| remaining.len().saturating_sub(valid));
        for byte in &remaining[valid..valid + invalid] {
            write!(result, "\\x{byte:02X}").unwrap();
        }
        remaining = &remaining[valid + invalid..];
    }
    append_display_text(&mut result, std::str::from_utf8(remaining).unwrap());
    result
}

fn append_display_text(output: &mut String, text: &str) {
    use std::fmt::Write as _;

    for character in text.chars() {
        match character {
            '\\' => output.push_str("\\\\"),
            '\n' => output.push_str("\\n"),
            '\r' => output.push_str("\\r"),
            '\t' => output.push_str("\\t"),
            character if character.is_control() => {
                write!(output, "\\u{{{:X}}}", character as u32).unwrap();
            }
            character => output.push(character),
        }
    }
}

fn repository_status(path: &Path) -> Result<RepositoryStatus, String> {
    let (output, truncated) = execute(
        git_in(
            path,
            &["status", "--porcelain=v2", "-z", "--untracked-files=all"],
        ),
        Collect {
            allow_truncated_stdout: true,
            ..Collect::default()
        },
    )?;
    if !output.status.success() {
        return Err(stderr_text(&output));
    }
    let mut status = parse_status(&output.stdout, truncated)?;
    status.merging = merge_in_progress(path)?;
    Ok(status)
}

fn merge_in_progress(path: &Path) -> Result<bool, String> {
    // Plain repositories keep MERGE_HEAD in `.git`; skip a Git spawn on the hot status path.
    let dot_git = path.join(".git");
    if dot_git.is_dir() {
        return Ok(dot_git.join("MERGE_HEAD").exists());
    }
    Ok(git_path(path, "MERGE_HEAD")?.exists())
}

/// Refuses a path the page could not have taken from a status entry.
fn check_git_path(path_bytes: &[u8]) -> Result<(), String> {
    if path_bytes.is_empty() || path_bytes.len() > MAX_GIT_STDOUT_BYTES || path_bytes.contains(&0) {
        return Err("Invalid Git path".to_owned());
    }
    Ok(())
}

fn git_path_os_string(path_bytes: &[u8]) -> Result<OsString, String> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStringExt;
        Ok(OsString::from_vec(path_bytes.to_vec()))
    }
    #[cfg(windows)]
    {
        Ok(OsString::from(
            String::from_utf8(path_bytes.to_vec())
                .map_err(|_| "Git path cannot be represented on Windows".to_owned())?,
        ))
    }
}

fn is_gitlink(path: &Path, path_bytes: &[u8]) -> Result<bool, String> {
    Ok(conflict_stages(path, path_bytes)?
        .values()
        .any(|stage| stage.mode == b"160000"))
}

/// The index entries of `path_bytes` by stage (only stage 0 when it is not in conflict).
fn conflict_stages(path: &Path, path_bytes: &[u8]) -> Result<BTreeMap<u8, ConflictStage>, String> {
    index_stages(path, path_bytes, None)
}

/// `conflict_stages` of the index file `index` (`GIT_INDEX_FILE`), or of the repository's index.
fn index_stages(
    path: &Path,
    path_bytes: &[u8],
    index: Option<&Path>,
) -> Result<BTreeMap<u8, ConflictStage>, String> {
    let mut command = git_in(
        path,
        &["--literal-pathspecs", "ls-files", "--stage", "-z", "--"],
    );
    command.arg(git_path_os_string(path_bytes)?);
    if let Some(index) = index {
        command.env("GIT_INDEX_FILE", index);
    }
    let index = execute_ok(command, Collect::default())?;
    let mut stages = BTreeMap::new();
    for record in index.stdout.split(|byte| *byte == 0) {
        let Some(separator) = record.iter().position(|byte| *byte == b'\t') else {
            continue;
        };
        if &record[separator + 1..] != path_bytes {
            continue;
        }
        let fields: Vec<_> = record[..separator]
            .split(|byte| *byte == b' ')
            .filter(|field| !field.is_empty())
            .collect();
        if fields.len() != 3 {
            return Err("Git returned an invalid conflict index entry".to_owned());
        }
        let stage = match fields[2] {
            b"0" => 0,
            b"1" => 1,
            b"2" => 2,
            b"3" => 3,
            _ => return Err("Git returned an invalid index stage".to_owned()),
        };
        if !matches!(fields[1].len(), 40 | 64) || !fields[1].iter().all(u8::is_ascii_hexdigit) {
            return Err("Git returned an invalid conflict object ID".to_owned());
        }
        if stages
            .insert(
                stage,
                ConflictStage {
                    mode: fields[0].to_vec(),
                    object_id: fields[1].to_vec(),
                },
            )
            .is_some()
        {
            return Err("Git returned duplicate conflict stages".to_owned());
        }
    }
    Ok(stages)
}

fn has_conflict_stages(stages: &BTreeMap<u8, ConflictStage>) -> bool {
    stages.keys().any(|stage| *stage > 0)
}

/// Tests: keeps a side on the conflict as it reads now (the page sends the token of the diff it showed).
#[cfg(test)]
fn resolve_conflict_side(
    path: &Path,
    path_bytes: &[u8],
    side: ConflictSide,
) -> Result<RepositoryStatus, String> {
    let token = conflict_side::token(path, path_bytes)?;
    conflict_side::keep_side(path, path_bytes, side, &token)
}

/// A blob's bytes, `None` when larger than `MAX_GIT_STDOUT_BYTES` (Git is stopped there).
fn read_blob(path: &Path, object_id: &[u8]) -> Result<Option<Vec<u8>>, String> {
    let object_id = std::str::from_utf8(object_id)
        .map_err(|_| "Git returned an invalid object ID".to_owned())?;
    let (output, truncated) = execute(
        git_in(path, &["cat-file", "blob", object_id]),
        Collect {
            allow_truncated_stdout: true,
            kill_on_truncated_stdout: true,
            ..Collect::default()
        },
    )?;
    if truncated {
        return Ok(None);
    }
    if !output.status.success() {
        return Err(stderr_text(&output));
    }
    Ok(Some(output.stdout))
}

fn conflict_versions(
    path: &Path,
    path_bytes: &[u8],
) -> Result<(ConflictVersion, ConflictVersion), String> {
    let stages = conflict_stages(path, path_bytes)?;
    if !has_conflict_stages(&stages) {
        return Err("The selected file is no longer in conflict".to_owned());
    }
    let empty = |kind| ConflictVersion {
        kind,
        content: None,
    };
    let version = |stage: Option<&ConflictStage>| -> Result<ConflictVersion, String> {
        let Some(stage) = stage else {
            return Ok(empty(ConflictVersionKind::Deleted));
        };
        let object_id = String::from_utf8(stage.object_id.clone())
            .map_err(|_| "Git returned an invalid conflict object ID".to_owned())?;
        if stage.mode == b"160000" {
            return Ok(ConflictVersion {
                kind: ConflictVersionKind::Submodule,
                content: Some(object_id),
            });
        }
        let Some(bytes) = read_blob(path, &stage.object_id)? else {
            return Ok(empty(ConflictVersionKind::TooLarge));
        };
        if bytes.contains(&0) {
            return Ok(empty(ConflictVersionKind::Binary));
        }
        Ok(ConflictVersion {
            kind: ConflictVersionKind::Text,
            content: Some(String::from_utf8_lossy(&bytes).into_owned()),
        })
    };
    Ok((version(stages.get(&2))?, version(stages.get(&3))?))
}

fn file_diff(path: &Path, path_bytes: &[u8], group: StatusGroup) -> Result<FileDiff, String> {
    check_git_path(path_bytes)?;
    let status = repository_status(path)?;
    let entries = match group {
        StatusGroup::Staged => &status.staged,
        StatusGroup::Unstaged => &status.unstaged,
    };
    let entry = entries
        .iter()
        .find(|entry| entry.path_bytes == path_bytes)
        .ok_or_else(|| "The file is no longer in this change list".to_owned())?;
    if entry.kind == StatusKind::Conflicting {
        let (current, incoming) = conflict_versions(path, path_bytes)?;
        return Ok(FileDiff {
            kind: FileDiffKind::Conflict,
            patch: None,
            current: Some(current),
            incoming: Some(incoming),
            // Without a token (the file cannot be read) the sides are still shown; Keep is disabled.
            snapshot: conflict_side::token(path, path_bytes).ok(),
            hunks: Vec::new(),
        });
    }
    // Untracked and intent-to-add files (`git add -N`, status `.A`) are both diffed as new files.
    let untracked = group == StatusGroup::Unstaged && entry.kind == StatusKind::Added;
    // Pinned so that the same blobs always give the same hunks, whatever the repository or user config: the page
    // displays this diff and `apply_selection` re-runs it, so line indices mean the same lines (GM-60 section 4).
    let mut args = vec![
        "-c",
        "diff.suppressBlankEmpty=false",
        // Raw non-UTF-8 path bytes in the header would make the diff look binary.
        "-c",
        "core.quotePath=true",
        "--literal-pathspecs",
        "diff",
    ];
    if untracked {
        args.push("--no-index");
    } else if group == StatusGroup::Staged {
        args.push("--cached");
    }
    args.extend([
        "--no-ext-diff",
        "--no-textconv",
        "--no-color",
        "--no-relative",
        "--no-renames",
        "--submodule=short",
        "--full-index",
        "--unified=3",
        "--inter-hunk-context=0",
        "--diff-algorithm=myers",
        "--indent-heuristic",
        "--src-prefix=a/",
        "--dst-prefix=b/",
        "--",
    ]);
    let mut command = git_in(path, &args);
    // `GIT_DIFF_OPTS=-u<n>` would override `--unified=3`.
    command.env_remove("GIT_DIFF_OPTS");
    if untracked {
        command.arg(if cfg!(windows) { "NUL" } else { "/dev/null" });
    }
    command.arg(git_path_os_string(path_bytes)?);
    let (output, _) = execute(
        command,
        Collect {
            kill_on_truncated_stdout: true,
            ..Collect::default()
        },
    )?;
    if !(output.status.success() || untracked && output.status.code() == Some(1)) {
        return Err(stderr_text(&output));
    }
    let is_binary = output.stdout.split(|byte| *byte == b'\n').any(|line| {
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        line.starts_with(b"Binary files ") && line.ends_with(b" differ")
    });
    let Some(patch) = String::from_utf8(output.stdout).ok().filter(|_| !is_binary) else {
        return Ok(FileDiff {
            kind: FileDiffKind::Binary,
            patch: None,
            current: None,
            incoming: None,
            snapshot: None,
            hunks: Vec::new(),
        });
    };
    let snapshot = diff_header(&patch).to_owned();
    // By mode, not by text: `--submodule=short` prints a gitlink as a `Subproject commit <id>` text line. The whole
    // patch is scanned, since a type change prints a second file header after the first one's hunks; hunk lines
    // start with ' ', '+' or '-', so they never look like a mode line. A symlink stays `Text` (its target is
    // readable) but gets no hunks: it can only be staged as a whole file. So does a file with a `filter` attribute
    // (Git LFS, clean/smudge), whose diff shows the cleaned form; checked only when there are hunks to withhold.
    let (kind, hunks) = if header_modes(&patch).any(|mode| mode == "160000") {
        (FileDiffKind::Submodule, Vec::new())
    } else if header_modes(&patch).any(|mode| mode == "120000") {
        (FileDiffKind::Text, Vec::new())
    } else {
        let hunks = parse_hunks(&patch).unwrap_or_default();
        // An attribute lookup that fails withholds the hunks too: the diff still shows, line actions are refused.
        let filtered = !hunks.is_empty() && has_filter_attribute(path, path_bytes).unwrap_or(true);
        (
            FileDiffKind::Text,
            if filtered { Vec::new() } else { hunks },
        )
    };
    Ok(FileDiff {
        kind,
        patch: Some(patch),
        current: None,
        incoming: None,
        snapshot: Some(snapshot),
        hunks,
    })
}

/// The part of a one-file diff before its first hunk.
fn diff_header(patch: &str) -> &str {
    patch
        .find("\n@@ ")
        .map_or(patch, |newline| &patch[..=newline])
}

/// Every file mode a diff header names (`old mode`, `new file mode`, `index <a>..<b> <mode>`...).
fn header_modes(header: &str) -> impl Iterator<Item = &str> {
    header.lines().filter_map(|line| {
        [
            "old mode ",
            "new mode ",
            "new file mode ",
            "deleted file mode ",
        ]
        .iter()
        .find_map(|prefix| line.strip_prefix(prefix))
        .or_else(|| line.strip_prefix("index ")?.split(' ').nth(1))
    })
}

/// The hunks of a one-file diff, or `None` when it is not exactly one file's hunks with matching line counts.
fn parse_hunks(patch: &str) -> Option<Vec<Hunk>> {
    let header = diff_header(patch);
    // A type change from an empty file: the deletion has no hunk, so the header holds both files' headers.
    if header
        .lines()
        .filter(|line| line.starts_with("diff --git "))
        .count()
        > 1
    {
        return None;
    }
    let body = &patch[header.len()..];
    let mut hunks: Vec<Hunk> = Vec::new();
    if body.is_empty() {
        return Some(hunks);
    }
    // Split on '\n' only: `str::lines` would drop the '\r' a CRLF blob keeps.
    let mut remaining = (0_u32, 0_u32);
    for line in body.strip_suffix('\n')?.split('\n') {
        if let Some(ranges) = line.strip_prefix("@@ ") {
            if remaining != (0, 0) {
                return None;
            }
            let (old, new) = ranges.split_once(" @@")?.0.split_once(' ')?;
            let range = |range: &str| -> Option<(u32, u32)> {
                match range.split_once(',') {
                    Some((start, count)) => Some((start.parse().ok()?, count.parse().ok()?)),
                    None => Some((range.parse().ok()?, 1)),
                }
            };
            let (old_start, old_count) = range(old.strip_prefix('-')?)?;
            let (new_start, new_count) = range(new.strip_prefix('+')?)?;
            remaining = (old_count, new_count);
            hunks.push(Hunk {
                old_start,
                new_start,
                lines: Vec::new(),
            });
            continue;
        }
        let hunk = hunks.last_mut()?;
        let kind = match line.as_bytes().first() {
            Some(b' ') => LineKind::Context,
            Some(b'+') => LineKind::Added,
            Some(b'-') => LineKind::Removed,
            Some(b'\\') => {
                hunk.lines.last_mut()?.no_newline = true;
                continue;
            }
            _ => return None,
        };
        if kind != LineKind::Added {
            remaining.0 = remaining.0.checked_sub(1)?;
        }
        if kind != LineKind::Removed {
            remaining.1 = remaining.1.checked_sub(1)?;
        }
        hunk.lines.push(DiffLine {
            kind,
            text: line[1..].to_owned(),
            no_newline: false,
        });
    }
    (remaining == (0, 0)).then_some(hunks)
}

/// The patch that `git apply --cached` (stage) or `git apply --cached -R` (unstage) applies for the selected lines
/// of `hunks`, the diff under `header` (GM-60 section 5, step 4). Selected lines stay changes; an unselected removed
/// line (stage) or added line (unstage) becomes context, the other unselected ones are dropped. Repeated indices
/// have no effect: the lines are walked in order.
fn selection_patch(
    header: &str,
    hunks: &[Hunk],
    selection: &[HunkSelection],
    unstage: bool,
) -> Result<String, String> {
    use std::fmt::Write as _;

    // Before the indices: a symlink or a deletion has no hunks to select, and the refusal must say why.
    if header_modes(header).any(|mode| mode == "160000" || mode == "120000") {
        return Err(
            "Submodules and symbolic links can only be staged or unstaged as a whole file"
                .to_owned(),
        );
    }
    if header
        .lines()
        .any(|line| line.starts_with("deleted file mode "))
    {
        return Err("A deleted file can only be staged or unstaged as a whole file".to_owned());
    }
    let invalid = || "Invalid selection".to_owned();
    let mut selected: BTreeMap<usize, BTreeSet<usize>> = BTreeMap::new();
    for choice in selection {
        let index = choice.hunk as usize;
        let hunk = hunks.get(index).ok_or_else(invalid)?;
        for line in &choice.lines {
            let line = *line as usize;
            if hunk
                .lines
                .get(line)
                .is_none_or(|line| line.kind == LineKind::Context)
            {
                return Err(invalid());
            }
            selected.entry(index).or_default().insert(line);
        }
    }
    if selected.is_empty() {
        return Err(invalid());
    }
    let new_file_mode = header
        .lines()
        .find_map(|line| line.strip_prefix("new file mode "));
    // Reverse-applying all of a creation patch leaves an empty blob in the index, not a removal.
    // A new file only has added lines, and every selected index is one of them.
    if unstage
        && new_file_mode.is_some()
        && selected.values().map(BTreeSet::len).sum::<usize>()
            == hunks.iter().map(|hunk| hunk.lines.len()).sum::<usize>()
    {
        return Err("Unstage the whole file to remove a new file from the index".to_owned());
    }

    // Git already quoted the names (`core.quotePath` is pinned) and ended one holding a space with a tab.
    let first_line = header.lines().next().ok_or_else(invalid)?;
    let new_name = header
        .lines()
        .find_map(|line| line.strip_prefix("+++ "))
        .ok_or_else(invalid)?;
    let mut patch = format!("{first_line}\n");
    match new_file_mode.filter(|_| !unstage) {
        Some(mode) => writeln!(patch, "new file mode {mode}\n--- /dev/null\n+++ {new_name}"),
        // The old name is the new one with the `a/` prefix (after the quote when Git quoted it).
        None => writeln!(
            patch,
            "--- {}\n+++ {new_name}",
            new_name.replacen("b/", "a/", 1)
        ),
    }
    .unwrap();
    // Line-count delta of the hunks emitted so far: the side Git does not match against moves by it.
    let mut delta = 0_i64;
    for (index, hunk) in hunks.iter().enumerate() {
        let Some(lines) = selected.get(&index) else {
            continue;
        };
        let mut body = String::new();
        let (mut old_count, mut new_count) = (0_u32, 0_u32);
        let (mut old_ended, mut new_ended) = (false, false);
        for (line_index, line) in hunk.lines.iter().enumerate() {
            let prefix = match (line.kind, lines.contains(&line_index), unstage) {
                (LineKind::Context, ..) => ' ',
                (LineKind::Added, true, _) => '+',
                (LineKind::Removed, true, _) => '-',
                (LineKind::Added, false, false) | (LineKind::Removed, false, true) => continue,
                (LineKind::Added, false, true) | (LineKind::Removed, false, false) => ' ',
            };
            let (old_side, new_side) = (prefix != '+', prefix != '-');
            // `git apply` would glue a line after one that has no newline (E6b).
            if old_side && old_ended || new_side && new_ended {
                return Err("Select the end-of-file change together".to_owned());
            }
            old_count += u32::from(old_side);
            new_count += u32::from(new_side);
            writeln!(body, "{prefix}{}", line.text).unwrap();
            if line.no_newline {
                old_ended |= old_side;
                new_ended |= new_side;
                body.push_str("\\ No newline at end of file\n");
            }
        }
        // A count of 0 puts the start on the line before the hunk. The index side keeps its lines, so its emitted
        // count is the original one.
        let position = |start: u32, count: u32| i64::from(start) + i64::from(count == 0);
        let start = |position: i64, count: u32| position - i64::from(count == 0);
        let (old_start, new_start) = if unstage {
            let new_position = position(hunk.new_start, new_count);
            (
                start(new_position - delta, old_count),
                i64::from(hunk.new_start),
            )
        } else {
            let old_position = position(hunk.old_start, old_count);
            (
                i64::from(hunk.old_start),
                start(old_position + delta, new_count),
            )
        };
        delta += i64::from(new_count) - i64::from(old_count);
        write!(
            patch,
            "@@ -{old_start},{old_count} +{new_start},{new_count} @@\n{body}"
        )
        .unwrap();
    }
    Ok(patch)
}

/// Whether a `filter` attribute (Git LFS, custom clean/smudge) applies to `path_bytes`: its diff shows the cleaned
/// form, not the file.
fn has_filter_attribute(path: &Path, path_bytes: &[u8]) -> Result<bool, String> {
    let input = [path_bytes, b"\0"].concat();
    let output = execute_ok(
        git_in(path, &["check-attr", "--stdin", "-z", "filter"]),
        Collect {
            input: Some(&input),
            ..Collect::default()
        },
    )?;
    let value = output
        .stdout
        .split(|byte| *byte == 0)
        .nth(2)
        .ok_or_else(|| "Git returned an invalid attribute".to_owned())?;
    Ok(!matches!(value, b"unspecified" | b"unset"))
}

/// Stages (`Unstaged` group) or unstages (`Staged` group) the selected lines of one file, as they were in the diff
/// whose header is `snapshot` (GM-60 section 5). Anything else than a plain text change is refused, never turned
/// into a whole-file action; the worktree is never written.
fn apply_selection(
    path: &Path,
    path_bytes: &[u8],
    group: StatusGroup,
    snapshot: &str,
    selection: &[HunkSelection],
) -> Result<RepositoryStatus, String> {
    let diff = file_diff(path, path_bytes, group)?;
    match diff.kind {
        FileDiffKind::Text => {}
        FileDiffKind::Conflict => return Err("Resolve the conflict first".to_owned()),
        FileDiffKind::Binary | FileDiffKind::Submodule => {
            return Err(
                "Binary files and submodules can only be staged or unstaged as a whole file"
                    .to_owned(),
            );
        }
    }
    if diff.snapshot.as_deref() != Some(snapshot) {
        return Err("The file changed since its diff was shown; review it again".to_owned());
    }
    // Before the patch: `file_diff` withholds a filtered file's hunks, so any index would read as invalid.
    if diff.hunks.is_empty() && has_filter_attribute(path, path_bytes)? {
        return Err(
            "Files with a filter attribute (such as Git LFS) can only be staged or unstaged as a whole file"
                .to_owned(),
        );
    }
    let unstage = group == StatusGroup::Staged;
    let patch = selection_patch(snapshot, &diff.hunks, selection, unstage)?;
    // A repository's `apply.whitespace=error` would reject the patch, and `fix` would rewrite the staged bytes.
    let mut args = vec![
        "-c",
        "apply.whitespace=nowarn",
        "-c",
        "apply.ignoreWhitespace=no",
        "apply",
        "--cached",
    ];
    if unstage {
        args.push("-R");
    }
    // ponytail: no compare-and-swap in the Git CLI; an external index writer between this check and the apply is
    // re-validated by `git apply` under index.lock (conflict: refused; elsewhere: applied at an offset, E8b).
    execute_ok(
        git_in(path, &args),
        Collect {
            input: Some(patch.as_bytes()),
            ..Collect::default()
        },
    )?;
    repository_status(path)
}

/// Runs `args` with `path_bytes` as a NUL-terminated pathspec on stdin, then returns the new status.
fn change_index(path: &Path, args: &[&str], path_bytes: &[u8]) -> Result<RepositoryStatus, String> {
    let mut pathspec = path_bytes.to_vec();
    pathspec.push(0);
    let mut args = args.to_vec();
    args.extend(["--pathspec-from-file=-", "--pathspec-file-nul"]);
    execute_ok(
        git_in(path, &args),
        Collect {
            input: Some(&pathspec),
            ..Collect::default()
        },
    )?;
    repository_status(path)
}

fn stage_status_path(path: &Path, path_bytes: &[u8]) -> Result<RepositoryStatus, String> {
    check_git_path(path_bytes)?;
    let status = repository_status(path)?;
    let Some(entry) = status
        .unstaged
        .iter()
        .find(|entry| entry.path_bytes == path_bytes)
    else {
        return Err("The file is no longer unstaged".to_owned());
    };
    let filesystem_path: PathBuf = path.join(git_path_os_string(path_bytes)?);
    // shortcut: Git CLI cannot atomically stage from a checked worktree path; use index plumbing if concurrent writers must be supported.
    match filesystem_path.symlink_metadata() {
        Ok(metadata) if metadata.file_type().is_dir() => {
            if !is_gitlink(path, path_bytes)? {
                return Err("The selected file is now a directory".to_owned());
            }
        }
        Ok(_) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(format!("Could not inspect selected file: {error}")),
    }
    let args: &[&str] = if entry.kind == StatusKind::Removed {
        &["--literal-pathspecs", "add", "--update"]
    } else {
        &["--literal-pathspecs", "add"]
    };
    change_index(path, args, path_bytes)
}

fn unstage_status_path(path: &Path, path_bytes: &[u8]) -> Result<RepositoryStatus, String> {
    check_git_path(path_bytes)?;
    let status = repository_status(path)?;
    let Some(entry) = status
        .staged
        .iter()
        .find(|entry| entry.path_bytes == path_bytes)
    else {
        return Err("The file is no longer staged".to_owned());
    };
    let args: &[&str] = if entry.kind == StatusKind::Added {
        &["--literal-pathspecs", "rm", "--cached", "-f"]
    } else {
        &["--literal-pathspecs", "reset"]
    };
    change_index(path, args, path_bytes)
}

fn next_available_lane(state: &GraphState, min: usize) -> usize {
    (min..).find(|lane| !state.contains_key(lane)).unwrap()
}

fn validate_graph_state(state: &GraphState) -> Result<(), String> {
    if state.len() > MAX_GRAPH_LANES
        || state
            .iter()
            .any(|(lane, hash)| *lane >= MAX_GRAPH_LANES || !is_object_id(hash))
    {
        return Err("Invalid commit graph cursor".to_owned());
    }
    Ok(())
}

fn layout_commits(commits: &mut [Commit], state: &mut GraphState) {
    for commit in commits {
        // The lanes the commit's children reserved for it, released now that it is placed.
        let reserved_lanes = state
            .iter()
            .filter_map(|(lane, reserved)| (*reserved == commit.id).then_some(*lane))
            .collect::<Vec<_>>();
        for lane in &reserved_lanes {
            state.remove(lane);
        }
        let child_count = reserved_lanes.len();
        let lane = reserved_lanes
            .first()
            .copied()
            .unwrap_or_else(|| next_available_lane(state, 0));
        let passing_lanes = state.keys().copied().collect::<Vec<_>>();
        let mut merging_lanes = Vec::new();

        if let Some(first_parent) = commit.parents.first() {
            state.insert(lane, first_parent.clone());
            for parent in commit.parents.iter().skip(1) {
                let existing = state
                    .iter()
                    .find_map(|(lane, reserved)| (reserved == parent).then_some(*lane));
                let merge_lane = existing.unwrap_or_else(|| {
                    let merge_lane = next_available_lane(state, lane);
                    state.insert(merge_lane, parent.clone());
                    merge_lane
                });
                merging_lanes.push(merge_lane);
            }
        }

        commit.lane = lane;
        commit.passing_lanes = passing_lanes;
        commit.merging_lanes = merging_lanes;
        commit.forking_off_lanes = reserved_lanes.into_iter().skip(1).collect();
        commit.child_count = child_count;
    }
}

fn current_branch(path: &Path) -> Result<String, String> {
    Ok(optional_text(git_output(
        path,
        &["symbolic-ref", "--quiet", "--short", "HEAD"],
    )?)?
    .unwrap_or_else(|| "Detached HEAD".to_owned()))
}

fn repository_root(path: &Path) -> Result<String, String> {
    if !path.is_dir() {
        return Err("Selected path is not a directory".to_owned());
    }
    let mut command = git_in(path, &["rev-parse", "--show-toplevel"]);
    command.env("LC_ALL", "C");
    let (output, _) = execute(command, Collect::default())?;
    if output.status.success() {
        return Ok(stdout_text(&output));
    }
    let error = stderr_text(&output);
    if error.contains("not a git repository") {
        return Err(
            "Failed to open repository, could not find a repository in the specified path"
                .to_owned(),
        );
    }
    Err(error)
}

// Transports a clone may use. `validate_clone_source` checks them before Git runs and `run_clone` enforces them
/// inside Git (`GIT_ALLOW_PROTOCOL`), which also covers redirects and remote helpers (`ext::` runs commands).
const CLONE_PROTOCOLS: [&str; 4] = ["https", "http", "ssh", "file"];

/// Whether ssh would read `part` (a URL user or host, which Git percent-decodes and strips of `[]`) as an option.
fn looks_like_option(part: &str) -> bool {
    let part = part.strip_prefix('[').unwrap_or(part);
    part.starts_with('-')
        || part
            .get(..3)
            .is_some_and(|start| start.eq_ignore_ascii_case("%2d"))
}

/// Clone sources: an absolute local folder, `CLONE_PROTOCOLS` URLs, and scp-like `[user@]host:path`. A user or host
/// starting with `-` is refused here too, whatever the Git version: ssh would read `user@host` as an option.
fn validate_clone_source(source: &str) -> Result<(), String> {
    const INVALID: &str =
        "Enter an HTTPS or SSH repository URL, or the absolute path of a local repository";
    // Git reads `<transport>::<address>` as a remote helper. An IPv6 literal (`[::1]`) only comes after `://`.
    let transport_end = source
        .find(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.')))
        .unwrap_or(source.len());
    if source.is_empty()
        || source.starts_with('-')
        || source[transport_end..].starts_with("::")
        || source.chars().any(char::is_control)
    {
        return Err(INVALID.to_owned());
    }
    if let Some((scheme, rest)) = source.split_once("://") {
        let authority = rest.split('/').next().unwrap_or_default();
        let (user_info, host) = authority.rsplit_once('@').unwrap_or(("", authority));
        let scheme = scheme.to_ascii_lowercase();
        if !CLONE_PROTOCOLS.contains(&scheme.as_str())
            || (host.is_empty() && scheme != "file")
            || looks_like_option(host)
            || looks_like_option(user_info)
        {
            return Err(INVALID.to_owned());
        }
        // Git would store the password in the clone's .git/config and could repeat it in its messages.
        if user_info.contains(':') {
            return Err(
                "Remove the password or token from the URL: Git asks your credential manager for it"
                    .to_owned(),
            );
        }
        return Ok(());
    }
    let local = Path::new(source);
    if local.is_absolute() {
        return if local.is_dir() {
            Ok(())
        } else {
            Err("The local repository folder does not exist".to_owned())
        };
    }
    // scp-like syntax. A one-letter host is a Windows drive (`C:repo`), a relative path Git would resolve against
    // the app's working directory.
    let Some((host, path)) = source.split_once(':') else {
        return Err(INVALID.to_owned());
    };
    let name = host.rsplit_once('@').map_or(host, |(_, name)| name);
    if !path.is_empty() && !host.contains(['/', '\\']) && name.len() > 1 && !looks_like_option(name)
    {
        Ok(())
    } else {
        Err(INVALID.to_owned())
    }
}

/// Creates the destination, a new folder inside an existing one. Creating it, rather than checking that it is
/// absent, reserves it atomically: two clones cannot share it, and a failed clone removes only a folder it is known
/// to have created, never one that was already there.
fn create_clone_destination(destination: &Path) -> Result<(), String> {
    if !destination.is_absolute() || destination.file_name().is_none() {
        return Err("Choose an absolute destination folder".to_owned());
    }
    fs::create_dir(destination).map_err(|error| match error.kind() {
        io::ErrorKind::AlreadyExists => {
            "The destination already exists; choose a new folder name".to_owned()
        }
        io::ErrorKind::NotFound => "The destination's parent folder does not exist".to_owned(),
        _ => format!("Could not create the destination: {error}"),
    })
}

/// Hides the user-info part (user name, password or token) of every URL in a Git message.
fn redact_url_credentials(text: &str) -> String {
    let mut redacted = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(index) = rest.find("://") {
        let (before, after) = rest.split_at(index + 3);
        redacted.push_str(before);
        let authority_end = after
            .find(|c: char| matches!(c, '/' | '\'' | '"') || c.is_whitespace())
            .unwrap_or(after.len());
        rest = match after[..authority_end].rfind('@') {
            Some(at) => {
                redacted.push_str("***");
                &after[at..]
            }
            None => after,
        };
    }
    redacted.push_str(rest);
    redacted
}

/// Git messages (LC_ALL=C) that mean the server or SSH refused the credentials, or that none could be obtained.
const CLONE_AUTH_ERRORS: [&str; 8] = [
    "Authentication failed",
    "could not read Username",
    "could not read Password",
    "terminal prompts disabled",
    "Permission denied (publickey",
    "Host key verification failed",
    "returned error: 401",
    "returned error: 403",
];

/// Clones `source` into the new folder `destination` with `command`, which is `git_command()` (tests add their own
/// `-c` settings to it). Git's credential helpers stay active: they are how the user signs in. Terminal prompts are
/// off (`git_command`), so a missing credential fails instead of hanging; an HTTP transfer that stalls for
/// `stall_timeout` fails, and setting `cancel` stops anything else.
fn clone_repository_to(
    command: Command,
    source: &str,
    destination: &Path,
    stall_timeout: Duration,
    cancel: &AtomicBool,
) -> Result<(), String> {
    validate_clone_source(source)?;
    create_clone_destination(destination)?;
    let Err(error) = run_clone(command, source, destination, stall_timeout, cancel) else {
        return Ok(());
    };
    // Git keeps a clone whose history arrived but whose checkout failed (a path Windows refuses, a failing
    // post-checkout hook), and removes the others; this is the only failure after which its HEAD still names a
    // commit. A cancelled clone is removed even then.
    if !cancel.load(Ordering::Relaxed) && has_head_commit(destination) {
        return Err(format!(
            "The repository was downloaded into {}, but Git could not check out its files; the folder was kept\n{error}",
            destination.display()
        ));
    }
    // Git empties the folder on the other failures but keeps it since it already existed, and a stopped Git cleans
    // nothing; the folder is this call's own.
    if !remove_partial_clone(destination) {
        return Err(format!(
            "{error}; remove the partial clone in {}",
            destination.display()
        ));
    }
    Err(error)
}

/// Removes `destination`, retrying for a second: on Windows the processes `kill_process_tree` stopped (index-pack
/// writing the pack) may still hold their files open for a moment.
fn remove_partial_clone(destination: &Path) -> bool {
    for _ in 0..10 {
        if fs::remove_dir_all(destination).is_ok() || !destination.exists() {
            return true;
        }
        thread::sleep(Duration::from_millis(100));
    }
    false
}

/// Whether `destination/.git` is a repository whose HEAD is a commit. The Git directory is named, never searched
/// for: a destination inside another repository must not find that one.
fn has_head_commit(destination: &Path) -> bool {
    let mut command = git_command();
    command
        .arg("--git-dir")
        .arg(destination.join(".git"))
        .args(["rev-parse", "--verify", "--quiet", "HEAD^{commit}"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    execute_ok(command, Collect::default()).is_ok()
}

fn run_clone(
    mut command: Command,
    source: &str,
    destination: &Path,
    stall_timeout: Duration,
    cancel: &AtomicBool,
) -> Result<(), String> {
    command
        .args(["clone", "--quiet", "--"])
        .arg(source)
        .arg(destination)
        .env("LC_ALL", "C")
        // Unlike `-c protocol.allow=never`, this also overrides a protocol.<name>.allow in the user's own config.
        .env("GIT_ALLOW_PROTOCOL", CLONE_PROTOCOLS.join(":"))
        .env("GIT_HTTP_LOW_SPEED_LIMIT", "1")
        .env(
            "GIT_HTTP_LOW_SPEED_TIME",
            stall_timeout.as_secs().to_string(),
        )
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    // Its own process group, so kill_process_tree also stops its transport and index-pack.
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut command, 0);
    // Clone output is not used: too much of it (a chatty global hook) must not fail a finished clone.
    let (output, _) = execute(
        command,
        Collect {
            allow_truncated_stdout: true,
            stop: Stop::WhenSet(cancel),
            ..Collect::default()
        },
    )?;
    if output.status.success() {
        return Ok(());
    }
    // Git prints the URL it contacted, after `insteadOf`, with its query string and fragment, where tokens travel.
    Err(remotes::redact_text(
        &network_error(&output, "clone"),
        &[source.to_owned()],
    ))
}

/// The error of a failed clone or fetch (`command`), URL user-info hidden, with access failures explained.
fn network_error(output: &Output, command: &str) -> String {
    let detail = redact_url_credentials(String::from_utf8_lossy(&output.stderr).trim());
    // GCM_INTERACTIVE=never or credential.interactive=false, often inherited from the terminal GitMiro was started
    // from: the user's setting is respected, but named. GCM's .NET stack trace (frames, inner exceptions) is dropped.
    if detail.contains("user interactivity has been disabled") {
        return format!(
            "Authentication failed: Git Credential Manager prompts are turned off by GCM_INTERACTIVE or credential.interactive; set it to auto (restart GitMiro if the variable came from the terminal that started it), then try again\n{}",
            detail
                .lines()
                .filter(|line| {
                    let line = line.trim_start();
                    !line.starts_with("at ") && !line.starts_with("---")
                })
                .collect::<Vec<_>>()
                .join("\n")
        );
    }
    if CLONE_AUTH_ERRORS.iter().any(|error| detail.contains(error)) {
        return format!(
            "Authentication failed: set up access with your Git credential manager or SSH key, then try again\n{detail}"
        );
    }
    if detail.is_empty() {
        format!("Git {command} failed with {}", output.status)
    } else {
        detail
    }
}

fn git_path(path: &Path, name: &str) -> Result<PathBuf, String> {
    let output = git_text(
        path,
        &["rev-parse", "--path-format=absolute", "--git-path", name],
    )?;
    Ok(PathBuf::from(output))
}

/// Where the commit message draft lives: MERGE_MSG while a merge waits for its commit.
fn commit_message_path(path: &Path) -> Result<PathBuf, String> {
    git_path(
        path,
        if merge_in_progress(path)? {
            "MERGE_MSG"
        } else {
            "COMMIT_EDITMSG"
        },
    )
}

fn config_value(path: &Path, scope: &str, key: &str) -> Option<String> {
    // --includes: a scope flag turns include.path off by default, but identities are often kept in included files.
    let output = git_output(path, &["config", scope, "--includes", "--get", key]).ok()?;
    output.status.success().then(|| {
        String::from_utf8_lossy(&output.stdout)
            .trim_end()
            .to_owned()
    })
}

fn read_identity(path: &Path, scope: &str) -> CommitIdentity {
    CommitIdentity {
        name: config_value(path, scope, "user.name"),
        email: config_value(path, scope, "user.email"),
    }
}

fn commit_message_metadata(path: &Path) -> Result<CommitMetadata, String> {
    let merging = merge_in_progress(path)?;
    // Lossy: a message written by another tool in a legacy encoding must not block opening the repository.
    let draft = match fs::read(commit_message_path(path)?) {
        Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
        Err(error) if error.kind() == io::ErrorKind::NotFound => String::new(),
        Err(error) => return Err(format!("Could not read commit message: {error}")),
    };
    let without_comments = |message: &str| {
        message
            .lines()
            .filter(|line| !line.starts_with('#'))
            .collect::<Vec<_>>()
            .join("\n")
            .trim()
            .to_owned()
    };
    let previous_message = history_head(path)?
        .map(|_| git_text(path, &["log", "-1", "--format=%B"]))
        .transpose()?;
    let draft = if merging {
        without_comments(&draft)
    } else if previous_message.as_deref().is_some_and(|previous| {
        // Git rewrites COMMIT_EDITMSG on every commit, including the ones made in a terminal;
        // a draft equal to the last commit message is that leftover, not unsent work.
        draft.trim() == previous.trim() || without_comments(&draft) == previous.trim()
    }) {
        String::new()
    } else {
        draft
    };
    Ok(CommitMetadata {
        draft,
        previous_message,
        local_identity: read_identity(path, "--local"),
        global_identity: read_identity(path, "--global"),
    })
}

fn write_commit_message(path: &Path, message: &str) -> Result<(), String> {
    let message_path = commit_message_path(path)?;
    if message.is_empty() {
        match fs::remove_file(message_path) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(format!("Could not clear commit message: {error}")),
        }
    } else {
        fs::write(message_path, message)
            .map_err(|error| format!("Could not save commit message: {error}"))
    }
}

fn commit_changes(
    path: &Path,
    message: &str,
    amend: bool,
    identity: Option<CommitIdentity>,
    persist_identity: bool,
) -> Result<RepositorySummary, String> {
    if message.is_empty() {
        return Err("Commit message cannot be empty".to_owned());
    }
    let status = repository_status(path)?;
    // A merge whose result equals HEAD leaves nothing staged but still has to be concluded.
    if !amend && status.staged.is_empty() && !status.merging {
        return Err("Stage changes before committing".to_owned());
    }
    if amend && history_head(path)?.is_none() {
        return Err("There is no commit to amend".to_owned());
    }

    let CommitMetadata {
        local_identity: local,
        global_identity: global,
        ..
    } = commit_message_metadata(path)?;
    let override_identity = identity.is_some();
    let identity = identity.unwrap_or(CommitIdentity {
        name: local.name.or(global.name),
        email: local.email.or(global.email),
    });
    let non_empty = |value: &Option<String>| value.clone().filter(|value| !value.is_empty());
    let (Some(name), Some(email)) = (non_empty(&identity.name), non_empty(&identity.email)) else {
        return Err("Git author name and email are required".to_owned());
    };
    if persist_identity {
        for (key, value) in [("user.name", &name), ("user.email", &email)] {
            execute_ok(
                git_in(path, &["config", "--global", "--replace-all", key, value]),
                Collect::default(),
            )?;
        }
    }

    let user_name = format!("user.name={name}");
    let user_email = format!("user.email={email}");
    let author = format!("--author={name} <{email}>");
    let mut args = vec!["-c", &user_name, "-c", &user_email, "commit"];
    if amend {
        args.extend(["--amend", "--allow-empty"]);
        if override_identity {
            args.push(&author);
        }
    } else if status.merging {
        args.push("--allow-empty");
    }
    args.extend(["--file", "-"]);
    let (output, _) = execute(
        git_in(path, &args),
        Collect {
            input: Some(message.as_bytes()),
            stop: Stop::After(GIT_COMMIT_TIMEOUT),
            ..Collect::default()
        },
    )?;
    if !output.status.success() {
        let stdout = String::from_utf8_lossy(&output.stdout).trim().to_owned();
        let error = stderr_text(&output);
        return Err(if stdout.is_empty() && error.is_empty() {
            format!("Git commit failed with {}", output.status)
        } else {
            [stdout, error]
                .into_iter()
                .filter(|message| !message.is_empty())
                .collect::<Vec<_>>()
                .join("\n")
        });
    }
    write_commit_message(path, "")?;

    repository_summary(path)
}

fn history_head(path: &Path) -> Result<Option<String>, String> {
    optional_text(git_output(
        path,
        &["rev-parse", "--verify", "--quiet", "HEAD^{commit}"],
    )?)
}

fn history_refs(path: &Path, head: Option<&str>) -> Result<HistoryRefs, String> {
    let refs = stdout_text(&execute_ok(
        git_in(
            path,
            &[
                "for-each-ref",
                "--format=%(*objectname)%00%(*objecttype)%00%(objectname)%00%(objecttype)%00%(refname)",
                "refs/heads",
                "refs/remotes",
                "refs/tags",
            ],
        ),
        Collect {
            stdout_limit: MAX_HISTORY_REFS_BYTES,
            ..Collect::default()
        },
    )?);
    let mut tips = BTreeSet::new();
    let mut references = Vec::new();
    if let Some(head) = head {
        tips.insert(head.to_owned());
    }
    for record in refs.lines() {
        let fields = record.split('\0').collect::<Vec<_>>();
        if fields.len() != 5 {
            continue;
        }
        let tip = if fields[1] == "commit" {
            fields[0]
        } else if fields[3] == "commit" {
            fields[2]
        } else {
            continue;
        };
        if is_object_id(tip) {
            tips.insert(tip.to_owned());
            let refname = fields[4];
            let (kind, name) = if let Some(name) = refname.strip_prefix("refs/heads/") {
                (ReferenceKind::Local, name)
            } else if let Some(name) = refname.strip_prefix("refs/remotes/") {
                (ReferenceKind::Remote, name)
            } else if let Some(name) = refname.strip_prefix("refs/tags/") {
                (ReferenceKind::Tag, name)
            } else {
                continue;
            };
            references.push(GitReference {
                id: tip.to_owned(),
                name: name.to_owned(),
                kind,
            });
        }
    }
    references.sort_by(|left, right| left.name.cmp(&right.name));
    Ok(HistoryRefs {
        tips: tips.into_iter().collect(),
        references,
    })
}

fn is_object_id(value: &str) -> bool {
    matches!(value.len(), 40 | 64) && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn commit_page(
    path: &Path,
    history_refs: &HistoryRefs,
    skip: usize,
    graph_state: GraphState,
) -> Result<CommitPage, String> {
    if history_refs.tips.is_empty() {
        return Ok(page_commits(Vec::new(), graph_state));
    }
    let known_tips: BTreeSet<&str> = history_refs.tips.iter().map(String::as_str).collect();
    if history_refs.tips.iter().any(|tip| !is_object_id(tip))
        || history_refs.references.iter().any(|reference| {
            !is_object_id(&reference.id)
                || reference.name.is_empty()
                || reference.name.len() > 1024
                || reference.name.chars().any(char::is_control)
                || !known_tips.contains(reference.id.as_str())
        })
    {
        return Err("Invalid history commit ID".to_owned());
    }

    let skip_arg = format!("--skip={skip}");
    let limit_arg = format!("--max-count={}", COMMIT_PAGE_SIZE + 1);
    let revisions = history_refs.tips.join("\n");
    if revisions.len() > MAX_HISTORY_REFS_BYTES {
        return Err("Too many history references".to_owned());
    }
    let mut revisions = revisions.into_bytes();
    revisions.push(b'\n');
    let args = [
        "log",
        "--stdin",
        "--date-order",
        // A repository can set log.showSignature and gpg.program; never run a program while listing history.
        "--no-show-signature",
        skip_arg.as_str(),
        limit_arg.as_str(),
        "--format=%H%x00%P%x00%<(256,trunc)%s%x00%<(256,trunc)%an%x00%aI%x00",
    ];
    let output = execute_ok(
        git_in(path, &args),
        Collect {
            input: Some(&revisions),
            ..Collect::default()
        },
    )?;
    let mut commits = parse_commits(&stdout_text(&output));
    for commit in &mut commits {
        commit.references = history_refs
            .references
            .iter()
            .filter(|reference| reference.id == commit.id)
            .cloned()
            .collect();
    }
    Ok(page_commits(commits, graph_state))
}

fn repository_summary(path: &Path) -> Result<RepositorySummary, String> {
    let root_path = repository_root(path)?;
    let root = Path::new(&root_path);
    let history_head = history_head(root)?;
    let history_refs = history_refs(root, history_head.as_deref())?;
    Ok(RepositorySummary {
        page: commit_page(root, &history_refs, 0, GraphState::default())?,
        path: root.display().to_string(),
        name: root
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("Repository")
            .to_owned(),
        branch: current_branch(root)?,
        history_head,
        history_refs,
        status: repository_status(root)?,
        commit: commit_message_metadata(root)?,
    })
}

fn page_commits(mut commits: Vec<Commit>, mut graph_state: GraphState) -> CommitPage {
    let has_more_commits = commits.len() > COMMIT_PAGE_SIZE;
    commits.truncate(COMMIT_PAGE_SIZE);
    layout_commits(&mut commits, &mut graph_state);
    CommitPage {
        commits,
        has_more_commits,
        graph_state,
    }
}

/// What the backend remembers between IPC calls. Every command except `open_repository` and `clone_repository`
/// only acts on the repository last opened through it, so a stale or mismatched call (an old tab state, a request
/// that outlived a repository switch) cannot touch another directory. It is not a barrier against a compromised page:
/// that page can still call `open_repository` with any directory, or clone into any new folder, which is why the CSP
/// and capabilities stay minimal.
#[derive(Clone, Default)]
struct AppState(Arc<AppStateInner>);

#[derive(Default)]
struct AppStateInner {
    open_root: Mutex<Option<String>>,
    /// Serializes index and COMMIT_EDITMSG writers (stage, unstage, resolve, commit, draft saves).
    mutation: Mutex<()>,
    /// Set by `cancel_clone`, cleared when a clone starts.
    // ponytail: one flag, so a cancel stops every clone in progress; the page runs one clone at a time.
    clone_cancelled: AtomicBool,
    /// One fetch, pull or push at a time, with its cancel flag.
    fetches: fetch::Fetches,
    /// The fetched upstream id a pull waits to have confirmed (GM-97): one at a time, replaced by the next pull.
    pending_pull: Mutex<Option<pull::Pending>>,
    pending_push: Mutex<push::Pending>,
}

impl AppState {
    /// Resolves `path` to its repository root and requires it to be the open repository.
    fn open_root(&self, path: &str) -> Result<String, String> {
        let open = self
            .0
            .open_root
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        // The page sends back the root Git reported, so the usual call needs no Git spawn to be recognized.
        if let Some(open) = open.as_deref().filter(|open| *open == path) {
            return Ok(open.to_owned());
        }
        let root = repository_root(Path::new(path))?;
        if open.as_deref() == Some(root.as_str()) {
            Ok(root)
        } else {
            Err("This repository is not the open repository; open it again".to_owned())
        }
    }
}

#[tauri::command]
async fn open_repository(
    state: tauri::State<'_, AppState>,
    path: String,
) -> Result<RepositorySummary, String> {
    let state = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let summary = repository_summary(Path::new(&path))?;
        let _mutation = state
            .0
            .mutation
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        no_repository_switch_running(&state)?;
        // summary.path is the root Git reported; reusing it saves a Git spawn.
        let previous = state
            .0
            .open_root
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .replace(summary.path.clone());
        // Re-reading the same repository (a refresh) keeps a pending push or tag publication and its
        // verification token: each is bound to its root and revalidated before use (GM-103).
        if previous.as_deref() != Some(summary.path.as_str()) {
            *state
                .0
                .pending_push
                .lock()
                .unwrap_or_else(PoisonError::into_inner) = push::Pending::default();
        }
        Ok(summary)
    })
    .await
    .map_err(|error| format!("Could not read repository: {error}"))?
}

/// Clones into a new folder; the page then opens it with `open_repository`. The open repository is not touched, and
/// a second clone into the same folder is refused (`create_clone_destination`).
#[tauri::command]
async fn clone_repository(
    state: tauri::State<'_, AppState>,
    source: String,
    destination: String,
) -> Result<(), String> {
    let state = state.inner().clone();
    // A cancel that arrived after the previous clone ended must not stop this one.
    state.0.clone_cancelled.store(false, Ordering::Relaxed);
    tauri::async_runtime::spawn_blocking(move || {
        clone_repository_to(
            git_command(),
            &source,
            Path::new(&destination),
            GIT_CLONE_STALL_TIMEOUT,
            &state.0.clone_cancelled,
        )
    })
    .await
    .map_err(|error| format!("Could not clone repository: {error}"))?
}

/// Stops the clone in progress; its partial folder is removed. Does nothing when no clone runs.
#[tauri::command]
fn cancel_clone(state: tauri::State<'_, AppState>) {
    state.0.clone_cancelled.store(true, Ordering::Relaxed);
}

/// Runs `action` on the open repository's root (see `AppState::open_root`) off the async runtime. `mutates` serializes
/// it with the other index and COMMIT_EDITMSG writers, and refuses it while a pull or push runs.
async fn in_open_repository<T: Send + 'static>(
    state: tauri::State<'_, AppState>,
    path: String,
    mutates: bool,
    failure: &'static str,
    action: impl FnOnce(&Path) -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    let state = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let _mutation = mutates.then(|| {
            state
                .0
                .mutation
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
        });
        if mutates {
            no_pull_running(&state)?;
        }
        let root = state.open_root(&path)?;
        action(Path::new(&root))
    })
    .await
    .map_err(|error| format!("{failure}: {error}"))?
}

#[tauri::command]
async fn persist_commit_message(
    state: tauri::State<'_, AppState>,
    path: String,
    message: String,
) -> Result<(), String> {
    // Under the mutation lock, but not refused during a pull: a draft save touches neither the index nor a ref.
    let app = state.inner().clone();
    in_open_repository(
        state,
        path,
        false,
        "Could not save commit message",
        move |root| {
            let _mutation = app
                .0
                .mutation
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            write_commit_message(root, &message)
        },
    )
    .await
}

#[tauri::command]
async fn commit_repository(
    state: tauri::State<'_, AppState>,
    path: String,
    message: String,
    amend: bool,
    identity: Option<CommitIdentity>,
    persist_identity: bool,
) -> Result<RepositorySummary, String> {
    in_open_repository(state, path, true, "Could not create commit", move |root| {
        commit_changes(root, &message, amend, identity, persist_identity)
    })
    .await
}

#[tauri::command]
async fn refresh_repository_status(
    state: tauri::State<'_, AppState>,
    path: String,
) -> Result<RepositoryStatus, String> {
    in_open_repository(
        state,
        path,
        false,
        "Could not refresh repository status",
        repository_status,
    )
    .await
}

#[tauri::command]
async fn get_file_diff(
    state: tauri::State<'_, AppState>,
    path: String,
    path_bytes: Vec<u8>,
    group: StatusGroup,
) -> Result<FileDiff, String> {
    in_open_repository(
        state,
        path,
        false,
        "Could not load file diff",
        move |root| file_diff(root, &path_bytes, group),
    )
    .await
}

#[tauri::command]
/// Keeps one side of a conflicting file and stages it, unless the conflict no longer reads as it did for `token`
/// (the conflict diff's `snapshot`); what stood at the path is moved to the backup folder first (GM-81).
async fn resolve_conflict_file(
    state: tauri::State<'_, AppState>,
    path: String,
    path_bytes: Vec<u8>,
    side: ConflictSide,
    token: String,
) -> Result<RepositoryStatus, String> {
    in_open_repository(
        state,
        path,
        true,
        "Could not resolve conflict",
        move |root| conflict_side::keep_side(root, &path_bytes, side, &token),
    )
    .await
}

/// Reads a conflicting file as common lines and conflict blocks, with the snapshot token `apply_conflict_blocks` checks
/// (GM-80). Writes nothing.
#[tauri::command]
async fn get_conflict_blocks(
    state: tauri::State<'_, AppState>,
    path: String,
    path_bytes: Vec<u8>,
) -> Result<conflict_blocks::ConflictBlocks, String> {
    in_open_repository(
        state,
        path,
        false,
        "Could not read the conflict",
        move |root| conflict_blocks::conflict_blocks(root, &path_bytes),
    )
    .await
}

/// Writes a block or hand-edited resolution, and with `stage` stages it, unless the conflict no longer reads as it did
/// for `token`; Rust rebuilds the content from the index stages (GM-80).
#[tauri::command]
async fn apply_conflict_blocks(
    state: tauri::State<'_, AppState>,
    path: String,
    path_bytes: Vec<u8>,
    token: String,
    resolution: conflict_blocks::Resolution,
    stage: bool,
) -> Result<RepositoryStatus, String> {
    in_open_repository(
        state,
        path,
        true,
        "Could not write the resolution",
        move |root| conflict_blocks::apply(root, &path_bytes, &token, &resolution, stage),
    )
    .await
}

#[tauri::command]
async fn stage_status_entry(
    state: tauri::State<'_, AppState>,
    path: String,
    path_bytes: Vec<u8>,
) -> Result<RepositoryStatus, String> {
    in_open_repository(state, path, true, "Could not stage file", move |root| {
        stage_status_path(root, &path_bytes)
    })
    .await
}

#[tauri::command]
async fn unstage_status_entry(
    state: tauri::State<'_, AppState>,
    path: String,
    path_bytes: Vec<u8>,
) -> Result<RepositoryStatus, String> {
    in_open_repository(state, path, true, "Could not unstage file", move |root| {
        unstage_status_path(root, &path_bytes)
    })
    .await
}

/// Stages (`Unstaged` group) or unstages (`Staged` group) lines of the diff the page showed, named by `snapshot`
/// and by indices; Rust rebuilds the patch from its own fresh diff, the page never sends patch text.
#[tauri::command]
async fn apply_diff_selection(
    state: tauri::State<'_, AppState>,
    path: String,
    path_bytes: Vec<u8>,
    group: StatusGroup,
    snapshot: String,
    selection: Vec<HunkSelection>,
) -> Result<RepositoryStatus, String> {
    in_open_repository(
        state,
        path,
        true,
        "Could not apply the selection",
        move |root| apply_selection(root, &path_bytes, group, &snapshot, &selection),
    )
    .await
}

#[tauri::command]
async fn load_more_commits(
    state: tauri::State<'_, AppState>,
    path: String,
    history_refs: HistoryRefs,
    skip: usize,
    graph_state: GraphState,
) -> Result<CommitPage, String> {
    validate_graph_state(&graph_state)?;
    in_open_repository(
        state,
        path,
        false,
        "Could not read repository",
        move |root| commit_page(root, &history_refs, skip, graph_state),
    )
    .await
}

/// Shows a status path of the open repository in the system file manager (GM-78). Never runs Git on the path or
/// writes anything; see `reveal.rs`.
#[tauri::command]
async fn reveal_in_file_manager(
    state: tauri::State<'_, AppState>,
    path: String,
    path_bytes: Vec<u8>,
) -> Result<reveal::Revealed, String> {
    in_open_repository(
        state,
        path,
        false,
        "Could not show the file in the file explorer",
        move |root| reveal::reveal(root, &path_bytes, reveal::launch),
    )
    .await
}

/// Local and remote-tracking branches, HEAD (attached, detached or unborn) and the snapshot token the branch actions
/// require (GM-87). Writes nothing.
#[tauri::command]
async fn list_branches(
    state: tauri::State<'_, AppState>,
    path: String,
) -> Result<branches::Branches, String> {
    in_open_repository(state, path, false, "Could not read the branches", |root| {
        branches::list(root)
    })
    .await
}

/// Switches to the local branch `refname`, unless it no longer points to `expected_id` or the repository no longer
/// reads as it did for `token` (GM-87).
#[tauri::command]
async fn checkout_branch(
    state: tauri::State<'_, AppState>,
    path: String,
    refname: String,
    expected_id: String,
    token: String,
) -> Result<RepositorySummary, String> {
    in_open_repository(
        state,
        path,
        true,
        "Could not switch branches",
        move |root| {
            branches::checkout(root, &refname, &expected_id, &token)?;
            repository_summary(root)
        },
    )
    .await
}

/// Creates the branch `name` on the commit `start_id` and switches to it (GM-87).
#[tauri::command]
async fn create_branch(
    state: tauri::State<'_, AppState>,
    path: String,
    name: String,
    start_id: String,
    token: String,
) -> Result<RepositorySummary, String> {
    in_open_repository(
        state,
        path,
        true,
        "Could not create the branch",
        move |root| {
            branches::create(root, &name, &start_id, &token)?;
            repository_summary(root)
        },
    )
    .await
}

/// Creates the branch `name` on the remote-tracking branch `remote_refname`, switches to it and sets the
/// remote-tracking branch as its upstream (GM-87).
#[tauri::command]
async fn create_tracking_branch(
    state: tauri::State<'_, AppState>,
    path: String,
    remote_refname: String,
    expected_id: String,
    name: String,
    token: String,
) -> Result<RepositorySummary, String> {
    in_open_repository(
        state,
        path,
        true,
        "Could not create the branch",
        move |root| {
            branches::create_tracking(root, &remote_refname, &expected_id, &name, &token)?;
            repository_summary(root)
        },
    )
    .await
}

/// Renames the local branch `refname` to `new_name`, unless it no longer points to `expected_id` or the repository no
/// longer reads as it did for `token` (GM-88).
#[tauri::command]
async fn rename_branch(
    state: tauri::State<'_, AppState>,
    path: String,
    refname: String,
    expected_id: String,
    new_name: String,
    token: String,
) -> Result<RepositorySummary, String> {
    in_open_repository(
        state,
        path,
        true,
        "Could not rename the branch",
        move |root| {
            branches::rename(root, &refname, &expected_id, &new_name, &token)?;
            repository_summary(root)
        },
    )
    .await
}

/// Deletes the local branch `refname` without force, only when no commit would be lost (GM-88).
#[tauri::command]
async fn delete_branch(
    state: tauri::State<'_, AppState>,
    path: String,
    refname: String,
    expected_id: String,
    token: String,
) -> Result<RepositorySummary, String> {
    in_open_repository(
        state,
        path,
        true,
        "Could not delete the branch",
        move |root| {
            branches::delete(root, &refname, &expected_id, &token)?;
            repository_summary(root)
        },
    )
    .await
}

/// Sets the upstream of the local branch `refname` to `upstream_refname` (at `upstream_id`), or removes it when both
/// are null, while its settings still read as `expected_config` and `expected_upstream` (GM-88).
#[tauri::command]
#[allow(clippy::too_many_arguments)] // one IPC argument each, as the page sends them
async fn set_branch_upstream(
    state: tauri::State<'_, AppState>,
    path: String,
    refname: String,
    expected_id: String,
    expected_config: branches::UpstreamConfig,
    expected_upstream: Option<String>,
    upstream_refname: Option<String>,
    upstream_id: Option<String>,
    token: String,
) -> Result<RepositorySummary, String> {
    in_open_repository(
        state,
        path,
        true,
        "Could not change the upstream",
        move |root| {
            let upstream = match (&upstream_refname, &upstream_id) {
                (Some(refname), Some(id)) => Some((refname.as_str(), id.as_str())),
                (None, None) => None,
                _ => {
                    return Err(
                        "The upstream needs both its ref and its commit. Nothing was changed"
                            .to_owned(),
                    );
                }
            };
            branches::set_upstream(
                root,
                &refname,
                &expected_id,
                &expected_config,
                expected_upstream.as_deref(),
                upstream,
                &token,
            )?;
            repository_summary(root)
        },
    )
    .await
}

/// The remotes with their redacted URLs, refspecs, remote-tracking refs, what removing each would change, and the
/// snapshot token the remote actions require (GM-92). Writes nothing.
#[tauri::command]
async fn list_remotes(
    state: tauri::State<'_, AppState>,
    path: String,
) -> Result<remotes::Remotes, String> {
    in_open_repository(state, path, false, "Could not read the remotes", |root| {
        remotes::list(root)
    })
    .await
}

/// Adds the remote `name` (no fetch) with `url`, and `push_url` when it differs (GM-92).
#[tauri::command]
async fn add_remote(
    state: tauri::State<'_, AppState>,
    path: String,
    token: String,
    name: String,
    url: String,
    push_url: Option<String>,
) -> Result<remotes::Remotes, String> {
    change_remotes(state, path, "Could not add the remote", move |root| {
        remotes::add(root, &token, &name, &url, push_url.as_deref())
    })
    .await
}

/// Sets the URL and push URL of the remote `name`; a redacted value sent back keeps the stored one (GM-92).
#[tauri::command]
async fn update_remote(
    state: tauri::State<'_, AppState>,
    path: String,
    token: String,
    name: String,
    url: String,
    push_url: Option<String>,
) -> Result<remotes::Remotes, String> {
    change_remotes(state, path, "Could not change the remote", move |root| {
        remotes::update(root, &token, &name, &url, push_url.as_deref())
    })
    .await
}

/// Removes the remote `name` once the page confirmed its `removal`, while the remotes still read as `token` (GM-92).
#[tauri::command]
async fn remove_remote(
    state: tauri::State<'_, AppState>,
    path: String,
    token: String,
    name: String,
) -> Result<String, String> {
    change_remotes(state, path, "Could not remove the remote", move |root| {
        remotes::remove(root, &token, &name)
    })
    .await
}

/// A remote add, edit or remove: under the mutation lock, and refused while a fetch runs (`no_fetch_running`).
async fn change_remotes<T: Send + 'static>(
    state: tauri::State<'_, AppState>,
    path: String,
    failure: &'static str,
    change: impl FnOnce(&Path) -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    let app = state.inner().clone();
    in_open_repository(state, path, true, failure, move |root| {
        no_fetch_running(&app)?;
        change(root)
    })
    .await
}

/// Local tag commands. Preparations are read-only; confirmed mutations revalidate under the shared mutation lock.
#[tauri::command]
async fn list_tags(state: tauri::State<'_, AppState>, path: String) -> Result<tags::Tags, String> {
    in_open_repository(state, path, false, "Could not list tags", tags::list).await
}

#[tauri::command]
async fn prepare_tag_creation(
    state: tauri::State<'_, AppState>,
    path: String,
    request: tags::CreateRequest,
) -> Result<tags::CreatePreparation, String> {
    in_open_repository(
        state,
        path,
        false,
        "Could not prepare tag creation",
        move |root| tags::prepare_create(root, &request),
    )
    .await
}

#[tauri::command]
async fn create_tag_confirmed(
    state: tauri::State<'_, AppState>,
    path: String,
    request: tags::CreateRequest,
    preparation: tags::CreatePreparation,
) -> Result<(), String> {
    let app = state.inner().clone();
    in_open_repository(state, path, true, "Could not create tag", move |root| {
        no_fetch_running(&app)?;
        tags::create(root, &request, &preparation)
    })
    .await
}

#[tauri::command]
async fn prepare_tag_deletion(
    state: tauri::State<'_, AppState>,
    path: String,
    refname: String,
) -> Result<tags::DeletePreparation, String> {
    in_open_repository(
        state,
        path,
        false,
        "Could not prepare tag deletion",
        move |root| tags::prepare_delete(root, &refname),
    )
    .await
}

#[tauri::command]
async fn delete_tag_confirmed(
    state: tauri::State<'_, AppState>,
    path: String,
    preparation: tags::DeletePreparation,
    confirmation: tags::Confirmation,
) -> Result<(), String> {
    let app = state.inner().clone();
    in_open_repository(state, path, true, "Could not delete tag", move |root| {
        no_fetch_running(&app)?;
        tags::delete(root, &preparation, &confirmation)
    })
    .await
}

/// GM-103: read-only preparation of a detached checkout of the tag `refname`'s commit.
#[tauri::command]
async fn prepare_tag_checkout(
    state: tauri::State<'_, AppState>,
    path: String,
    refname: String,
) -> Result<tags::CheckoutPreparation, String> {
    in_open_repository(
        state,
        path,
        false,
        "Could not prepare the tag checkout",
        move |root| tags::prepare_checkout(root, &refname),
    )
    .await
}

/// GM-103: checks out the prepared commit as a detached HEAD once everything still reads as prepared. Under the
/// mutation lock, refused while a fetch, pull or push runs.
#[tauri::command]
async fn checkout_tag_confirmed(
    state: tauri::State<'_, AppState>,
    path: String,
    preparation: tags::CheckoutPreparation,
    confirmation: tags::Confirmation,
) -> Result<RepositorySummary, String> {
    let app = state.inner().clone();
    in_open_repository(
        state,
        path,
        true,
        "Could not check out the tag",
        move |root| {
            no_fetch_running(&app)?;
            tags::checkout(root, &preparation, &confirmation)?;
            repository_summary(root)
        },
    )
    .await
}

/// Remote changes are refused while a fetch runs: it checked the remotes once and fetches them one by one (GM-93).
/// Called under the mutation lock, which a fetch also takes to check its request, so neither sees the other half-way.
fn no_fetch_running(state: &AppState) -> Result<(), String> {
    if state.0.fetches.is_running() {
        Err(
            "A fetch is running: wait for it to finish or cancel it. Nothing was changed"
                .to_owned(),
        )
    } else {
        Ok(())
    }
}

/// A pull or push remains bound to the repository that was open when it started.
fn no_repository_switch_running(state: &AppState) -> Result<(), String> {
    if state.0.fetches.push_running() {
        Err("A push is running: wait for it to finish or cancel it".to_owned())
    } else if state.0.fetches.pull_running() {
        Err("A pull is running: wait for it to finish".to_owned())
    } else {
        Ok(())
    }
}

/// Index, branch and remote writers wait for pull or push to finish (GM-97/98).
/// Called under the mutation lock. Reads stay allowed.
fn no_pull_running(state: &AppState) -> Result<(), String> {
    if state.0.fetches.push_running() {
        Err("A push is running: wait for it to finish or cancel it. Nothing was changed".to_owned())
    } else if state.0.fetches.pull_running() {
        Err("A pull is running: wait for it to finish. Nothing was changed".to_owned())
    } else {
        Ok(())
    }
}

/// What the pull dialog shows for the current branch, from local refs only (GM-97). Writes nothing.
#[tauri::command]
async fn pull_preview(
    state: tauri::State<'_, AppState>,
    path: String,
) -> Result<pull::Preview, String> {
    in_open_repository(state, path, false, "Could not read the pull", pull::preview).await
}

/// Local preparation only; this does not query or change the remote.
#[tauri::command]
async fn push_local_preview(
    state: tauri::State<'_, AppState>,
    path: String,
    request: push::Request,
) -> Result<push::LocalPreview, push::Issue> {
    let state = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let _mutation = state
            .0
            .mutation
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let root = state
            .open_root(&path)
            .map_err(|_| push::Issue::SnapshotStale)?;
        state
            .0
            .pending_push
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .preview(Path::new(&root), request)
    })
    .await
    .map_err(|_| push::Issue::unavailable("Could not prepare the push"))?
}

/// GM-103: local preparation of the publication of the tag `refname` to `remote`, under the same name. Reads the
/// tag and freezes the push destination; does not contact the remote. The other steps reuse the push commands:
/// `push_observe_remote`, `push_validate_confirmation`, `push_confirmed` (`typedDestination: null`),
/// `push_recheck_remote` and `cancel_fetch`, whose server-held snapshot knows it is a tag.
#[tauri::command]
async fn tag_publish_preview(
    state: tauri::State<'_, AppState>,
    path: String,
    remote: String,
    refname: String,
) -> Result<push::LocalPreview, push::Issue> {
    let state = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let _mutation = state
            .0
            .mutation
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let root = state
            .open_root(&path)
            .map_err(|_| push::Issue::SnapshotStale)?;
        state
            .0
            .pending_push
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .tag_preview(Path::new(&root), &remote, &refname)
    })
    .await
    .map_err(|_| push::Issue::unavailable("Could not prepare the tag publication"))?
}

/// Checks a server-held confirmation and, for force-with-lease, the typed branch name.
#[tauri::command]
async fn push_validate_confirmation(
    state: tauri::State<'_, AppState>,
    path: String,
    confirmation_token: String,
    typed_destination: Option<String>,
) -> Result<push::Confirmation, push::Issue> {
    let state = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let _mutation = state
            .0
            .mutation
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let root = state
            .open_root(&path)
            .map_err(|_| push::Issue::SnapshotStale)?;
        state
            .0
            .pending_push
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .validate(
                Path::new(&root),
                &confirmation_token,
                typed_destination.as_deref(),
            )
    })
    .await
    .map_err(|_| push::Issue::unavailable("Could not validate push confirmation"))?
}

/// Explicitly checks one push destination without changing remote or local refs.
#[tauri::command]
async fn push_observe_remote(
    state: tauri::State<'_, AppState>,
    path: String,
    preview_token: String,
    operation_id: String,
) -> Result<push::RemoteObservation, push::Issue> {
    let state = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let running = state
            .0
            .fetches
            .start(&operation_id)
            .map_err(push::Issue::unavailable)?;
        let root = state
            .open_root(&path)
            .map_err(|_| push::Issue::SnapshotStale)?;
        push::observe(
            Path::new(&root),
            &preview_token,
            &operation_id,
            &sync_context(&state, &running),
            &state.0.pending_push,
        )
    })
    .await
    .map_err(|_| push::Issue::unavailable("Could not verify push destination"))?
}

/// Consumes one confirmed snapshot. The caller cannot replace its refspec,
/// expected OID or destination. cancel_fetch uses the same network slot.
#[tauri::command]
async fn push_confirmed(
    app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
    path: String,
    confirmation_token: String,
    typed_destination: Option<String>,
    operation_id: String,
) -> Result<push::PushReport, push::Issue> {
    let state = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let running = state
            .0
            .fetches
            .start_push(&operation_id)
            .map_err(push::Issue::unavailable)?;
        let root = state
            .open_root(&path)
            .map_err(|_| push::Issue::SnapshotStale)?;
        push::confirmed_push(
            Path::new(&root),
            &confirmation_token,
            typed_destination.as_deref(),
            &operation_id,
            &sync_context(&state, &running),
            &state.0.pending_push,
            &mut |progress: push::Progress<'_>| {
                let _ = app.emit("push-progress", progress);
            },
        )
    })
    .await
    .map_err(|_| push::Issue::unavailable("Could not complete the push task"))?
}

/// Re-observes the frozen destination of an uncertain attempt, without writing.
#[tauri::command]
async fn push_recheck_remote(
    state: tauri::State<'_, AppState>,
    path: String,
    verification_token: String,
    operation_id: String,
) -> Result<push::RemoteCheck, push::Issue> {
    let state = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let running = state
            .0
            .fetches
            .start(&operation_id)
            .map_err(push::Issue::unavailable)?;
        let root = state
            .open_root(&path)
            .map_err(|_| push::Issue::SnapshotStale)?;
        push::recheck(
            Path::new(&root),
            &verification_token,
            &operation_id,
            &sync_context(&state, &running),
            &state.0.pending_push,
        )
    })
    .await
    .map_err(|_| push::Issue::unavailable("Could not recheck the push destination"))?
}

/// Pulls the current branch `refname` (still at `expected_id`) fast-forward only, after fetching its upstream's remote
/// (GM-97). `upstream_id` is the upstream id the dialog showed: when the fetch brings another one, nothing is merged
/// and the report (`needs_confirmation`) is the new preview for `confirm_pull`. `operation_id` tags the
/// `pull-progress` events and is what `cancel_fetch` names; the fetch and pull slot is shared with fetches.
#[tauri::command]
#[allow(clippy::too_many_arguments)] // one IPC argument each, as the page sends them
async fn pull_branch(
    app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
    path: String,
    branches_token: String,
    remotes_token: String,
    operation_id: String,
    refname: String,
    expected_id: String,
    upstream_id: Option<String>,
) -> Result<pull::Report, String> {
    let state = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let running = state.0.fetches.start_pull(&operation_id)?;
        let root = state.open_root(&path)?;
        let (report, pending) = pull::pull(
            Path::new(&root),
            &pull::Request {
                branches_token: &branches_token,
                remotes_token: &remotes_token,
                refname: &refname,
                expected_id: &expected_id,
                upstream_id: upstream_id.as_deref(),
            },
            &operation_id,
            &sync_context(&state, &running),
            &mut |progress| {
                let _ = app.emit("pull-progress", progress);
            },
        );
        *state
            .0
            .pending_pull
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = pending;
        Ok(report)
    })
    .await
    .map_err(|error| format!("Could not pull: {error}"))?
}

/// Fast-forwards to `upstream_id`, the id a `pull_branch` of `operation_id` fetched and returned as
/// `needs_confirmation`, without fetching again, once the repository still reads as it did then (GM-97).
#[tauri::command]
async fn confirm_pull(
    app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
    path: String,
    operation_id: String,
    upstream_id: String,
) -> Result<pull::Report, String> {
    let state = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let running = state.0.fetches.start_pull(&operation_id)?;
        let root = state.open_root(&path)?;
        let pending = state
            .0
            .pending_pull
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
            .filter(|pending| {
                pending.operation_id == operation_id && pending.root == Path::new(&root)
            })
            .ok_or(
                "Nothing waits for this confirmation any more: pull again. Nothing was changed",
            )?;
        Ok(pull::confirm(
            Path::new(&root),
            pending,
            &upstream_id,
            &sync_context(&state, &running),
            &mut |progress| {
                let _ = app.emit("pull-progress", progress);
            },
        ))
    })
    .await
    .map_err(|error| format!("Could not pull: {error}"))?
}

fn sync_context<'a>(state: &'a AppState, running: &'a fetch::Running) -> fetch::Context<'a> {
    fetch::Context {
        git: git_command,
        mutation: &state.0.mutation,
        cancel: &running.cancel,
        stall: GIT_CLONE_STALL_TIMEOUT,
    }
}

/// Fetches the remote `remote`, or every remote when `None`, at the user's request only (GM-93). `prune` deletes the
/// remote-tracking refs whose branch is gone, for this fetch only. `operation_id` is chosen by the page: it tags the
/// `fetch-progress` events and is what `cancel_fetch` names. One fetch at a time.
#[tauri::command]
async fn fetch_remotes(
    app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
    path: String,
    token: String,
    operation_id: String,
    remote: Option<String>,
    prune: bool,
) -> Result<fetch::FetchReport, String> {
    let state = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        // Freed when this closure ends, whatever the way.
        let running = state.0.fetches.start(&operation_id)?;
        let root = state.open_root(&path)?;
        fetch::fetch(
            Path::new(&root),
            &token,
            remote.as_deref(),
            prune,
            &operation_id,
            &fetch::Context {
                git: git_command,
                mutation: &state.0.mutation,
                cancel: &running.cancel,
                stall: GIT_CLONE_STALL_TIMEOUT,
            },
            &mut |progress| {
                let _ = app.emit("fetch-progress", progress);
            },
        )
    })
    .await
    .map_err(|error| format!("Could not fetch: {error}"))?
}

/// Cancels the fetch `operation_id`: its running Git process tree is stopped and no other remote starts. Idempotent;
/// another operation is never touched. `true` when that fetch was running. A pull (GM-97) is cancelled the same way
/// during its fetch and before its fast-forward; once the fast-forward has started (`pull-progress` with
/// `cancellable: false`) the cancel is not applied and the pull reports Git's real result.
#[tauri::command]
fn cancel_fetch(state: tauri::State<'_, AppState>, operation_id: String) -> bool {
    state.0.fetches.cancel(&operation_id)
}

fn settings_dir(app: &tauri::AppHandle) -> Result<PathBuf, String> {
    app.path()
        .app_config_dir()
        .map_err(|error| format!("Could not locate the settings folder: {error}"))
}

// File I/O (`sync_all`, rename) and the save lock run off the async runtime, as every other blocking command.
#[tauri::command]
async fn load_settings(app: tauri::AppHandle) -> Result<settings::LoadedSettings, String> {
    let dir = settings_dir(&app)?;
    tauri::async_runtime::spawn_blocking(move || settings::load(&dir))
        .await
        .map_err(|error| format!("Could not load settings: {error}"))
}

#[tauri::command]
async fn save_settings(app: tauri::AppHandle, settings: settings::Settings) -> Result<(), String> {
    let dir = settings_dir(&app)?;
    tauri::async_runtime::spawn_blocking(move || settings::save(&dir, &settings))
        .await
        .map_err(|error| format!("Could not save settings: {error}"))?
}

pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .manage(AppState::default())
        .invoke_handler(tauri::generate_handler![
            open_repository,
            clone_repository,
            cancel_clone,
            load_more_commits,
            refresh_repository_status,
            persist_commit_message,
            commit_repository,
            get_file_diff,
            resolve_conflict_file,
            get_conflict_blocks,
            apply_conflict_blocks,
            stage_status_entry,
            unstage_status_entry,
            apply_diff_selection,
            reveal_in_file_manager,
            list_branches,
            checkout_branch,
            create_branch,
            create_tracking_branch,
            rename_branch,
            delete_branch,
            set_branch_upstream,
            list_remotes,
            add_remote,
            update_remote,
            remove_remote,
            list_tags,
            prepare_tag_creation,
            create_tag_confirmed,
            prepare_tag_deletion,
            delete_tag_confirmed,
            prepare_tag_checkout,
            checkout_tag_confirmed,
            fetch_remotes,
            cancel_fetch,
            pull_preview,
            push_local_preview,
            tag_publish_preview,
            push_validate_confirmation,
            push_observe_remote,
            push_confirmed,
            push_recheck_remote,
            pull_branch,
            confirm_pull,
            load_settings,
            save_settings
        ])
        .run(tauri::generate_context!())
        .expect("failed to run GitMiro");
}

#[cfg(test)]
mod tests {
    use super::{
        COMMIT_PAGE_SIZE, Commit, CommitIdentity, ConflictSide, ConflictVersionKind, FileDiffKind,
        GraphState, MAX_GIT_STDOUT_BYTES, StatusGroup, StatusKind, commit_changes,
        commit_message_metadata, commit_page, current_branch, file_diff, history_head,
        history_refs, is_gitlink, is_object_id, page_commits, parse_commits, parse_status,
        read_capped, repository_root, repository_status, resolve_conflict_side, stage_status_path,
        unstage_status_path, validate_graph_state, write_commit_message,
    };

    #[test]
    fn caps_reader_output_and_reports_truncation() {
        let (bytes, truncated) = read_capped(&b"abcdef"[..], 4, None).unwrap();

        assert_eq!(bytes, b"abcd");
        assert!(truncated);
    }

    #[test]
    fn parses_porcelain_v2_staged_unstaged_untracked_conflict_and_rename_paths() {
        let output = b"1 M. N... 100644 100644 100644 abc abc staged file.txt\0\
1 .M N... 100644 100644 100644 abc abc worktree.txt\0\
? new\nfile.txt\0\
u UU N... 100644 100644 100644 100644 abc abc abc conflict.txt\0\
2 R. N... 100644 100644 100644 abc abc R100 renamed file.txt\0old file.txt\0";

        let status = parse_status(output, false).unwrap();

        assert_eq!(status.staged.len(), 3);
        assert_eq!(status.staged[0].path, "old file.txt");
        assert!(matches!(status.staged[0].kind, StatusKind::Removed));
        assert_eq!(status.staged[1].path, "renamed file.txt");
        assert!(matches!(status.staged[1].kind, StatusKind::Added));
        assert_eq!(status.staged[2].path, "staged file.txt");
        assert!(matches!(status.staged[2].kind, StatusKind::Modified));
        assert_eq!(status.unstaged.len(), 3);
        assert_eq!(status.unstaged[0].path, "conflict.txt");
        assert!(matches!(status.unstaged[0].kind, StatusKind::Conflicting));
        assert_eq!(status.unstaged[1].path, "new\\nfile.txt");
        assert_eq!(status.unstaged[1].path_bytes, b"new\nfile.txt");
        assert!(matches!(status.unstaged[1].kind, StatusKind::Added));
        assert_eq!(status.unstaged[2].path, "worktree.txt");
        assert!(matches!(status.unstaged[2].kind, StatusKind::Modified));
    }

    #[test]
    fn rejects_malformed_porcelain_v2_records() {
        assert!(parse_status(b"1 M. missing fields\0", false).is_err());
        assert!(parse_status(b"2 R. missing original path\0", false).is_err());
    }

    #[test]
    fn preserves_non_utf8_paths_and_marks_capped_status_output() {
        let status = parse_status(b"? file-\xff.txt\0? file-\\xFF.txt\0? partial", true).unwrap();

        assert!(status.truncated);
        assert_eq!(status.unstaged.len(), 2);
        assert_eq!(status.unstaged[0].path, "file-\\\\xFF.txt");
        assert_eq!(status.unstaged[1].path, "file-\\xFF.txt");
        assert_eq!(status.unstaged[1].path_bytes, b"file-\xff.txt");
    }

    #[test]
    fn drops_incomplete_rename_from_capped_status_output() {
        let status = parse_status(
            b"? complete.txt\x002 R. N... 100644 100644 100644 abc abc R100 target.txt\0",
            true,
        )
        .unwrap();

        assert_eq!(status.unstaged.len(), 1);
        assert_eq!(status.unstaged[0].path, "complete.txt");
    }

    #[test]
    fn commits_only_staged_changes_amends_previous_commit_and_persists_draft() {
        use std::{
            fs,
            process::Command,
            time::{SystemTime, UNIX_EPOCH},
        };

        let path = std::env::temp_dir().join(format!(
            "gitmiro-commit-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&path).unwrap();
        let run_git = |args: &[&str]| {
            let output = Command::new("git")
                .arg("-C")
                .arg(&path)
                .args(args)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "git {args:?}: {}",
                String::from_utf8_lossy(&output.stderr)
            );
            output
        };
        run_git(&["init", "--quiet"]);
        run_git(&["config", "user.name", "GitMiro Test"]);
        run_git(&["config", "user.email", "gitmiro-test@example.invalid"]);
        run_git(&["config", "commit.gpgsign", "false"]);
        fs::write(path.join("tracked.txt"), "base\n").unwrap();
        run_git(&["add", "tracked.txt"]);
        run_git(&["commit", "--quiet", "-m", "initial"]);

        fs::write(path.join("tracked.txt"), "staged\n").unwrap();
        run_git(&["add", "tracked.txt"]);
        fs::write(path.join("tracked.txt"), "unstaged\n").unwrap();
        write_commit_message(&path, "draft message").unwrap();
        assert!(matches!(
            commit_changes(&path, "", false, None, false),
            Err(error) if error == "Commit message cannot be empty"
        ));
        assert_eq!(
            commit_message_metadata(&path).unwrap().draft,
            "draft message"
        );

        commit_changes(&path, "feature", false, None, false).unwrap();
        assert_eq!(commit_message_metadata(&path).unwrap().draft, "");
        assert_eq!(repository_status(&path).unwrap().staged.len(), 0);
        assert_eq!(repository_status(&path).unwrap().unstaged.len(), 1);

        commit_changes(
            &path,
            "amended",
            true,
            Some(CommitIdentity {
                name: Some("Override".into()),
                email: Some("override@example.invalid".into()),
            }),
            false,
        )
        .unwrap();
        let amended = run_git(&["log", "-1", "--format=%an <%ae>%n%s"]);
        assert_eq!(
            String::from_utf8(amended.stdout).unwrap().trim(),
            "Override <override@example.invalid>\namended"
        );
        assert_eq!(repository_status(&path).unwrap().unstaged.len(), 1);
        let _ = fs::remove_dir_all(&path);
    }

    #[test]
    fn returns_hook_stderr_and_keeps_commit_draft_on_rejection() {
        use std::{
            fs,
            process::Command,
            time::{SystemTime, UNIX_EPOCH},
        };

        let path = std::env::temp_dir().join(format!(
            "gitmiro-hook-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&path).unwrap();
        let run_git = |args: &[&str]| {
            let output = Command::new("git")
                .arg("-C")
                .arg(&path)
                .args(args)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "git {args:?}: {}",
                String::from_utf8_lossy(&output.stderr)
            );
            output
        };
        run_git(&["init", "--quiet"]);
        run_git(&["config", "user.name", "GitMiro Test"]);
        run_git(&["config", "user.email", "gitmiro-test@example.invalid"]);
        run_git(&["config", "commit.gpgsign", "false"]);
        fs::create_dir(path.join("hooks")).unwrap();
        let hook = path.join("hooks/pre-commit");
        fs::write(
            &hook,
            "#!/bin/sh\necho 'hook stdout reason'\necho 'hook stderr reason' >&2\nexit 1\n",
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
        }
        run_git(&["config", "core.hooksPath", "hooks"]);
        fs::write(path.join("staged.txt"), "staged\n").unwrap();
        run_git(&["add", "staged.txt"]);
        write_commit_message(&path, "draft survives").unwrap();

        let error = match commit_changes(&path, "draft survives", false, None, false) {
            Ok(_) => panic!("hook should reject the commit"),
            Err(error) => error,
        };

        assert!(error.contains("hook stdout reason"));
        assert!(error.contains("hook stderr reason"));
        assert_eq!(
            commit_message_metadata(&path).unwrap().draft,
            "draft survives"
        );
        assert_eq!(repository_status(&path).unwrap().staged.len(), 1);
        let _ = fs::remove_dir_all(&path);
    }

    #[test]
    fn stages_only_the_requested_literal_status_path() {
        use std::{
            fs,
            process::Command,
            time::{SystemTime, UNIX_EPOCH},
        };

        let path = std::env::temp_dir().join(format!(
            "gitmiro-status-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&path).unwrap();
        let run_git = |args: &[&str]| {
            let status = Command::new("git")
                .arg("-C")
                .arg(&path)
                .args(args)
                .status()
                .unwrap();
            assert!(status.success(), "git {args:?} failed");
        };
        run_git(&["init", "--quiet"]);
        fs::create_dir(path.join(".git/gitmiro-test-hooks")).unwrap();
        let excludes_path = path.join(".git/gitmiro-test-excludes");
        fs::write(&excludes_path, "").unwrap();
        run_git(&["config", "core.hooksPath", ".git/gitmiro-test-hooks"]);
        run_git(&[
            "config",
            "core.excludesFile",
            excludes_path.to_str().unwrap(),
        ]);
        run_git(&["config", "commit.gpgsign", "false"]);
        run_git(&["config", "user.name", "GitMiro Test"]);
        run_git(&["config", "user.email", "gitmiro-test@example.invalid"]);
        fs::write(path.join("tracked.txt"), "original\n").unwrap();
        run_git(&["add", "tracked.txt"]);
        run_git(&["commit", "--quiet", "-m", "initial"]);
        fs::write(path.join("tracked.txt"), "staged\n").unwrap();
        run_git(&["add", "tracked.txt"]);
        fs::write(path.join("tracked.txt"), "unstaged\n").unwrap();
        fs::write(
            path.join("new.txt"),
            "Binary files are ordinary words here\nSubmodule description is text too\n",
        )
        .unwrap();
        fs::write(path.join("glob[1].txt"), "literal\n").unwrap();
        fs::write(path.join("glob1.txt"), "match\n").unwrap();

        let status = repository_status(&path).unwrap();

        assert_eq!(status.staged.len(), 1);
        assert_eq!(status.staged[0].path, "tracked.txt");
        assert!(matches!(status.staged[0].kind, StatusKind::Modified));
        assert_eq!(status.unstaged.len(), 4);
        assert_eq!(status.unstaged[0].path, "glob1.txt");
        assert!(matches!(status.unstaged[0].kind, StatusKind::Added));
        assert_eq!(status.unstaged[1].path, "glob[1].txt");
        assert!(matches!(status.unstaged[1].kind, StatusKind::Added));
        assert_eq!(status.unstaged[2].path, "new.txt");
        assert!(matches!(status.unstaged[2].kind, StatusKind::Added));
        assert_eq!(status.unstaged[3].path, "tracked.txt");
        assert!(matches!(status.unstaged[3].kind, StatusKind::Modified));

        let staged_diff = file_diff(&path, b"tracked.txt", StatusGroup::Staged).unwrap();
        assert!(matches!(staged_diff.kind, FileDiffKind::Text));
        assert!(staged_diff.patch.unwrap().contains("+staged"));
        let unstaged_diff = file_diff(&path, b"tracked.txt", StatusGroup::Unstaged).unwrap();
        let unstaged_patch = unstaged_diff.patch.unwrap();
        assert!(unstaged_patch.contains("-staged"));
        assert!(unstaged_patch.contains("+unstaged"));
        let phrase_diff = file_diff(&path, b"new.txt", StatusGroup::Unstaged).unwrap();
        assert!(matches!(phrase_diff.kind, FileDiffKind::Text));

        let untracked_diff = file_diff(&path, b"glob[1].txt", StatusGroup::Unstaged).unwrap();
        assert!(untracked_diff.patch.unwrap().contains("+literal"));
        let staged = stage_status_path(&path, b"glob[1].txt").unwrap();
        assert!(
            staged
                .staged
                .iter()
                .any(|entry| entry.path == "glob[1].txt")
        );
        assert!(!staged.staged.iter().any(|entry| entry.path == "glob1.txt"));
        assert!(
            staged
                .unstaged
                .iter()
                .any(|entry| entry.path == "glob1.txt")
        );
        assert!(staged.unstaged.iter().any(|entry| entry.path == "new.txt"));
        assert!(stage_status_path(&path, b"glob*").is_err());
        fs::write(path.join("binary.dat"), [0, 1, 2, 3]).unwrap();
        let binary_diff = file_diff(&path, b"binary.dat", StatusGroup::Unstaged).unwrap();
        assert!(matches!(binary_diff.kind, FileDiffKind::Binary));
        assert!(binary_diff.patch.is_none());
        assert!(file_diff(&path, b"glob*", StatusGroup::Unstaged).is_err());
        fs::write(
            path.join("large.txt"),
            vec![b'x'; MAX_GIT_STDOUT_BYTES + 32],
        )
        .unwrap();
        assert!(file_diff(&path, b"large.txt", StatusGroup::Unstaged).is_err());

        let unstaged = unstage_status_path(&path, b"glob[1].txt").unwrap();
        assert!(
            !unstaged
                .staged
                .iter()
                .any(|entry| entry.path == "glob[1].txt")
        );
        assert!(
            unstaged
                .unstaged
                .iter()
                .any(|entry| entry.path == "glob[1].txt")
        );
        assert!(unstage_status_path(&path, b"glob*").is_err());

        run_git(&["add", "tracked.txt"]);
        fs::remove_file(path.join("tracked.txt")).unwrap();
        let status = stage_status_path(&path, b"tracked.txt").unwrap();
        assert!(
            status
                .staged
                .iter()
                .any(|entry| { entry.path == "tracked.txt" && entry.kind == StatusKind::Removed })
        );

        let head = Command::new("git")
            .arg("-C")
            .arg(&path)
            .args(["rev-parse", "HEAD"])
            .output()
            .unwrap();
        assert!(head.status.success());
        let cacheinfo = format!(
            "160000,{},submodule",
            String::from_utf8_lossy(&head.stdout).trim()
        );
        run_git(&["update-index", "--add", "--cacheinfo", &cacheinfo]);
        assert!(is_gitlink(&path, b"submodule").unwrap());
        assert!(!is_gitlink(&path, b"submodule-other").unwrap());
        let _ = fs::remove_dir_all(&path);
    }

    #[test]
    fn unstages_a_new_file_without_a_head_and_keeps_worktree_content() {
        use std::{
            fs,
            process::Command,
            time::{SystemTime, UNIX_EPOCH},
        };

        let path = std::env::temp_dir().join(format!(
            "gitmiro-unborn-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&path).unwrap();
        let run_git = |args: &[&str]| {
            let status = Command::new("git")
                .arg("-C")
                .arg(&path)
                .args(args)
                .status()
                .unwrap();
            assert!(status.success(), "git {args:?} failed");
        };
        run_git(&["init", "--quiet"]);
        fs::write(path.join("new.txt"), "staged\n").unwrap();
        run_git(&["add", "new.txt"]);
        fs::write(path.join("new.txt"), "keep this worktree content\n").unwrap();
        let staged_diff = file_diff(&path, b"new.txt", StatusGroup::Staged).unwrap();
        assert!(staged_diff.patch.unwrap().contains("+staged"));

        let status = unstage_status_path(&path, b"new.txt").unwrap();

        assert!(status.staged.is_empty());
        assert!(status.unstaged.iter().any(|entry| entry.path == "new.txt"));
        assert_eq!(
            fs::read_to_string(path.join("new.txt")).unwrap(),
            "keep this worktree content\n"
        );
        let _ = fs::remove_dir_all(&path);
    }

    #[test]
    fn resolves_conflicts_by_exact_requested_side() {
        use std::{
            fs,
            process::Command,
            time::{SystemTime, UNIX_EPOCH},
        };

        let path = std::env::temp_dir().join(format!(
            "gitmiro-conflict-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&path).unwrap();
        let run_git = |args: &[&str]| {
            let status = Command::new("git")
                .arg("-C")
                .arg(&path)
                .args(args)
                .status()
                .unwrap();
            assert!(status.success(), "git {args:?} failed");
        };
        run_git(&["init", "--quiet"]);
        run_git(&["config", "user.name", "GitMiro Test"]);
        run_git(&["config", "user.email", "gitmiro-test@example.invalid"]);
        run_git(&["config", "commit.gpgsign", "false"]);
        run_git(&["config", "core.autocrlf", "false"]);
        run_git(&["config", "core.hooksPath", ".git/gitmiro-test-hooks"]);
        fs::create_dir(path.join(".git/gitmiro-test-hooks")).unwrap();
        fs::write(path.join("conflict[1].txt"), "base\n").unwrap();
        fs::write(path.join("delete.txt"), "base\n").unwrap();
        fs::write(path.join("invalid.txt"), b"base\n").unwrap();
        fs::write(path.join("large.txt"), b"base\n").unwrap();
        run_git(&["add", "--all"]);
        run_git(&["commit", "--quiet", "-m", "base"]);
        run_git(&["branch", "current"]);
        run_git(&["checkout", "--quiet", "-b", "incoming"]);
        fs::write(path.join("conflict[1].txt"), "incoming\n").unwrap();
        fs::write(path.join("invalid.txt"), b"incoming-\xff\n").unwrap();
        fs::write(
            path.join("large.txt"),
            "incoming\n".repeat(MAX_GIT_STDOUT_BYTES / 9 + 2),
        )
        .unwrap();
        fs::remove_file(path.join("delete.txt")).unwrap();
        run_git(&["add", "--all"]);
        run_git(&["commit", "--quiet", "-m", "incoming"]);
        run_git(&["checkout", "--quiet", "current"]);
        fs::write(path.join("conflict[1].txt"), "current\n").unwrap();
        fs::write(path.join("invalid.txt"), b"current-\xff\n").unwrap();
        fs::write(
            path.join("large.txt"),
            "current\n".repeat(MAX_GIT_STDOUT_BYTES / 8 + 2),
        )
        .unwrap();
        fs::write(path.join("delete.txt"), "current\n").unwrap();
        run_git(&["add", "--all"]);
        run_git(&["commit", "--quiet", "-m", "current"]);
        let merge = Command::new("git")
            .arg("-C")
            .arg(&path)
            .args(["merge", "--no-edit", "incoming"])
            .status()
            .unwrap();
        assert!(!merge.success(), "merge should create conflicts");

        let diff = file_diff(&path, b"conflict[1].txt", StatusGroup::Unstaged).unwrap();
        assert!(matches!(diff.kind, FileDiffKind::Conflict));
        assert_eq!(diff.current.unwrap().content.as_deref(), Some("current\n"));
        assert_eq!(
            diff.incoming.unwrap().content.as_deref(),
            Some("incoming\n")
        );
        let diff = file_diff(&path, b"delete.txt", StatusGroup::Unstaged).unwrap();
        assert!(matches!(
            diff.incoming.unwrap().kind,
            ConflictVersionKind::Deleted
        ));
        let diff = file_diff(&path, b"invalid.txt", StatusGroup::Unstaged).unwrap();
        let current = diff.current.unwrap();
        assert!(matches!(current.kind, ConflictVersionKind::Text));
        assert!(current.content.unwrap().contains('\u{fffd}'));
        let diff = file_diff(&path, b"large.txt", StatusGroup::Unstaged).unwrap();
        assert!(matches!(
            diff.current.unwrap().kind,
            ConflictVersionKind::TooLarge
        ));
        assert!(matches!(
            diff.incoming.unwrap().kind,
            ConflictVersionKind::TooLarge
        ));

        let status =
            resolve_conflict_side(&path, b"conflict[1].txt", ConflictSide::Current).unwrap();
        assert!(!status.unstaged.iter().any(|entry| {
            entry.kind == StatusKind::Conflicting && entry.path_bytes == b"conflict[1].txt"
        }));
        assert!(
            !status
                .staged
                .iter()
                .chain(&status.unstaged)
                .any(|entry| entry.path_bytes == b"conflict[1].txt")
        );
        assert_eq!(
            fs::read_to_string(path.join("conflict[1].txt")).unwrap(),
            "current\n"
        );

        let status = resolve_conflict_side(&path, b"delete.txt", ConflictSide::Incoming).unwrap();
        assert!(!status.unstaged.iter().any(|entry| {
            entry.kind == StatusKind::Conflicting && entry.path_bytes == b"delete.txt"
        }));
        assert!(
            status
                .staged
                .iter()
                .any(|entry| entry.path == "delete.txt" && entry.kind == StatusKind::Removed)
        );
        assert!(!path.join("delete.txt").exists());
        assert!(resolve_conflict_side(&path, b"conflict[1].txt", ConflictSide::Incoming).is_err());
        let _ = fs::remove_dir_all(&path);
    }

    #[test]
    fn reports_a_clear_error_for_a_directory_without_a_git_repository() {
        use std::{
            fs,
            time::{SystemTime, UNIX_EPOCH},
        };

        let path = std::env::temp_dir().join(format!(
            "gitmiro-not-a-repository-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&path).unwrap();

        let result = repository_root(&path);

        let _ = fs::remove_dir_all(&path);
        let error = result.unwrap_err();
        assert_eq!(
            error,
            "Failed to open repository, could not find a repository in the specified path"
        );
    }

    #[cfg(unix)]
    #[test]
    fn kills_the_whole_process_group_of_a_clone() {
        use super::kill_process_tree;
        use std::io::{BufRead, BufReader};
        use std::os::unix::process::CommandExt;
        use std::process::{Command, Stdio};

        // Like `run_clone`: a group of its own, with a grandchild (a transport, an index-pack) in it.
        let mut child = Command::new("sh")
            .args(["-c", "sleep 60 & echo $!; wait"])
            .process_group(0)
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut grandchild = String::new();
        BufReader::new(child.stdout.take().unwrap())
            .read_line(&mut grandchild)
            .unwrap();
        let pid = grandchild.trim();
        kill_process_tree(&mut child);
        child.wait().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(300)); // until the kill lands
        // Dead means gone or a zombie: where PID 1 does not reap orphans (a container without `--init`), the killed
        // grandchild stays a zombie, which `kill -0` would still report.
        let state = String::from_utf8_lossy(
            &Command::new("ps")
                .args(["-o", "stat=", "-p", pid])
                .output()
                .unwrap()
                .stdout,
        )
        .trim()
        .to_owned();
        assert!(
            state.is_empty() || state.starts_with('Z'),
            "grandchild {pid} survived ({state})"
        );
    }

    #[cfg(windows)]
    #[test]
    fn drains_both_child_pipes_before_waiting_for_exit() {
        use super::{Collect, MAX_GIT_STDERR_BYTES, collect_output};
        use std::process::{Command, Stdio};

        let mut child = Command::new("powershell")
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "[Console]::Out.Write('o' * 131072); [Console]::Error.Write('e' * 65536)",
            ])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let (output, _) = collect_output(&mut child, Collect::default()).unwrap();

        assert!(output.status.success());
        assert_eq!(output.stdout.len(), 131072);
        assert_eq!(
            output.stderr.len(),
            MAX_GIT_STDERR_BYTES + b"\n[Git error output truncated]".len()
        );
    }

    #[test]
    fn parses_nul_delimited_git_log_records() {
        let output = format!(
            "abc123\0parent123 parent456\0subject\u{1f}value\0Pierre\0{date}\0\ndef456\0\0Second\0Ada\0{date}\0\n",
            date = "2026-11-04T10:00:00+01:00"
        );
        let commits = parse_commits(&output);

        assert_eq!(commits.len(), 2);
        assert_eq!(commits[0].id, "abc123");
        assert_eq!(commits[0].parents, ["parent123", "parent456"]);
        assert_eq!(commits[0].subject, "subject\u{1f}value");
        assert_eq!(commits[0].author, "Pierre");
        assert_eq!(commits[0].date, "2026-11-04T10:00:00+01:00");
        assert_eq!(commits[1].id, "def456");
        assert_eq!(commits[1].author, "Ada");
    }

    #[test]
    fn lays_out_merge_lanes_and_preserves_lane_state_across_pages() {
        let commit = |id: &str, parents: &[&str]| Commit {
            id: id.to_owned(),
            subject: String::new(),
            author: String::new(),
            date: String::new(),
            parents: parents.iter().map(|parent| (*parent).to_owned()).collect(),
            lane: 0,
            passing_lanes: Vec::new(),
            merging_lanes: Vec::new(),
            forking_off_lanes: Vec::new(),
            child_count: 0,
            references: Vec::new(),
        };

        let first_page = page_commits(
            vec![commit("merge", &["left", "right"])],
            GraphState::default(),
        );

        assert_eq!(first_page.commits[0].lane, 0);
        assert_eq!(first_page.commits[0].merging_lanes, [1]);
        assert_eq!(first_page.graph_state.get(&0).unwrap(), "left");
        assert_eq!(first_page.graph_state.get(&1).unwrap(), "right");

        let second_page = page_commits(
            vec![commit("left", &["right"]), commit("right", &[])],
            first_page.graph_state,
        );

        assert_eq!(second_page.commits[0].passing_lanes, [1]);
        assert_eq!(second_page.commits[1].child_count, 2);
        assert_eq!(second_page.commits[1].forking_off_lanes, [1]);
    }

    #[test]
    fn paginates_commits_without_dropping_the_next_page_marker() {
        let commits = |count| {
            (0..count)
                .map(|id| Commit {
                    id: id.to_string(),
                    subject: String::new(),
                    author: String::new(),
                    date: String::new(),
                    parents: Vec::new(),
                    lane: 0,
                    passing_lanes: Vec::new(),
                    merging_lanes: Vec::new(),
                    forking_off_lanes: Vec::new(),
                    child_count: 0,
                    references: Vec::new(),
                })
                .collect()
        };

        let page = page_commits(commits(COMMIT_PAGE_SIZE + 1), GraphState::default());

        assert_eq!(page.commits.len(), COMMIT_PAGE_SIZE);
        assert!(page.has_more_commits);
        assert!(!page_commits(commits(COMMIT_PAGE_SIZE), GraphState::default()).has_more_commits);
    }

    #[test]
    fn pagination_only_accepts_full_commit_ids() {
        assert!(is_object_id(&"a".repeat(40)));
        assert!(is_object_id(&"a".repeat(64)));
        assert!(!is_object_id("HEAD~1"));
        assert!(!is_object_id(&"g".repeat(40)));
    }

    #[test]
    fn rejects_invalid_graph_cursors_before_git_is_called() {
        let mut state = GraphState::default();
        state.insert(usize::MAX, "a".repeat(40));
        assert_eq!(
            validate_graph_state(&state).unwrap_err(),
            "Invalid commit graph cursor"
        );

        state.clear();
        state.insert(0, "invalid".to_owned());
        assert_eq!(
            validate_graph_state(&state).unwrap_err(),
            "Invalid commit graph cursor"
        );
    }

    #[test]
    fn pagination_stays_on_the_head_captured_when_repository_opens() {
        use std::{
            fs,
            process::Command,
            time::{SystemTime, UNIX_EPOCH},
        };

        let path = std::env::temp_dir().join(format!(
            "gitmiro-pinned-history-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&path).unwrap();
        let run_git = |args: &[&str]| {
            let status = Command::new("git")
                .arg("-C")
                .arg(&path)
                .args(args)
                .status()
                .unwrap();
            assert!(status.success());
        };
        run_git(&["init", "--quiet"]);
        run_git(&["config", "user.name", "GitMiro Test"]);
        run_git(&["config", "user.email", "gitmiro-test@example.invalid"]);
        run_git(&["commit", "--allow-empty", "-m", "initial", "--quiet"]);
        let initial_head = history_head(&path).unwrap().unwrap();
        run_git(&["commit", "--allow-empty", "-m", "later", "--quiet"]);

        let refs = super::HistoryRefs {
            tips: vec![initial_head],
            references: Vec::new(),
        };
        let page = commit_page(&path, &refs, 0, GraphState::default()).unwrap();

        let _ = fs::remove_dir_all(&path);
        assert_eq!(page.commits.len(), 1);
        assert_eq!(page.commits[0].subject, "initial");
    }

    #[test]
    fn history_includes_unmerged_branches_and_peels_annotated_tags() {
        use std::{
            fs,
            process::Command,
            time::{SystemTime, UNIX_EPOCH},
        };

        let path = std::env::temp_dir().join(format!(
            "gitmiro-history-refs-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&path).unwrap();
        let run_git = |args: &[&str]| {
            let status = Command::new("git")
                .arg("-C")
                .arg(&path)
                .args(args)
                .status()
                .unwrap();
            assert!(status.success(), "git {args:?} failed");
        };
        run_git(&["init", "--quiet", "--initial-branch=main"]);
        run_git(&["config", "user.name", "GitMiro Test"]);
        run_git(&["config", "user.email", "gitmiro-test@example.invalid"]);
        run_git(&["commit", "--allow-empty", "-m", "base", "--quiet"]);
        run_git(&["checkout", "--quiet", "-b", "feature"]);
        run_git(&["commit", "--allow-empty", "-m", "feature", "--quiet"]);
        run_git(&["tag", "-a", "feature-release", "-m", "feature release"]);
        run_git(&["checkout", "--quiet", "main"]);
        run_git(&["commit", "--allow-empty", "-m", "main", "--quiet"]);

        let head = history_head(&path).unwrap().unwrap();
        let refs = history_refs(&path, Some(&head)).unwrap();
        let page = commit_page(&path, &refs, 0, GraphState::default()).unwrap();
        let subjects = page
            .commits
            .iter()
            .map(|commit| commit.subject.as_str())
            .collect::<Vec<_>>();

        let _ = fs::remove_dir_all(&path);
        assert!(subjects.contains(&"main"));
        assert!(subjects.contains(&"feature"));
        assert!(subjects.contains(&"base"));
        assert_eq!(refs.tips.len(), 2);
        assert!(
            refs.references
                .iter()
                .any(|reference| reference.name == "feature-release"
                    && reference.kind == super::ReferenceKind::Tag)
        );
        assert!(
            page.commits
                .iter()
                .find(|commit| commit.subject == "feature")
                .unwrap()
                .references
                .iter()
                .any(|reference| reference.name == "feature"
                    && reference.kind == super::ReferenceKind::Local)
        );
    }

    #[test]
    fn unborn_branch_is_not_reported_as_detached_head() {
        use std::{
            fs,
            process::Command,
            time::{SystemTime, UNIX_EPOCH},
        };

        let path = std::env::temp_dir().join(format!(
            "gitmiro-unborn-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&path).unwrap();
        let init = Command::new("git")
            .args(["init", "--quiet"])
            .arg(&path)
            .status()
            .unwrap();
        assert!(init.success());

        let branch = current_branch(&path).unwrap();
        let _ = fs::remove_dir_all(&path);
        assert_ne!(branch, "Detached HEAD");
    }
}

#[cfg(test)]
mod test_dirs {
    use std::{
        fs,
        path::PathBuf,
        sync::atomic::{AtomicUsize, Ordering},
    };

    static NEXT: AtomicUsize = AtomicUsize::new(0);

    /// A fresh directory under the system temporary directory, removed on drop.
    pub(crate) struct TempDir(pub(crate) PathBuf);

    impl TempDir {
        pub(crate) fn new(label: &str) -> Self {
            let path = std::env::temp_dir().join(format!(
                "gitmiro-{label}-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    /// Writes a file whose name is not UTF-8 (GM-105). `false` only when the file system refuses such a name with
    /// EILSEQ, as APFS does on macOS: the caller then prints a `skipped:` line and returns, which validates nothing.
    /// Any other error fails the test.
    #[cfg(unix)]
    pub(crate) fn write_non_utf8(path: &std::path::Path, contents: &str) -> bool {
        // EILSEQ, "Illegal byte sequence": 92 on macOS, 84 on Linux. Not mapped on other systems: any error fails.
        const EILSEQ: Option<i32> = if cfg!(target_os = "macos") {
            Some(92)
        } else if cfg!(target_os = "linux") {
            Some(84)
        } else {
            None
        };
        match fs::write(path, contents) {
            Ok(()) => true,
            Err(error) if EILSEQ.is_some() && error.raw_os_error() == EILSEQ => {
                eprintln!(
                    "skipped: the file system refuses the non-UTF-8 name {} ({error})",
                    path.display()
                );
                false
            }
            Err(error) => panic!("could not write {}: {error}", path.display()),
        }
    }
}

#[cfg(test)]
mod regression_tests {
    //! GM-67 regression tests. Each one reproduces a defect on a throwaway repository.
    use super::test_dirs::TempDir;
    use super::{
        AppState, Collect, ConflictSide, StatusGroup, StatusKind, Stop, collect_output,
        commit_changes, commit_message_metadata, commit_page, file_diff, git_command, history_refs,
        no_repository_switch_running, repository_root, repository_status, resolve_conflict_side,
        write_commit_message,
    };
    use std::{
        fs,
        path::{Path, PathBuf},
        process::{Output, Stdio},
        time::Duration,
    };

    /// Runs Git in `dir` and requires it to succeed.
    pub(super) fn git_in(dir: &Path, args: &[&str]) -> Output {
        let output = git_command()
            .arg("-C")
            .arg(dir)
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "git {args:?}: {}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        output
    }

    pub(super) struct TempRepo {
        pub(super) path: PathBuf,
        _dir: TempDir,
    }

    impl TempRepo {
        pub(super) fn new() -> Self {
            let dir = TempDir::new("gm67");
            let repo = Self {
                path: dir.0.clone(),
                _dir: dir,
            };
            repo.git(&["init", "--quiet", "-b", "main"]);
            for (key, value) in [
                ("user.name", "GitMiro Test"),
                ("user.email", "gitmiro-test@example.invalid"),
                ("commit.gpgsign", "false"),
                ("core.autocrlf", "false"),
            ] {
                repo.git(&["config", key, value]);
            }
            repo
        }

        pub(super) fn run(&self, args: &[&str]) -> Output {
            git_command()
                .arg("-C")
                .arg(&self.path)
                .args(args)
                .output()
                .unwrap()
        }

        pub(super) fn git(&self, args: &[&str]) -> Output {
            git_in(&self.path, args)
        }

        pub(super) fn text(&self, args: &[&str]) -> String {
            String::from_utf8(self.git(args).stdout)
                .unwrap()
                .trim()
                .to_owned()
        }

        pub(super) fn write(&self, name: &str, contents: &str) {
            fs::write(self.path.join(name), contents).unwrap();
        }

        /// Writes a script (hook, fake gpg) that Git can execute on every platform.
        fn write_executable(&self, relative: &str, contents: &str) {
            let path = self.path.join(relative);
            fs::write(&path, contents).unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
            }
        }

        pub(super) fn commit_file(&self, name: &str, contents: &str, message: &str) {
            self.write(name, contents);
            self.git(&["add", name]);
            self.git(&["commit", "--quiet", "-m", message]);
        }
    }

    #[test]
    fn commits_a_merge_whose_resolved_index_equals_head() {
        let repo = TempRepo::new();
        repo.commit_file("file.txt", "base\n", "base");
        repo.git(&["checkout", "--quiet", "-b", "side"]);
        repo.commit_file("file.txt", "changed\n", "side change");
        repo.git(&["checkout", "--quiet", "main"]);
        repo.commit_file("file.txt", "changed\n", "same change on main");
        repo.git(&["merge", "--no-commit", "--no-ff", "side"]);

        let status = repository_status(&repo.path).unwrap();
        assert!(status.staged.is_empty() && status.unstaged.is_empty());
        assert!(status.merging);

        commit_changes(&repo.path, "Merge side", false, None, false).unwrap();

        let parents = repo.text(&["rev-list", "--parents", "-n", "1", "HEAD"]);
        assert_eq!(parents.split(' ').count(), 3, "HEAD must be a merge commit");
        assert!(!repository_status(&repo.path).unwrap().merging);
    }

    #[test]
    fn a_clean_non_merge_state_still_refuses_an_empty_commit() {
        let repo = TempRepo::new();
        repo.commit_file("file.txt", "base\n", "base");

        assert_eq!(
            commit_changes(&repo.path, "nothing", false, None, false).err(),
            Some("Stage changes before committing".to_owned())
        );
    }

    #[test]
    fn reads_the_identity_from_included_config_files() {
        let repo = TempRepo::new();
        repo.git(&["config", "--unset", "user.name"]);
        repo.git(&["config", "--unset", "user.email"]);
        fs::write(
            repo.path.join(".git/identity.inc"),
            "[user]\n\tname = Included Author\n\temail = included@example.invalid\n",
        )
        .unwrap();
        repo.git(&["config", "include.path", "identity.inc"]);

        let identity = commit_message_metadata(&repo.path).unwrap().local_identity;

        assert_eq!(identity.name.as_deref(), Some("Included Author"));
        assert_eq!(identity.email.as_deref(), Some("included@example.invalid"));
    }

    #[test]
    fn a_non_utf8_commit_draft_does_not_block_opening() {
        let repo = TempRepo::new();
        repo.commit_file("file.txt", "base\n", "base");
        // Latin-1 "caf\xe9" as written by another tool.
        fs::write(repo.path.join(".git/COMMIT_EDITMSG"), b"WIP caf\xe9\n").unwrap();

        let metadata = commit_message_metadata(&repo.path).unwrap();

        assert!(
            metadata.draft.starts_with("WIP caf"),
            "{:?}",
            metadata.draft
        );
    }

    #[test]
    fn a_terminal_commit_does_not_leave_a_stale_draft() {
        let repo = TempRepo::new();
        repo.commit_file("file.txt", "base\n", "committed in a terminal");
        assert_eq!(commit_message_metadata(&repo.path).unwrap().draft, "");

        write_commit_message(&repo.path, "work in progress").unwrap();
        assert_eq!(
            commit_message_metadata(&repo.path).unwrap().draft,
            "work in progress"
        );
    }

    #[test]
    fn resolves_a_both_deleted_conflict() {
        let repo = TempRepo::new();
        let body = (0..20).map(|n| format!("line {n}\n")).collect::<String>();
        repo.commit_file("d.txt", &body, "base");
        repo.git(&["checkout", "--quiet", "-b", "left"]);
        repo.git(&["mv", "d.txt", "left.txt"]);
        repo.git(&["commit", "--quiet", "-m", "rename left"]);
        repo.git(&["checkout", "--quiet", "-b", "right", "main"]);
        repo.git(&["mv", "d.txt", "right.txt"]);
        repo.git(&["commit", "--quiet", "-m", "rename right"]);
        repo.git(&["checkout", "--quiet", "left"]);
        assert!(!repo.run(&["merge", "right"]).status.success());

        let status = repository_status(&repo.path).unwrap();
        let both_deleted = status
            .unstaged
            .iter()
            .find(|entry| entry.path == "d.txt")
            .expect("d.txt must be reported as a conflict");
        assert_eq!(both_deleted.kind, StatusKind::Conflicting);

        let diff = file_diff(&repo.path, b"d.txt", StatusGroup::Unstaged).unwrap();
        assert!(diff.current.is_some() && diff.incoming.is_some());

        let after = resolve_conflict_side(&repo.path, b"d.txt", ConflictSide::Current).unwrap();
        assert!(after.unstaged.iter().all(|entry| entry.path != "d.txt"));
        assert!(
            repo.text(&["ls-files", "--unmerged", "--", "d.txt"])
                .is_empty()
        );
    }

    #[test]
    fn opens_a_repository_with_thousands_of_long_references() {
        let repo = TempRepo::new();
        repo.commit_file("file.txt", "base\n", "base");
        let head = repo.text(&["rev-parse", "HEAD"]);
        let updates = (0..3500)
            .map(|n| format!("create refs/tags/release-candidate-{n:0>90} {head}\n"))
            .collect::<String>();
        let mut child = git_command()
            .arg("-C")
            .arg(&repo.path)
            .args(["update-ref", "--stdin"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let (output, _) = collect_output(
            &mut child,
            Collect {
                input: Some(updates.as_bytes()),
                ..Collect::default()
            },
        )
        .unwrap();
        assert!(output.status.success());

        let refs = history_refs(&repo.path, Some(&head)).unwrap();
        assert_eq!(refs.references.len(), 3501, "3500 tags plus main");
        let page = commit_page(&repo.path, &refs, 0, Default::default()).unwrap();
        assert_eq!(page.commits.len(), 1);
        assert_eq!(page.commits[0].references.len(), 3501);
    }

    #[test]
    fn stops_a_git_process_that_never_finishes() {
        let repo = TempRepo::new();
        // Waits for stdin, which stays open: stands in for a credential prompt or a stuck hook.
        let mut child = git_command()
            .arg("-C")
            .arg(&repo.path)
            .args(["hash-object", "--stdin"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();

        let error = collect_output(
            &mut child,
            Collect {
                stop: Stop::After(Duration::from_millis(300)),
                ..Collect::default()
            },
        )
        .unwrap_err();

        assert!(error.contains("did not finish"), "{error}");
    }

    #[test]
    fn never_runs_a_repository_configured_fsmonitor_command() {
        let repo = TempRepo::new();
        repo.commit_file("file.txt", "base\n", "base");
        repo.git(&[
            "config",
            "core.fsmonitor",
            "echo ran > fsmonitor-marker.txt",
        ]);
        let marker = repo.path.join("fsmonitor-marker.txt");

        repository_status(&repo.path).unwrap();

        assert!(!marker.exists(), "core.fsmonitor command was executed");
    }

    #[test]
    fn only_the_opened_repository_is_accepted_by_commands() {
        let opened = TempRepo::new();
        let other = TempRepo::new();
        let state = AppState::default();
        let opened_path = opened.path.to_str().unwrap();
        let other_path = other.path.to_str().unwrap();

        assert!(state.open_root(opened_path).is_err(), "nothing is open yet");
        *state.0.open_root.lock().unwrap() = Some(repository_root(Path::new(opened_path)).unwrap());

        assert!(state.open_root(opened_path).is_ok());
        assert!(state.open_root(other_path).is_err());
        assert!(state.open_root("Z:/does/not/exist").is_err());
    }

    #[test]
    fn repository_cannot_switch_while_pull_or_push_runs() {
        let state = AppState::default();
        let pull = state.0.fetches.start_pull("pull-op").unwrap();
        assert!(
            no_repository_switch_running(&state)
                .unwrap_err()
                .contains("pull is running")
        );
        drop(pull);
        assert!(no_repository_switch_running(&state).is_ok());

        let push = state.0.fetches.start_push("push-op").unwrap();
        assert!(
            no_repository_switch_running(&state)
                .unwrap_err()
                .contains("push is running")
        );
        drop(push);
        assert!(no_repository_switch_running(&state).is_ok());
    }

    /// GM-103: `checkout_tag_confirmed` runs `no_pull_running` (in `in_open_repository`) then `no_fetch_running`.
    #[test]
    fn tag_checkout_is_refused_while_a_fetch_pull_or_push_runs() {
        let state = AppState::default();
        let guards = |state: &AppState| {
            crate::no_pull_running(state).and_then(|()| crate::no_fetch_running(state))
        };
        assert!(guards(&state).is_ok());
        let fetch = state.0.fetches.start("fetch-op").unwrap();
        assert!(guards(&state).unwrap_err().contains("fetch is running"));
        drop(fetch);
        let pull = state.0.fetches.start_pull("pull-op").unwrap();
        assert!(guards(&state).unwrap_err().contains("pull is running"));
        drop(pull);
        let push = state.0.fetches.start_push("push-op").unwrap();
        assert!(guards(&state).unwrap_err().contains("push is running"));
        drop(push);
        assert!(guards(&state).is_ok());
    }

    #[test]
    fn a_hook_rejecting_a_large_message_still_reports_its_own_output() {
        let repo = TempRepo::new();
        fs::create_dir(repo.path.join("hooks")).unwrap();
        repo.write_executable(
            "hooks/pre-commit",
            "#!/bin/sh
echo 'HOOK REJECTED' >&2
exit 1
",
        );
        repo.git(&["config", "core.hooksPath", "hooks"]);
        repo.write(
            "staged.txt",
            "staged
",
        );
        repo.git(&["add", "staged.txt"]);
        // Far larger than a pipe buffer: Git exits before reading it, which used to surface as a BrokenPipe error.
        let message = "long line of commit message
"
        .repeat(10_000);

        let error = commit_changes(&repo.path, &message, false, None, false)
            .err()
            .expect("the hook must reject the commit");

        assert!(error.contains("HOOK REJECTED"), "{error}");
    }

    #[cfg(windows)]
    #[test]
    fn a_timeout_stops_processes_started_by_git() {
        // cmd.exe stands in for a hook shell: a plain Child::kill leaves its ping.exe child running.
        // A payload size derived from the test process id makes the command line unique, so a concurrent run
        // (another worktree, another agent) is never mistaken for a survivor.
        let size = 1000 + std::process::id() % 60000;
        let mut child = std::process::Command::new("cmd")
            .args(["/c", &format!("ping -n 47 -l {size} 127.0.0.2")])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();

        collect_output(
            &mut child,
            Collect {
                stop: Stop::After(Duration::from_millis(1500)),
                ..Collect::default()
            },
        )
        .unwrap_err();

        let query = format!(
            "(Get-CimInstance Win32_Process -Filter \"Name='PING.EXE'\" | Where-Object {{ $_.CommandLine -like '*-l {size} 127.0.0.2*' }}).ProcessId"
        );
        let output = std::process::Command::new("powershell")
            .args(["-NoProfile", "-Command", &query])
            .output()
            .unwrap();
        let survivors = String::from_utf8_lossy(&output.stdout).trim().to_owned();
        for pid in survivors.lines() {
            // Never leave a stray process behind, even when the assertion below fails.
            let _ = std::process::Command::new("taskkill")
                .args(["/PID", pid.trim(), "/F"])
                .output();
        }
        assert!(
            survivors.is_empty(),
            "ping.exe survived the kill: {survivors}"
        );
    }

    #[test]
    fn never_runs_a_repository_configured_signature_program() {
        let repo = TempRepo::new();
        repo.commit_file(
            "file.txt", "base
", "base",
        );
        // Turn HEAD into a commit carrying a (fake) gpgsig header.
        let tree = repo.text(&["rev-parse", "HEAD^{tree}"]);
        let commit = format!(
            "tree {tree}
author A <a@b.c> 1700000000 +0000
committer A <a@b.c> 1700000000 +0000
gpgsig -----BEGIN PGP SIGNATURE-----
 
 fake
 -----END PGP SIGNATURE-----

signed
"
        );
        let commit_file = repo.path.join(".git/signed-commit.txt");
        fs::write(&commit_file, commit).unwrap();
        let id = repo.text(&[
            "hash-object",
            "-t",
            "commit",
            "-w",
            commit_file.to_str().unwrap(),
        ]);
        repo.git(&["update-ref", "refs/heads/main", &id]);
        let marker = repo.path.join(".git/gpg-marker.txt");
        let slashed = |path: &Path| {
            path.to_string_lossy()
                .replace(std::path::MAIN_SEPARATOR, "/")
        };
        repo.write_executable(
            ".git/fake-gpg",
            &format!(
                "#!/bin/sh
echo ran > \"{}\"
exit 1
",
                slashed(&marker)
            ),
        );
        repo.git(&["config", "log.showSignature", "true"]);
        repo.git(&[
            "config",
            "gpg.program",
            &slashed(&repo.path.join(".git/fake-gpg")),
        ]);

        // Precondition: the plain Git CLI does run the program.
        std::process::Command::new("git")
            .arg("-C")
            .arg(&repo.path)
            .args(["log", "-1"])
            .output()
            .unwrap();
        assert!(
            marker.exists(),
            "precondition: Git must run gpg.program here"
        );
        fs::remove_file(&marker).unwrap();

        commit_message_metadata(&repo.path).unwrap();
        let refs = history_refs(&repo.path, None).unwrap();
        commit_page(&repo.path, &refs, 0, Default::default()).unwrap();

        assert!(
            !marker.exists(),
            "gpg.program was executed while reading history"
        );
    }

    #[test]
    fn a_commit_does_not_wait_for_a_process_its_hook_left_running() {
        let repo = TempRepo::new();
        fs::create_dir(repo.path.join("hooks")).unwrap();
        // The background process inherits Git's pipes and outlives it.
        repo.write_executable(
            "hooks/pre-commit",
            "#!/bin/sh
sleep 25 &
exit 0
",
        );
        repo.git(&["config", "core.hooksPath", "hooks"]);
        repo.write(
            "staged.txt",
            "staged
",
        );
        repo.git(&["add", "staged.txt"]);
        let started = std::time::Instant::now();

        commit_changes(&repo.path, "committed", false, None, false).unwrap();

        assert!(
            started.elapsed() < Duration::from_secs(15),
            "waited {:?} for the hook's background process",
            started.elapsed()
        );
        assert_eq!(repo.text(&["log", "-1", "--format=%s"]), "committed");
    }
}

#[cfg(test)]
mod clone_tests {
    //! GM-70 and GM-71: clones from throwaway repositories and from local HTTP servers, never from the network.
    use super::regression_tests::{TempRepo, git_in};
    use super::test_dirs::TempDir;
    use super::{
        GIT_CLONE_STALL_TIMEOUT, clone_repository_to, git_command, redact_url_credentials,
        run_clone, validate_clone_source,
    };
    use std::{
        fs,
        io::{Read, Write},
        net::TcpListener,
        path::{Path, PathBuf},
        process::Command,
        sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        },
        thread,
        time::{Duration, Instant},
    };

    /// No credential helper or askpass program: the machine's credential manager, or the askpass an IDE terminal
    /// exports (GIT_ASKPASS), would open a sign-in window or wait for one for the test servers.
    pub(super) fn git_without_credential_helpers() -> Command {
        let mut command = git_command();
        command
            .args(["-c", "credential.helper=", "-c", "core.askPass="])
            .env_remove("GIT_ASKPASS")
            .env_remove("SSH_ASKPASS");
        command
    }

    fn clone(source: &str, destination: &Path) -> Result<(), String> {
        clone_repository_to(
            git_without_credential_helpers(),
            source,
            destination,
            GIT_CLONE_STALL_TIMEOUT,
            &AtomicBool::new(false),
        )
    }

    fn head(dir: &Path) -> String {
        String::from_utf8(git_in(dir, &["rev-parse", "HEAD"]).stdout)
            .unwrap()
            .trim()
            .to_owned()
    }

    /// A bare repository with one commit, in a folder whose name has spaces and non-ASCII characters.
    fn bare_source(temp: &TempDir) -> PathBuf {
        let work = TempRepo::new();
        work.write("file.txt", "cloned\n");
        work.git(&["add", "file.txt"]);
        work.git(&["commit", "--quiet", "-m", "first"]);
        let bare = temp.0.join("source été 日本.git");
        git_in(
            &temp.0,
            &[
                "clone",
                "--quiet",
                "--bare",
                "--",
                work.path.to_str().unwrap(),
                bare.to_str().unwrap(),
            ],
        );
        bare
    }

    /// Answers every request with `response`, or holds the connection open when it is `None`.
    pub(super) fn local_server(response: Option<&'static str>) -> u16 {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        thread::spawn(move || {
            let mut held = Vec::new();
            for mut stream in listener.incoming().flatten() {
                let mut request = [0; 4096];
                let _ = stream.read(&mut request);
                match response {
                    Some(response) => {
                        let _ = stream.write_all(response.as_bytes());
                    }
                    None => held.push(stream),
                }
            }
        });
        port
    }

    #[test]
    fn clones_a_local_bare_repository_into_a_path_with_spaces_and_unicode() {
        let temp = TempDir::new("gm70");
        let source = bare_source(&temp);
        let destination = temp.0.join("dépôt cloné 日本");

        clone(source.to_str().unwrap(), &destination).unwrap();

        // core.autocrlf may turn the line ending into CRLF on checkout.
        assert_eq!(
            fs::read_to_string(destination.join("file.txt"))
                .unwrap()
                .trim_end(),
            "cloned"
        );
        assert_eq!(head(&destination), head(&source));
        let origin = git_in(&destination, &["remote", "get-url", "origin"]).stdout;
        assert_eq!(
            PathBuf::from(String::from_utf8(origin).unwrap().trim()),
            source
        );
    }

    #[test]
    fn refuses_an_occupied_destination_and_leaves_it_untouched() {
        let temp = TempDir::new("gm70");
        let source = bare_source(&temp);
        let occupied = temp.0.join("occupied");
        fs::create_dir(&occupied).unwrap();
        fs::write(occupied.join("keep.txt"), "user data").unwrap();
        let empty = temp.0.join("empty");
        fs::create_dir(&empty).unwrap();
        let file = temp.0.join("file");
        fs::write(&file, "user file").unwrap();

        for destination in [&occupied, &empty, &file] {
            let error = clone(source.to_str().unwrap(), destination).unwrap_err();
            assert!(error.contains("already exists"), "{error}");
        }

        assert_eq!(
            fs::read_to_string(occupied.join("keep.txt")).unwrap(),
            "user data"
        );
        assert_eq!(fs::read_dir(&empty).unwrap().count(), 0);
        assert_eq!(fs::read_to_string(&file).unwrap(), "user file");
    }

    #[test]
    fn refuses_invalid_sources_and_destinations_before_running_git() {
        let temp = TempDir::new("gm70");
        let destination = temp.0.join("clone");
        let missing = temp.0.join("missing");
        for source in [
            "",
            "-uhttps://example.invalid/repo.git",
            "ext::sh -c touch% pwned",
            "fd::17",
            "relative/repo",
            "C:repo",
            "ftp://example.invalid/repo.git",
            "git://example.invalid/repo.git",
            "https:///repo.git",
            "https://example.invalid/repo.git\nfoo",
            "https://user:leaky-secret@example.invalid/repo.git",
            "ssh://-oProxyCommand=calc/repo.git",
            "ssh://git@-oProxyCommand=calc/repo.git",
            "ssh://-oProxyCommand=calc@example.invalid/repo.git",
            "ssh://%2DoProxyCommand=calc@example.invalid/repo.git",
            "ssh://git@%2doProxyCommand=calc/repo.git",
            "ssh://[-oProxyCommand=calc]/repo.git",
            "[-oProxyCommand=calc]:repo.git",
            "git@-oProxyCommand=calc:repo.git",
            missing.to_str().unwrap(),
        ] {
            let error = clone(source, &destination).unwrap_err();
            // The validator's own message: Git never ran.
            assert_eq!(
                Err(error.clone()),
                validate_clone_source(source),
                "{source}"
            );
            assert!(!error.contains("leaky-secret"), "{error}");
            assert!(!destination.exists(), "{source}");
        }
        for source in [
            "https://example.invalid/repo.git",
            "HTTP://user@example.invalid:8080/repo.git",
            "ssh://git@example.invalid:22/repo.git",
            "ssh://git@[::1]/repo.git",
            "https://[2001:db8::10]/team/repo.git",
            "git@example.invalid:owner/repo.git",
            "file:///srv/repo.git",
            temp.0.to_str().unwrap(),
        ] {
            assert_eq!(validate_clone_source(source), Ok(()), "{source}");
        }
        for destination in [
            Path::new("relative-clone"),
            &missing.join("clone"),
            Path::new(""),
        ] {
            assert!(
                clone(temp.0.to_str().unwrap(), destination).is_err(),
                "{}",
                destination.display()
            );
        }
        assert!(!Path::new("relative-clone").exists() && !missing.exists());
    }

    #[test]
    fn refuses_a_transport_the_user_config_allows_but_the_app_does_not() {
        let temp = TempDir::new("gm71");
        let marker = temp.0.join("ran");
        let destination = temp.0.join("clone");
        fs::create_dir(&destination).unwrap();
        let mut command = git_without_credential_helpers();
        command.args(["-c", "protocol.ext.allow=always"]);
        // Past the validator, as a future caller or a validator gap would be.
        let source = format!(
            "ext::sh -c touch% {}",
            marker.to_str().unwrap().replace('\\', "/")
        );

        let error = run_clone(
            command,
            &source,
            &destination,
            GIT_CLONE_STALL_TIMEOUT,
            &AtomicBool::new(false),
        )
        .unwrap_err();

        assert!(error.contains("transport 'ext' not allowed"), "{error}");
        assert!(!marker.exists());
    }

    #[test]
    fn reports_a_refused_authentication_without_leaking_the_url_user_info() {
        let temp = TempDir::new("gm70");
        let port = local_server(Some(
            "HTTP/1.1 401 Unauthorized\r\nWWW-Authenticate: Basic realm=\"GitMiro\"\r\n\
             Content-Length: 0\r\nConnection: close\r\n\r\n",
        ));
        let destination = temp.0.join("clone");

        let error = clone(
            &format!("http://leaky-token@127.0.0.1:{port}/repo.git"),
            &destination,
        )
        .unwrap_err();

        assert!(error.starts_with("Authentication failed"), "{error}");
        assert!(!error.contains("leaky-token"), "{error}");
        // Git can omit the userinfo itself. If it includes it, the app must redact it.
        assert!(
            error.contains(&format!("http://127.0.0.1:{port}"))
                || error.contains(&format!("http://***@127.0.0.1:{port}")),
            "{error}"
        );
        assert!(!destination.exists());
    }

    #[test]
    fn names_turned_off_credential_manager_prompts_without_its_stack_trace() {
        let temp = TempDir::new("gm72");
        let port = local_server(Some(
            "HTTP/1.1 401 Unauthorized\r\nWWW-Authenticate: Basic realm=\"GitMiro\"\r\n\
             Content-Length: 0\r\nConnection: close\r\n\r\n",
        ));
        let destination = temp.0.join("clone");
        // Stands in for Git Credential Manager with GCM_INTERACTIVE=never: its error and .NET stack trace.
        let mut command = git_without_credential_helpers();
        command.args([
            "-c",
            "credential.helper=!f() { echo 'fatal: Cannot prompt because user interactivity has been disabled.' >&2; \
             printf '   at GitCredentialManager.Authentication.ThrowIfUserInteractionDisabled()\\r\\n\
             --- End of stack trace from previous location ---\\r\\n \
             ---> System.InvalidOperationException: inner\\r\\n   --- End of inner exception stack trace ---\\r\\n' >&2; \
             exit 1; }; f",
        ]);

        let error = clone_repository_to(
            command,
            &format!("http://127.0.0.1:{port}/repo.git"),
            &destination,
            GIT_CLONE_STALL_TIMEOUT,
            &AtomicBool::new(false),
        )
        .unwrap_err();

        assert!(
            error.starts_with(
                "Authentication failed: Git Credential Manager prompts are turned off"
            ),
            "{error}"
        );
        assert!(
            error.contains("user interactivity has been disabled"),
            "{error}"
        );
        assert!(!error.contains(" at GitCredentialManager"), "{error}");
        assert!(!error.contains("End of"), "{error}");
        assert!(!error.contains("InvalidOperationException"), "{error}");
        assert!(!destination.exists());
    }

    #[test]
    fn reports_an_unreachable_server_and_leaves_no_folder() {
        let temp = TempDir::new("gm70");
        // Bound, then closed again: nothing listens on that port.
        let port = TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let destination = temp.0.join("clone");

        let error = clone(&format!("http://127.0.0.1:{port}/repo.git"), &destination).unwrap_err();

        assert!(!error.starts_with("Authentication failed"), "{error}");
        assert!(error.contains("unable to access"), "{error}");
        assert!(!destination.exists());
    }

    /// GM-95: Git names the URL it contacted with its query string and fragment, also after an `insteadOf` rewrite
    /// the page never saw.
    #[test]
    fn masks_the_query_and_fragment_of_the_urls_a_failed_clone_names() {
        let temp = TempDir::new("gm95");
        let port = TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let destination = temp.0.join("clone");

        let typed =
            format!("http://user@127.0.0.1:{port}/repo.git?token=leaky-query#leaky-fragment");
        let typed_error = clone(&typed, &destination).unwrap_err();
        assert!(typed_error.contains("unable to access"), "{typed_error}");
        assert!(
            typed_error.contains(&format!("127.0.0.1:{port}/repo.git?***")),
            "{typed_error}"
        );

        let mut command = git_without_credential_helpers();
        // `-c` would split the key at the query's '='.
        command
            .env("GIT_CONFIG_COUNT", "1")
            .env(
                "GIT_CONFIG_KEY_0",
                format!(
                    "url.http://127.0.0.1:{port}/r.git?k=leaky-rewrite#leaky-fragment.insteadOf"
                ),
            )
            .env("GIT_CONFIG_VALUE_0", "gm95:");
        let error = clone_repository_to(
            command,
            "gm95:repo",
            &destination,
            GIT_CLONE_STALL_TIMEOUT,
            &AtomicBool::new(false),
        )
        .unwrap_err();
        assert!(error.contains("unable to access"), "{error}");
        assert!(
            error.contains(&format!("http://127.0.0.1:{port}/r.git?***")),
            "{error}"
        );

        for error in [&typed_error, &error] {
            for secret in ["user@", "leaky"] {
                assert!(!error.contains(secret), "{error}");
            }
        }
        assert!(!destination.exists());
    }

    #[test]
    fn abandons_a_stalled_http_transfer_and_removes_its_partial_folder() {
        let temp = TempDir::new("gm70");
        let port = local_server(None);
        let destination = temp.0.join("clone");
        let started = Instant::now();

        let error = clone_repository_to(
            git_without_credential_helpers(),
            &format!("http://127.0.0.1:{port}/repo.git"),
            &destination,
            Duration::from_secs(2),
            &AtomicBool::new(false),
        )
        .unwrap_err();

        assert!(error.contains("Operation too slow"), "{error}");
        assert!(started.elapsed() < Duration::from_secs(20));
        assert!(!destination.exists(), "{error}");
    }

    #[test]
    fn cancels_a_clone_and_removes_its_partial_folder() {
        let temp = TempDir::new("gm71");
        let port = local_server(None);
        let destination = temp.0.join("clone");
        let cancel = Arc::new(AtomicBool::new(false));
        let canceller = Arc::clone(&cancel);
        thread::spawn(move || {
            thread::sleep(Duration::from_millis(500));
            canceller.store(true, Ordering::Relaxed);
        });
        let started = Instant::now();

        let error = clone_repository_to(
            git_without_credential_helpers(),
            &format!("http://127.0.0.1:{port}/repo.git"),
            &destination,
            GIT_CLONE_STALL_TIMEOUT,
            &cancel,
        )
        .unwrap_err();

        assert_eq!(error, "Clone cancelled");
        assert!(started.elapsed() < Duration::from_secs(20));
        assert!(!destination.exists());
    }

    #[test]
    fn keeps_a_downloaded_clone_whose_checkout_failed() {
        let temp = TempDir::new("gm71");
        let source = bare_source(&temp);
        let hooks = temp.0.join("hooks");
        fs::create_dir(&hooks).unwrap();
        let hook = hooks.join("post-checkout");
        fs::write(&hook, "#!/bin/sh\nexit 1\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
        }
        let mut command = git_without_credential_helpers();
        command.arg("-c").arg(format!(
            "core.hooksPath={}",
            hooks.to_str().unwrap().replace('\\', "/")
        ));
        let destination = temp.0.join("clone");

        let error = clone_repository_to(
            command,
            source.to_str().unwrap(),
            &destination,
            GIT_CLONE_STALL_TIMEOUT,
            &AtomicBool::new(false),
        )
        .unwrap_err();

        assert!(error.contains("could not check out its files"), "{error}");
        assert!(error.contains(destination.to_str().unwrap()), "{error}");
        assert_eq!(head(&destination), head(&source));
    }

    #[test]
    fn reports_a_source_folder_that_is_not_a_repository_and_leaves_no_folder() {
        let temp = TempDir::new("gm70");
        let source = temp.0.join("not a repository");
        fs::create_dir(&source).unwrap();
        let destination = temp.0.join("clone");

        let source = source.to_str().unwrap();
        let error = clone(source, &destination).unwrap_err();

        // Git words it by the path's form, not by version: a path with a ':' (a Windows drive) goes through the
        // transport ("does not appear to be a git repository"), any other one is refused first ("repository '<path>'
        // does not exist": Unix paths, and relative paths on Windows; Git 2.43 and 2.51 alike). GM-81 compatibility fix.
        assert!(
            error.contains("does not appear to be a git repository")
                || error.contains(&format!("repository '{source}' does not exist")),
            "{error}"
        );
        assert!(!destination.exists());
    }

    #[test]
    fn redacts_the_user_info_of_every_url() {
        assert_eq!(
            redact_url_credentials(
                "could not read Password for 'https://user:tok@host:443': x\n\
                 see http://other@host/path and https://host/clean"
            ),
            "could not read Password for 'https://***@host:443': x\n\
             see http://***@host/path and https://host/clean"
        );
    }
}

#[cfg(test)]
mod partial_staging_tests;
