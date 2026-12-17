//! GM-102: faithful local tag listing and explicit, snapshot-bound local tag mutations.

use crate::{
    Collect, MAX_HISTORY_REFS_BYTES, execute, execute_ok, git_in, is_object_id, stderr_text,
    stdout_text,
};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum TagMode {
    Lightweight,
    Annotated,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub(crate) struct Tag {
    pub(crate) name: Option<String>,
    pub(crate) refname: Option<String>,
    pub(crate) ref_object_id: Option<String>,
    pub(crate) ref_object_type: Option<String>,
    pub(crate) symbolic_target: Option<String>,
    pub(crate) mode: Option<TagMode>,
    pub(crate) tag_object_id: Option<String>,
    pub(crate) target_object_id: Option<String>,
    pub(crate) target_object_type: Option<String>,
    pub(crate) commit_id: Option<String>,
    pub(crate) tagger: Option<String>,
    pub(crate) tagger_date: Option<String>,
    pub(crate) message: Option<String>,
    pub(crate) message_has_invalid_utf8: bool,
    /// Presence only. This is not a cryptographic verification or trust result.
    pub(crate) signature_present: bool,
    pub(crate) resolved: bool,
    pub(crate) unavailable_reason: Option<String>,
    pub(crate) object_chain: Vec<String>,
    pub(crate) mutable: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub(crate) struct Tags {
    pub(crate) tags: Vec<Tag>,
    pub(crate) token: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) struct CreateRequest {
    pub(crate) name: String,
    pub(crate) commit_id: String,
    pub(crate) mode: TagMode,
    pub(crate) message: Option<String>,
    pub(crate) sign: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub(crate) struct CreatePreparation {
    pub(crate) repository: String,
    pub(crate) repository_id: String,
    pub(crate) refname: String,
    pub(crate) commit_id: String,
    pub(crate) mode: TagMode,
    pub(crate) signature_required: bool,
    pub(crate) sign: bool,
    pub(crate) signing_context: String,
    pub(crate) token: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub(crate) struct DeletePreparation {
    pub(crate) repository: String,
    pub(crate) repository_id: String,
    pub(crate) refname: String,
    pub(crate) ref_object_id: String,
    pub(crate) mode: TagMode,
    pub(crate) target_object_id: String,
    pub(crate) commit_id: Option<String>,
    pub(crate) token: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub(crate) struct Confirmation {
    pub(crate) token: String,
}

const STALE: &str =
    "The tags changed since preparation. Nothing was changed; reload the tags and prepare again";
const REF_TRANSACTION_TIMEOUT: Duration = Duration::from_secs(30);

fn protocol_line(child: &mut Child, line: &str) -> Result<(), String> {
    let stdin = child
        .stdin
        .as_mut()
        .ok_or_else(|| "Git ref transaction stdin closed unexpectedly".to_owned())?;
    stdin
        .write_all(line.as_bytes())
        .and_then(|_| stdin.write_all(b"\n"))
        .and_then(|_| stdin.flush())
        .map_err(|_| "Git ref transaction stdin closed unexpectedly".to_owned())
}

fn protocol_response(
    child: &mut Child,
    responses: &mpsc::Receiver<Result<String, String>>,
    expected: &str,
    deadline: Instant,
) -> Result<(), String> {
    let remaining = deadline.saturating_duration_since(Instant::now());
    let response = responses
        .recv_timeout(remaining)
        .map_err(|_| "Git ref transaction timed out or closed its protocol output".to_owned())??;
    if response == expected {
        Ok(())
    } else {
        let _ = child.kill();
        Err(format!("Git ref transaction failed: {response}"))
    }
}

/// Run one narrowly scoped local ref mutation while retaining Git's prepared ref locks.
fn prepared_ref_transaction(
    root: &Path,
    operation: &str,
    verify: impl FnOnce() -> Result<(), String>,
) -> Result<(), String> {
    let mut command = git_tags_in(root, &["update-ref", "--stdin"]);
    command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = command
        .spawn()
        .map_err(|_| "Git could not start a local ref transaction".to_owned())?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| "Git ref transaction stdout was unavailable".to_owned())?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| "Git ref transaction stderr was unavailable".to_owned())?;
    let (response_tx, response_rx) = mpsc::channel();
    thread::spawn(move || {
        for line in BufReader::new(stdout).lines() {
            let result =
                line.map_err(|_| "Git ref transaction output could not be read".to_owned());
            let done = result.is_err();
            if response_tx.send(result).is_err() || done {
                break;
            }
        }
    });
    // Drain stderr concurrently so hooks or Git diagnostics cannot fill the pipe and deadlock.
    thread::spawn(move || {
        let mut reader = BufReader::new(stderr);
        let mut sink = Vec::new();
        let _ = reader.read_to_end(&mut sink);
    });
    let deadline = Instant::now() + REF_TRANSACTION_TIMEOUT;
    let mut prepared = false;
    let mut commit_sent = false;
    let mut abort_sent = false;
    let protocol = (|| {
        protocol_line(&mut child, "start")?;
        protocol_response(&mut child, &response_rx, "start: ok", deadline)?;
        protocol_line(&mut child, "option no-deref")?;
        protocol_line(&mut child, operation)?;
        protocol_line(&mut child, "prepare")?;
        protocol_response(&mut child, &response_rx, "prepare: ok", deadline)?;
        prepared = true;
        if let Err(error) = verify() {
            let _ = protocol_line(&mut child, "abort");
            abort_sent = true;
            let _ = protocol_response(&mut child, &response_rx, "abort: ok", deadline);
            return Err(error);
        }
        protocol_line(&mut child, "commit")?;
        commit_sent = true;
        protocol_response(&mut child, &response_rx, "commit: ok", deadline)?;
        Ok(())
    })();

    if protocol.is_err()
        && prepared
        && !commit_sent
        && !abort_sent
        && child.try_wait().ok().flatten().is_none()
    {
        // If prepare succeeded, abort explicitly; otherwise closing stdin makes Git discard
        // the transaction. Never remove lockfiles: only the owning Git process may release them.
        let _ = protocol_line(&mut child, "abort");
    }
    if let Some(stdin) = child.stdin.take() {
        drop(stdin);
    }
    let wait_deadline = Instant::now() + REF_TRANSACTION_TIMEOUT;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                if !status.success() && protocol.is_ok() {
                    return Err(
                        "Git reported failure after ref transaction commit; inspect the ref state"
                            .to_owned(),
                    );
                }
                return protocol;
            }
            Ok(None) if Instant::now() < wait_deadline => thread::sleep(Duration::from_millis(10)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(
                    "Git ref transaction did not exit before its timeout; inspect the ref state"
                        .to_owned(),
                );
            }
        }
    }
}

fn git_tags_in(root: &Path, args: &[&str]) -> Command {
    let mut command = git_in(root, args);
    // Missing promisor objects must remain missing; replace refs must not change the object
    // whose type or OID this command is checking.
    command.env("GIT_NO_LAZY_FETCH", "1");
    command.env("GIT_NO_REPLACE_OBJECTS", "1");
    command
}

pub(crate) fn list(root: &Path) -> Result<Tags, String> {
    let tags = read_refs(root, "refs/tags/")?;
    let token_source = tags
        .iter()
        .map(|tag| format!("{:?}", tag))
        .collect::<Vec<_>>()
        .join("\n");
    let token = fingerprint(root, &token_source)?;
    Ok(Tags { tags, token })
}

/// GM-103: the tag ref `refname` alone, read as `list` reads it, or `None` when it does not exist.
pub(crate) fn read_one(root: &Path, refname: &str) -> Result<Option<Tag>, String> {
    Ok(read_refs(root, refname)?
        .into_iter()
        .find(|tag| tag.refname.as_deref() == Some(refname)))
}

fn read_refs(root: &Path, pattern: &str) -> Result<Vec<Tag>, String> {
    let output = execute_ok(
        git_tags_in(
            root,
            &[
                "for-each-ref",
                "--sort=refname",
                "--format=%(refname)%00%(symref)",
                "--",
                pattern,
            ],
        ),
        Collect {
            stdout_limit: MAX_HISTORY_REFS_BYTES,
            ..Collect::default()
        },
    )?
    .stdout;
    let mut tags = Vec::new();
    for row in output
        .split(|byte| *byte == b'\n')
        .filter(|row| !row.is_empty())
    {
        let fields: Vec<&[u8]> = row.splitn(2, |byte| *byte == 0).collect();
        if fields.len() != 2 {
            continue;
        }
        let refname = std::str::from_utf8(fields[0]).ok().map(str::to_owned);
        let symbolic = std::str::from_utf8(fields[1])
            .ok()
            .filter(|value| !value.is_empty())
            .map(str::to_owned);
        let ref_id = match (&refname, &symbolic) {
            (Some(refname), None) => direct_ref_oid(root, refname),
            _ => None,
        };
        let name = refname
            .as_deref()
            .and_then(|r| r.strip_prefix("refs/tags/"))
            .map(str::to_owned);
        tags.push(describe(root, name, refname, ref_id, None, symbolic));
    }
    Ok(tags)
}

fn describe(
    root: &Path,
    name: Option<String>,
    refname: Option<String>,
    ref_id: Option<String>,
    actual_type: Option<String>,
    symbolic_target: Option<String>,
) -> Tag {
    let mut item = Tag {
        mutable: false,
        name,
        refname,
        ref_object_id: ref_id.clone(),
        ref_object_type: actual_type.clone(),
        symbolic_target: symbolic_target.clone(),
        mode: actual_type.as_deref().map(|t| {
            if t == "tag" {
                TagMode::Annotated
            } else {
                TagMode::Lightweight
            }
        }),
        tag_object_id: None,
        target_object_id: None,
        target_object_type: None,
        commit_id: None,
        tagger: None,
        tagger_date: None,
        message: None,
        message_has_invalid_utf8: false,
        signature_present: false,
        resolved: false,
        unavailable_reason: None,
        object_chain: Vec::new(),
    };
    if item.symbolic_target.is_some() {
        item.unavailable_reason = Some("Symbolic tag refs are not supported".to_owned());
        return item;
    }
    if item.refname.is_none() || item.name.is_none() {
        item.unavailable_reason =
            Some("The ref name or object id cannot be represented safely".to_owned());
    }
    if item
        .ref_object_id
        .as_deref()
        .is_none_or(|id| !is_object_id(id))
    {
        item.unavailable_reason = Some("The ref object id is invalid".to_owned());
        return item;
    }
    let mut oid = ref_id.unwrap_or_default();
    for _ in 0..32 {
        let Some(kind) = cat_type(root, &oid) else {
            item.unavailable_reason =
                Some("The referenced Git object is missing or unreadable".to_owned());
            return item;
        };
        item.object_chain.push(oid.clone());
        if item.object_chain.len() == 1 {
            item.ref_object_type = Some(kind.clone());
            item.mode = Some(if kind == "tag" {
                TagMode::Annotated
            } else {
                TagMode::Lightweight
            });
        }
        if kind != "tag" {
            item.target_object_id = Some(oid.clone());
            item.target_object_type = Some(kind.clone());
            if kind == "commit" {
                item.commit_id = Some(oid);
            }
            item.resolved = true;
            item.mutable =
                item.refname.is_some() && item.name.is_some() && item.symbolic_target.is_none();
            if item.object_chain.len() > 1 {
                item.tag_object_id = item.object_chain.first().cloned();
            }
            return item;
        }
        if item.object_chain.len() == 1 {
            item.tag_object_id = Some(oid.clone());
        }
        let Some(raw) = cat_tag(root, &oid) else {
            item.unavailable_reason = Some("The tag object is missing or unreadable".to_owned());
            return item;
        };
        if item.object_chain.len() == 1 {
            annotation(&raw, &mut item);
        }
        let header = raw
            .split(|byte| *byte == b'\n')
            .take_while(|line| !line.is_empty())
            .find(|line| line.starts_with(b"object "));
        let Some(next) = header
            .and_then(|line| std::str::from_utf8(&line[7..]).ok())
            .filter(|id| is_object_id(id))
        else {
            item.unavailable_reason = Some("The tag object has no valid target header".to_owned());
            return item;
        };
        oid = next.to_owned();
    }
    item.unavailable_reason = Some("Tag nesting exceeds the supported depth".to_owned());
    item
}

fn cat_type(root: &Path, oid: &str) -> Option<String> {
    let output = execute(
        git_tags_in(root, &["cat-file", "-t", oid]),
        Collect::default(),
    )
    .ok()?
    .0;
    output.status.success().then(|| stdout_text(&output))
}

fn direct_ref_oid(root: &Path, refname: &str) -> Option<String> {
    let output = execute(
        git_tags_in(
            root,
            &["rev-parse", "--verify", "--end-of-options", refname],
        ),
        Collect::default(),
    )
    .ok()?
    .0;
    if !output.status.success() {
        return None;
    }
    let oid = stdout_text(&output);
    is_object_id(&oid).then_some(oid)
}

fn cat_tag(root: &Path, oid: &str) -> Option<Vec<u8>> {
    let output = execute(
        git_tags_in(root, &["cat-file", "tag", oid]),
        Collect::default(),
    )
    .ok()?
    .0;
    output.status.success().then_some(output.stdout)
}

fn annotation(raw: &[u8], item: &mut Tag) {
    let split = raw.windows(2).position(|w| w == b"\n\n");
    let Some(split) = split else {
        item.unavailable_reason = Some("The annotation headers are malformed".to_owned());
        return;
    };
    let headers = &raw[..split];
    let tagger_header = headers
        .split(|byte| *byte == b'\n')
        .find(|line| line.starts_with(b"tagger "))
        .map(|line| String::from_utf8_lossy(&line[7..]).into_owned());
    if let Some(header) = tagger_header {
        let mut parts = header.rsplitn(3, ' ');
        let zone = parts.next().unwrap_or_default();
        let timestamp = parts.next().unwrap_or_default();
        let identity = parts.next().unwrap_or_default();
        item.tagger = (!identity.is_empty()).then(|| identity.to_owned());
        item.tagger_date =
            (!timestamp.is_empty() && !zone.is_empty()).then(|| format!("{timestamp} {zone}"));
    }
    let body = &raw[split + 2..];
    let signature_offset = signature_block_offset(body);
    item.signature_present = signature_offset.is_some();
    let message = signature_offset.map_or(body, |offset| {
        body[..offset]
            .strip_suffix(b"\n")
            .unwrap_or(&body[..offset])
    });
    item.message_has_invalid_utf8 = std::str::from_utf8(message).is_err();
    item.message = Some(
        String::from_utf8_lossy(message)
            .trim_end_matches('\n')
            .to_owned(),
    );
}

fn signature_block_offset(body: &[u8]) -> Option<usize> {
    let lines: Vec<&[u8]> = body.split(|byte| *byte == b'\n').collect();
    let starts = [
        (
            b"-----BEGIN PGP SIGNATURE-----".as_slice(),
            b"-----END PGP SIGNATURE-----".as_slice(),
        ),
        (
            b"-----BEGIN SSH SIGNATURE-----".as_slice(),
            b"-----END SSH SIGNATURE-----".as_slice(),
        ),
    ];
    let mut offset = 0;
    for (index, line) in lines.iter().enumerate() {
        for (begin, end) in starts {
            if *line != begin {
                continue;
            }
            if lines
                .iter()
                .enumerate()
                .skip(index + 1)
                .any(|(finish, candidate)| {
                    *candidate == end
                        && lines[index + 1..finish]
                            .iter()
                            .any(|payload| !payload.is_empty())
                })
            {
                return Some(offset);
            }
        }
        offset += line.len() + 1;
    }
    None
}

pub(crate) fn prepare_create(
    root: &Path,
    request: &CreateRequest,
) -> Result<CreatePreparation, String> {
    validate_create(root, request)?;
    let refname = format!("refs/tags/{}", request.name);
    if symbolic_target(root, &refname)?.is_some() {
        return Err("The requested tag name is a symbolic ref and cannot be changed".to_owned());
    }
    if request.mode == TagMode::Lightweight && request.sign {
        return Err(
            "A lightweight tag cannot carry a signature; choose an annotated tag explicitly"
                .to_owned(),
        );
    }
    if request.mode == TagMode::Lightweight && request.message.is_some() {
        return Err("A message requires an annotated tag".to_owned());
    }
    if ref_exists(root, &refname)? {
        return Err(
            "A tag already exists at this name or namespace. Existing tags are never replaced"
                .to_owned(),
        );
    }
    let folded = request.name.to_lowercase();
    if list(root)?.tags.iter().any(|tag| {
        tag.name.as_deref().is_some_and(|existing| {
            let existing = existing.to_lowercase();
            existing == folded
                || existing.starts_with(&format!("{folded}/"))
                || folded.starts_with(&format!("{existing}/"))
        })
    }) {
        return Err(
            "The tag name collides by case or ref namespace with an existing tag".to_owned(),
        );
    }
    let (force_annotated, sign_only) = signing_policy(root)?;
    let signing_context = signing_context(root)?;
    let signature_required = sign_only || (force_annotated && request.mode == TagMode::Annotated);
    if signature_required && !request.sign {
        return Err(
            "The effective Git signature policy requires a signed annotated tag".to_owned(),
        );
    }
    if sign_only && request.mode != TagMode::Annotated {
        return Err("tag.gpgSign requires an annotated signed tag".to_owned());
    }
    let tags = list(root)?;
    let repository_id = repository_identity(root)?;
    let data = format!(
        "{}\n{}\n{}\n{}\n{}\n{}\n{}\n{}\n{}\n{}\n{}",
        root.display(),
        repository_id,
        refname,
        request.commit_id,
        request.mode.as_mode(),
        request.message.as_deref().unwrap_or(""),
        request.sign,
        force_annotated,
        sign_only,
        signing_context,
        tags.token
    );
    Ok(CreatePreparation {
        repository: root.display().to_string(),
        repository_id,
        refname,
        commit_id: request.commit_id.clone(),
        mode: request.mode.clone(),
        signature_required,
        sign: request.sign,
        signing_context,
        token: fingerprint(root, &data)?,
    })
}

trait ModeName {
    fn as_mode(&self) -> &'static str;
}
impl ModeName for TagMode {
    fn as_mode(&self) -> &'static str {
        match self {
            TagMode::Lightweight => "lightweight",
            TagMode::Annotated => "annotated",
        }
    }
}

fn validate_create(root: &Path, request: &CreateRequest) -> Result<(), String> {
    if request.name.is_empty()
        || request
            .name
            .contains(['\\', ':', '<', '>', '"', '|', '?', '*'])
        || request.name.ends_with(['.', ' '])
        || request
            .name
            .split('/')
            .any(|part| windows_device_name(part) || part.ends_with(".lock"))
    {
        return Err("The tag name is invalid or incompatible with Windows".to_owned());
    }
    let full = format!("refs/tags/{}", request.name);
    let check = execute(
        git_tags_in(root, &["check-ref-format", &full]),
        Collect::default(),
    )?;
    if !check.0.status.success() {
        return Err("Git rejected the tag name".to_owned());
    }
    let output = execute(
        git_tags_in(root, &["rev-parse", "--show-object-format"]),
        Collect::default(),
    )?
    .0;
    if !output.status.success() {
        return Err(stderr_text(&output));
    }
    let format = stdout_text(&output);
    let expected = if format == "sha256" { 64 } else { 40 };
    if request.commit_id.len() != expected
        || !request.commit_id.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return Err("Choose the full commit object id for this repository".to_owned());
    }
    let kind = cat_type(root, &request.commit_id)
        .ok_or_else(|| "The selected commit object is missing".to_owned())?;
    if kind != "commit" {
        return Err("The selected object is not a commit".to_owned());
    }
    if request.mode == TagMode::Annotated && request.message.is_none() {
        return Err("An annotated tag requires an explicit message".to_owned());
    }
    Ok(())
}

fn windows_device_name(part: &str) -> bool {
    let stem = part
        .split('.')
        .next()
        .unwrap_or(part)
        .trim_end_matches([' ', '.'])
        .to_ascii_uppercase();
    matches!(
        stem.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    )
}

fn signing_policy(root: &Path) -> Result<(bool, bool), String> {
    fn configured(root: &Path, key: &str) -> Result<bool, String> {
        let output = execute(
            git_tags_in(root, &["config", "--type=bool", "--get", key]),
            Collect::default(),
        )?
        .0;
        if output.status.success() {
            return Ok(stdout_text(&output) == "true");
        }
        if output.status.code() == Some(1) {
            return Ok(false);
        }
        Err(stderr_text(&output))
    }
    Ok((
        configured(root, "tag.forceSignAnnotated")?,
        configured(root, "tag.gpgSign")?,
    ))
}

fn ref_exists(root: &Path, refname: &str) -> Result<bool, String> {
    let output = execute(
        git_tags_in(root, &["show-ref", "--verify", "--quiet", refname]),
        Collect::default(),
    )?
    .0;
    match output.status.code() {
        Some(0) => Ok(true),
        Some(1) => Ok(false),
        _ => Err(stderr_text(&output)),
    }
}

fn symbolic_target(root: &Path, refname: &str) -> Result<Option<String>, String> {
    let output = execute(
        git_tags_in(root, &["symbolic-ref", "--quiet", refname]),
        Collect::default(),
    )?
    .0;
    if output.status.success() {
        return Ok(Some(stdout_text(&output)));
    }
    if output.status.code() == Some(1) {
        Ok(None)
    } else {
        Err("Git could not determine whether the tag ref is symbolic".to_owned())
    }
}

pub(crate) fn create(
    root: &Path,
    request: &CreateRequest,
    preparation: &CreatePreparation,
) -> Result<(), String> {
    if preparation.repository != root.display().to_string()
        || preparation.repository_id != repository_identity(root)?
        || preparation.refname != format!("refs/tags/{}", request.name)
        || preparation.commit_id != request.commit_id
        || preparation.mode != request.mode
        || preparation.sign != request.sign
    {
        return Err(STALE.to_owned());
    }
    let current = prepare_create(root, request).map_err(|_| STALE.to_owned())?;
    if current.token != preparation.token
        || current.signature_required != preparation.signature_required
        || current.sign != preparation.sign
    {
        return Err(STALE.to_owned());
    }
    let (force_annotated, sign_only) = signing_policy(root)?;
    let signature_required_now =
        sign_only || (force_annotated && request.mode == TagMode::Annotated);
    let current_signing_context = signing_context(root)?;
    if current_signing_context != preparation.signing_context {
        return Err(STALE.to_owned());
    }
    let required = request.sign || signature_required_now;
    let object_id = match &request.mode {
        TagMode::Lightweight => request.commit_id.clone(),
        TagMode::Annotated => {
            prepare_annotated_object(root, request, required, &preparation.signing_context)?
        }
    };
    if request.mode == TagMode::Annotated {
        let actual_type = cat_type(root, &object_id);
        let candidate = describe(
            root,
            Some(request.name.clone()),
            Some(preparation.refname.clone()),
            Some(object_id.clone()),
            actual_type,
            None,
        );
        if !candidate.resolved
            || candidate.mode != Some(TagMode::Annotated)
            || candidate.target_object_id.as_deref() != Some(&request.commit_id)
            || (required && !candidate.signature_present)
        {
            return Err(if required {
                "Git did not produce a signed tag object; no tag ref was installed".to_owned()
            } else {
                "Git did not produce the requested annotated tag object; no tag ref was installed"
                    .to_owned()
            });
        }
    }

    let tags_now = list(root)?;
    if tags_now
        .tags
        .iter()
        .any(|tag| tag.refname.as_deref() == Some(&preparation.refname))
        || symbolic_target(root, &preparation.refname)?.is_some()
    {
        return Err("A tag ref appeared during preparation; no ref was changed".to_owned());
    }
    let latest = prepare_create(root, request).map_err(|_| STALE.to_owned())?;
    if latest.token != preparation.token
        || latest.signing_context != preparation.signing_context
        || latest.signature_required != signature_required_now
    {
        return Err(STALE.to_owned());
    }
    let zero = "0".repeat(object_id.len());
    let refname = preparation.refname.clone();
    let transaction = prepared_ref_transaction(
        root,
        &format!("update {refname} {object_id} {zero}"),
        || {
            if symbolic_target(root, &refname)?.is_some() {
                return Err(
                    "The tag ref became symbolic while preparing its transaction".to_owned(),
                );
            }
            if ref_exists(root, &refname)? {
                return Err("A tag ref appeared while preparing its transaction".to_owned());
            }
            Ok(())
        },
    );
    if let Err(error) = transaction {
        let observed = list(root)?
            .tags
            .into_iter()
            .find(|tag| tag.refname.as_deref() == Some(preparation.refname.as_str()));
        return Err(match observed {
            Some(tag) if tag.symbolic_target.is_some() => format!(
                "{error}; the tag name is now symbolic to {}; no cleanup was attempted",
                tag.symbolic_target
                    .as_deref()
                    .unwrap_or("an unknown target")
            ),
            Some(tag) => format!(
                "{error}; the tag name now points to {}; no cleanup was attempted",
                tag.ref_object_id.as_deref().unwrap_or("an unknown object")
            ),
            None => format!("{error}; the tag ref is absent after the transaction"),
        });
    }
    let actual = list(root)?
        .tags
        .into_iter()
        .find(|tag| tag.refname.as_deref() == Some(&preparation.refname));
    let Some(actual) = actual else {
        return Err(
            "Git created the tag object but the ref is no longer present; inspect the tag list"
                .to_owned(),
        );
    };
    if actual.symbolic_target.is_some()
        || actual.ref_object_id.as_deref() != Some(&object_id)
        || !actual.resolved
        || actual.commit_id.as_deref() != Some(&request.commit_id)
        || actual.mode != Some(request.mode.clone())
        || (required && !actual.signature_present)
    {
        return Err("The tag ref changed after installation; no cleanup was attempted. Reload and inspect the tag list".to_owned());
    }
    Ok(())
}

fn signing_config(root: &Path) -> Result<Vec<(String, String)>, String> {
    let mut values = Vec::new();
    for key in [
        "user.name",
        "user.email",
        "user.signingkey",
        "gpg.format",
        "gpg.program",
        "gpg.ssh.program",
        "gpg.ssh.defaultKeyCommand",
    ] {
        let output = execute(
            git_tags_in(root, &["config", "--null", "--get", key]),
            Collect::default(),
        )?
        .0;
        if output.status.code() == Some(1) {
            continue;
        }
        if !output.status.success() {
            return Err("The effective Git signing configuration could not be read".to_owned());
        }
        let Some(value) = output.stdout.strip_suffix(&[0]) else {
            return Err("The effective Git signing configuration is not representable".to_owned());
        };
        let value = std::str::from_utf8(value)
            .map_err(|_| "The effective Git signing configuration is not representable")?;
        if value.contains(['\n', '\r']) {
            return Err("The effective Git signing configuration is not representable".to_owned());
        }
        values.push((key.to_owned(), value.to_owned()));
    }
    Ok(values)
}

fn signing_context(root: &Path) -> Result<String, String> {
    let values = signing_config(root)?
        .into_iter()
        .map(|(key, value)| format!("{key}={value}\n"))
        .collect::<String>();
    fingerprint(root, &values)
}

struct ScratchTagRepo(PathBuf);
impl Drop for ScratchTagRepo {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn prepare_annotated_object(
    root: &Path,
    request: &CreateRequest,
    sign: bool,
    expected_signing_context: &str,
) -> Result<String, String> {
    let actual_config = signing_config(root)?;
    let context = actual_config
        .iter()
        .map(|(key, value)| format!("{key}={value}\n"))
        .collect::<String>();
    if fingerprint(root, &context)? != expected_signing_context {
        return Err(STALE.to_owned());
    }
    let object_format = execute_ok(
        git_tags_in(root, &["rev-parse", "--show-object-format"]),
        Collect::default(),
    )?;
    let object_format = stdout_text(&object_format);
    if !matches!(object_format.as_str(), "sha1" | "sha256") {
        return Err("This repository's object format is not supported for tag creation".to_owned());
    }
    let objects = execute_ok(
        git_tags_in(root, &["rev-parse", "--git-path", "objects"]),
        Collect::default(),
    )?;
    let objects = PathBuf::from(stdout_text(&objects));
    let objects = if objects.is_absolute() {
        objects
    } else {
        root.join(objects)
    };
    let objects = objects
        .canonicalize()
        .map_err(|_| "The repository object directory could not be isolated safely".to_owned())?;
    let objects_text = objects
        .to_str()
        .ok_or_else(|| "The repository object directory cannot be represented safely".to_owned())?;
    if objects_text.contains(['\n', '\r']) {
        return Err("The repository object directory cannot be represented safely".to_owned());
    }
    let scratch_path =
        std::env::temp_dir().join(format!("gitmiro-tag-object-{}", uuid::Uuid::new_v4()));
    fs::create_dir(&scratch_path).map_err(|_| {
        "An isolated directory for preparing the tag object could not be created".to_owned()
    })?;
    let scratch = ScratchTagRepo(scratch_path.clone());
    let format_arg = format!("--object-format={object_format}");
    let scratch_text = scratch_path
        .to_str()
        .ok_or_else(|| "The isolated tag directory cannot be represented safely".to_owned())?;
    let init = execute(
        git_tags_in(
            root,
            &[
                "init",
                "--quiet",
                "--bare",
                "--template=",
                &format_arg,
                scratch_text,
            ],
        ),
        Collect::default(),
    )?
    .0;
    if !init.status.success() {
        return Err(
            "Git could not initialize an isolated repository for the tag object".to_owned(),
        );
    }
    let alternates = scratch_path.join("objects").join("info").join("alternates");
    fs::create_dir_all(alternates.parent().expect("alternates parent"))
        .map_err(|_| "The isolated tag object store could not be prepared".to_owned())?;
    fs::write(&alternates, format!("{objects_text}\n"))
        .map_err(|_| "The isolated tag object store could not be prepared".to_owned())?;
    let config = scratch_path.join("config");
    let config_text = config
        .to_str()
        .ok_or_else(|| "The isolated tag configuration cannot be represented safely".to_owned())?;
    for (key, value) in actual_config {
        let output = execute(
            git_tags_in(
                &scratch_path,
                &[
                    "config",
                    "--file",
                    config_text,
                    "--replace-all",
                    &key,
                    &value,
                ],
            ),
            Collect::default(),
        )?
        .0;
        if !output.status.success() {
            return Err("The effective Git signing configuration could not be copied to the isolated repository".to_owned());
        }
    }
    let mode = if sign { "--sign" } else { "--annotate" };
    let args = [
        "tag",
        mode,
        "--file=-",
        "--",
        request.name.as_str(),
        request.commit_id.as_str(),
    ];
    let mut command = crate::git_command();
    command
        .arg(format!("--git-dir={scratch_text}"))
        .args(args)
        .current_dir(root)
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_NO_REPLACE_OBJECTS", "1")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    let output = execute(
        command,
        Collect {
            input: Some(request.message.as_deref().unwrap_or_default().as_bytes()),
            ..Collect::default()
        },
    )?;
    if !output.0.status.success() {
        return Err(if sign {
            "Git could not produce the required tag signature; no final tag ref was installed"
                .to_owned()
        } else {
            "Git could not prepare the annotated tag object; no final tag ref was installed"
                .to_owned()
        });
    }
    let prepared = list(&scratch_path)?
        .tags
        .into_iter()
        .find(|tag| tag.refname.as_deref() == Some(&format!("refs/tags/{}", request.name)))
        .ok_or_else(|| "The isolated tag object could not be read back".to_owned())?;
    let object_id = prepared
        .ref_object_id
        .ok_or_else(|| "The isolated tag object has no direct object id".to_owned())?;
    let raw = execute_ok(
        git_tags_in(&scratch_path, &["cat-file", "tag", &object_id]),
        Collect::default(),
    )?;
    if !prepared.resolved
        || prepared.mode != Some(TagMode::Annotated)
        || prepared.target_object_id.as_deref() != Some(&request.commit_id)
        || (sign
            && (!prepared.signature_present
                || !signature_appended_after_message(
                    &raw.stdout,
                    request.message.as_deref().unwrap_or_default().as_bytes(),
                )))
    {
        return Err(if sign {
            "Git did not produce the requested signed tag object; no final tag ref was installed"
                .to_owned()
        } else {
            "Git did not produce the requested annotated tag object; no final tag ref was installed"
                .to_owned()
        });
    }
    let installed = execute(
        git_tags_in(root, &["hash-object", "-t", "tag", "-w", "--stdin"]),
        Collect {
            input: Some(&raw.stdout),
            ..Collect::default()
        },
    )?
    .0;
    if !installed.status.success() || stdout_text(&installed) != object_id {
        return Err("The prepared tag object could not be copied byte-for-byte; no final tag ref was installed".to_owned());
    }
    drop(scratch);
    Ok(object_id)
}

fn signature_appended_after_message(raw: &[u8], message: &[u8]) -> bool {
    let Some(header_end) = raw.windows(2).position(|pair| pair == b"\n\n") else {
        return false;
    };
    let body = &raw[header_end + 2..];
    let Some(offset) = signature_block_offset(body) else {
        return false;
    };
    body.starts_with(message)
        && offset >= message.len()
        && body[message.len()..offset]
            .iter()
            .all(|byte| *byte == b'\n' || *byte == b'\r')
}

pub(crate) fn prepare_delete(root: &Path, refname: &str) -> Result<DeletePreparation, String> {
    let tags = list(root)?;
    let tag = tags
        .tags
        .iter()
        .find(|tag| tag.refname.as_deref() == Some(refname))
        .ok_or_else(|| "The local tag does not exist".to_owned())?;
    if !refname.starts_with("refs/tags/")
        || !tag.mutable
        || tag.symbolic_target.is_some()
        || tag.ref_object_id.is_none()
        || tag.target_object_id.is_none()
    {
        return Err(
            "This tag ref is symbolic, unresolved, or outside the supported local tag namespace"
                .to_owned(),
        );
    }
    let ref_id = tag.ref_object_id.clone().unwrap();
    let target = tag.target_object_id.clone().unwrap();
    let data = format!(
        "{}\n{}\n{}\n{}\n{}\n{:?}\n{:?}\n{}",
        root.display(),
        repository_identity(root)?,
        refname,
        ref_id,
        target,
        tag.mode,
        tag.commit_id,
        tags.token
    );
    Ok(DeletePreparation {
        repository: root.display().to_string(),
        repository_id: repository_identity(root)?,
        refname: refname.to_owned(),
        ref_object_id: ref_id,
        mode: tag.mode.clone().unwrap_or(TagMode::Lightweight),
        target_object_id: target,
        commit_id: tag.commit_id.clone(),
        token: fingerprint(root, &data)?,
    })
}

pub(crate) fn delete(
    root: &Path,
    prep: &DeletePreparation,
    confirmation: &Confirmation,
) -> Result<(), String> {
    if prep.repository != root.display().to_string()
        || prep.repository_id != repository_identity(root)?
        || prep.token != confirmation.token
    {
        return Err(STALE.to_owned());
    }
    let now = prepare_delete(root, &prep.refname).map_err(|_| STALE.to_owned())?;
    if now.token != prep.token || now.ref_object_id != prep.ref_object_id {
        return Err(STALE.to_owned());
    }
    if delete_ref(root, &prep.refname, &prep.ref_object_id).is_err() {
        return Err(match list(root) {
            Ok(tags) => match tags
                .tags
                .into_iter()
                .find(|tag| tag.refname.as_deref() == Some(&prep.refname))
            {
                None => "Git reported a deletion error, but the tag ref is now absent; reload the tag list".to_owned(),
                Some(tag) if tag.ref_object_id.as_deref() == Some(&prep.ref_object_id) => {
                    "Git refused deletion; the tag ref remains at its prepared object id".to_owned()
                }
                Some(tag) => format!(
                    "Git refused deletion and the tag ref now points to {}; reload the tag list",
                    tag.ref_object_id.as_deref().unwrap_or("an unknown object")
                ),
            },
            Err(_) => "Git reported a deletion error and the resulting tag ref state could not be read".to_owned(),
        });
    }
    if ref_exists(root, &prep.refname)? {
        return Err(
            "Git reported deletion but the tag ref is still present; state is unknown".to_owned(),
        );
    }
    Ok(())
}

fn delete_ref(root: &Path, refname: &str, expected: &str) -> Result<(), String> {
    if !refname.starts_with("refs/tags/")
        || refname.contains(['\n', '\r', '\0'])
        || !is_object_id(expected)
    {
        return Err("Invalid local tag ref or object id".to_owned());
    }
    if symbolic_target(root, refname)?.is_some() {
        return Err("The tag ref became symbolic; no ref was deleted".to_owned());
    }
    let refname_owned = refname.to_owned();
    let expected_owned = expected.to_owned();
    prepared_ref_transaction(root, &format!("delete {refname} {expected}"), || {
        if symbolic_target(root, &refname_owned)?.is_some() {
            return Err("The tag ref became symbolic while preparing deletion".to_owned());
        }
        let actual = execute(
            git_tags_in(
                root,
                &["rev-parse", "--verify", "--end-of-options", &refname_owned],
            ),
            Collect::default(),
        )?
        .0;
        if !actual.status.success() || stdout_text(&actual) != expected_owned {
            return Err("The tag ref changed while preparing deletion".to_owned());
        }
        Ok(())
    })
}

/// GM-103: what the detached tag checkout dialog shows and the confirmation sends back. Only `repository`,
/// `repository_id`, `refname` and `token` are trusted on return: everything else is read again and must hash to it.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub(crate) struct CheckoutPreparation {
    pub(crate) repository: String,
    pub(crate) repository_id: String,
    pub(crate) name: String,
    pub(crate) refname: String,
    /// The tag ref's own object id (the tag object of an annotated tag).
    pub(crate) ref_object_id: String,
    pub(crate) mode: TagMode,
    /// The commit the tag peels to: the object id the checkout uses, never the tag name.
    pub(crate) commit_id: String,
    pub(crate) commit_subject: String,
    /// The current branch's short name; `None` when HEAD is detached.
    pub(crate) head_branch: Option<String>,
    /// The commit HEAD is on; `None` on an unborn branch.
    pub(crate) head_id: Option<String>,
    /// Why the checkout cannot be confirmed now; the dialog shows it and disables confirmation.
    pub(crate) blocker: Option<String>,
    pub(crate) token: String,
}

const CHECKOUT_STALE: &str = "The tag, HEAD, index or working tree changed since the checkout was prepared. Nothing \
                              was changed; prepare the checkout again";

/// Read-only: binds the tag ref, its direct object id, its commit, HEAD and the local state to one token.
pub(crate) fn prepare_checkout(root: &Path, refname: &str) -> Result<CheckoutPreparation, String> {
    inspect_checkout(root, refname).map(|(preparation, _)| preparation)
}

fn inspect_checkout(
    root: &Path,
    refname: &str,
) -> Result<(CheckoutPreparation, crate::branches::State), String> {
    use crate::branches::Head;
    let tag = list(root)?
        .tags
        .into_iter()
        .find(|tag| tag.refname.as_deref() == Some(refname))
        .ok_or_else(|| "The local tag does not exist".to_owned())?;
    let (Some(name), Some(ref_object_id), Some(mode), Some(commit_id), true, None) = (
        tag.name,
        tag.ref_object_id,
        tag.mode,
        tag.commit_id,
        refname.starts_with("refs/tags/") && tag.resolved,
        tag.symbolic_target,
    ) else {
        return Err(
            "Only a direct local tag that resolves to a commit can be checked out".to_owned(),
        );
    };
    let state = crate::branches::read(root)?;
    let blocker = checkout_blocker(root, &state, &commit_id)?;
    let (head_branch, head_id) = match &state.branches.head {
        Head::Attached { name, id, .. } => (Some(name.clone()), Some(id.clone())),
        Head::Detached { id } => (None, Some(id.clone())),
        Head::Unborn { name, .. } => (Some(name.clone()), None),
    };
    let commit_subject = stdout_text(&execute_ok(
        git_tags_in(
            root,
            &["log", "-1", "--no-walk", "--format=%s", &commit_id, "--"],
        ),
        Collect::default(),
    )?);
    let repository_id = repository_identity(root)?;
    let data = format!(
        "gm103-checkout\n{}\n{repository_id}\n{refname}\n{ref_object_id}\n{commit_id}\n{}\n{}\n{blocker:?}",
        root.display(),
        state.branches.head.token(),
        state.branches.token,
    );
    let token = fingerprint(root, &data)?;
    Ok((
        CheckoutPreparation {
            repository: root.display().to_string(),
            repository_id,
            name,
            refname: refname.to_owned(),
            ref_object_id,
            mode,
            commit_id,
            commit_subject,
            head_branch,
            head_id,
            blocker,
            token,
        },
        state,
    ))
}

/// Why a detached checkout of `commit` must not run now, reusing the branch switch refusals (GM-87).
fn checkout_blocker(
    root: &Path,
    state: &crate::branches::State,
    commit: &str,
) -> Result<Option<String>, String> {
    if let Err(reason) = crate::branches::refusal(root, state) {
        return Ok(Some(reason));
    }
    if state.tracked_changes > 0 {
        return Ok(Some(format!(
            "The index or working tree has {} changed tracked file(s): commit or discard them first. Nothing was \
             changed",
            state.tracked_changes
        )));
    }
    if matches!(&state.branches.head, crate::branches::Head::Detached { id } if id == commit) {
        return Ok(Some(
            "HEAD is already detached at this commit. Nothing was changed".to_owned(),
        ));
    }
    if let Err(reason) = crate::branches::check_leaving(root, &state.branches.head, commit) {
        return Ok(Some(reason));
    }
    let enabled = |key: &str| -> Result<bool, String> {
        let output = execute(
            git_tags_in(root, &["config", "--type=bool", "--get", key]),
            Collect::default(),
        )?
        .0;
        match output.status.code() {
            Some(0) => Ok(stdout_text(&output) == "true"),
            Some(1) => Ok(false),
            _ => Err(format!(
                "Git could not read {key}: {}",
                stderr_text(&output)
            )),
        }
    };
    for (key, what) in [
        ("core.sparseCheckout", "Sparse checkout is enabled"),
        (
            "extensions.worktreeConfig",
            "Per-worktree configuration (extensions.worktreeConfig) is enabled",
        ),
    ] {
        if enabled(key)? {
            return Ok(Some(format!(
                "{what}: GitMiro does not check out tags in this layout. Nothing was changed"
            )));
        }
    }
    let worktree = execute(
        git_tags_in(root, &["config", "--get", "core.worktree"]),
        Collect::default(),
    )?
    .0;
    if worktree.status.code() != Some(1) {
        return Ok(Some(
            "core.worktree is set: GitMiro does not check out tags in this layout. Nothing was changed"
                .to_owned(),
        ));
    }
    // Replace refs would make Git check out another commit's tree under the confirmed object id.
    let replace = execute_ok(
        git_tags_in(
            root,
            &[
                "for-each-ref",
                "--count=1",
                "--format=%(refname)",
                "refs/replace/",
            ],
        ),
        Collect::default(),
    )?;
    if !replace.stdout.is_empty() {
        return Ok(Some(
            "Replace refs (refs/replace/) exist: the checked-out files could differ from the confirmed commit. \
             Nothing was changed"
                .to_owned(),
        ));
    }
    // `-v`: lowercase tag = assume-unchanged, `S` = skip-worktree. Both hide working tree changes from the status.
    let index = execute_ok(
        git_tags_in(root, &["ls-files", "-v", "-z"]),
        Collect {
            stdout_limit: MAX_HISTORY_REFS_BYTES,
            ..Collect::default()
        },
    )?
    .stdout;
    let hidden = index
        .split(|byte| *byte == 0)
        .filter(|entry| {
            entry
                .first()
                .is_some_and(|tag| tag.is_ascii_lowercase() || *tag == b'S')
        })
        .count();
    if hidden > 0 {
        return Ok(Some(format!(
            "{hidden} index entr(ies) are marked assume-unchanged or skip-worktree, which hides their changes: clear \
             these flags first. Nothing was changed"
        )));
    }
    Ok(None)
}

/// Checks out the prepared commit as a detached HEAD, once everything still reads as prepared. Never forces,
/// resets, stashes, cleans, creates a branch or recurses into submodules; ignored and untracked files are never
/// overwritten. Whatever Git reports, HEAD, the index and the working tree are read again to say what happened.
pub(crate) fn checkout(
    root: &Path,
    preparation: &CheckoutPreparation,
    confirmation: &Confirmation,
) -> Result<(), String> {
    if preparation.repository != root.display().to_string()
        || preparation.repository_id != repository_identity(root)?
        || preparation.token != confirmation.token
    {
        return Err(CHECKOUT_STALE.to_owned());
    }
    let (now, before) =
        inspect_checkout(root, &preparation.refname).map_err(|_| CHECKOUT_STALE.to_owned())?;
    if now.token != preparation.token
        || now.ref_object_id != preparation.ref_object_id
        || now.commit_id != preparation.commit_id
    {
        return Err(CHECKOUT_STALE.to_owned());
    }
    if let Some(blocker) = now.blocker {
        return Err(blocker);
    }
    let commit = now.commit_id.as_str();
    // The object id, not the tag name: a tag moved after this point does not change what is checked out.
    // GIT_NO_LAZY_FETCH and GIT_NO_REPLACE_OBJECTS (git_tags_in): no implicit fetch, no replaced tree.
    let error = match execute(
        git_tags_in(
            root,
            &[
                "switch",
                "--detach",
                "--no-overwrite-ignore",
                "--no-recurse-submodules",
                "--no-progress",
                commit,
            ],
        ),
        Collect::default(),
    ) {
        Ok((output, _)) if output.status.success() => None,
        Ok((output, _)) => Some(stderr_text(&output)),
        Err(error) => Some(error),
    };
    checkout_outcome(&before, crate::branches::read(root), &now, error)
}

fn checkout_outcome(
    before: &crate::branches::State,
    after: Result<crate::branches::State, String>,
    preparation: &CheckoutPreparation,
    error: Option<String>,
) -> Result<(), String> {
    let (name, commit) = (&preparation.name, &preparation.commit_id);
    let reported = error.as_deref().unwrap_or("Git reported success");
    let after = after.map_err(|read| {
        format!(
            "Could not tell whether tag '{name}' was checked out ({reported}): the repository could not be read \
             again: {read}. No rollback was attempted; reload and review the status before going on"
        )
    })?;
    let local = |state: &crate::branches::State| match &state.unverifiable {
        Some(reason) => format!("the local changes could not be checked ({reason})"),
        None => format!(
            "{} changed tracked file(s), {} untracked file(s)",
            state.tracked_changes, state.untracked
        ),
    };
    let detached =
        matches!(&after.branches.head, crate::branches::Head::Detached { id } if id == commit);
    if detached {
        return match error {
            None if after.unverifiable.is_none() && after.tracked_changes == 0 => Ok(()),
            None => Err(format!(
                "HEAD is detached at {commit} (tag '{name}'), but the working tree now shows {}; review the status",
                local(&after)
            )),
            Some(error) => Err(format!(
                "HEAD is detached at {commit} (tag '{name}'), but Git reported an error afterwards: {error}. Now {}. \
                 No rollback was attempted",
                local(&after)
            )),
        };
    }
    if after.same_as(before) {
        return Err(format!(
            "Could not check out tag '{name}': {reported}. Nothing was changed"
        ));
    }
    let head = after.branches.head.token();
    if after.branches.head == before.branches.head {
        Err(format!(
            "Could not check out tag '{name}': {reported}. HEAD is still {head}, but Git stopped part-way: now {}. No \
             rollback was attempted; review the status before going on",
            local(&after)
        ))
    } else {
        Err(format!(
            "Could not check out tag '{name}': {reported}. HEAD is now {head}, not {commit}; now {}. No rollback was \
             attempted; review the repository before going on",
            local(&after)
        ))
    }
}

fn fingerprint(root: &Path, data: &str) -> Result<String, String> {
    let mut command = crate::git_command();
    command.env("GIT_NO_LAZY_FETCH", "1");
    command
        .args(["hash-object", "--stdin"])
        .current_dir(root)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    let output = execute(
        command,
        Collect {
            input: Some(data.as_bytes()),
            ..Collect::default()
        },
    )?
    .0;
    if !output.status.success() {
        return Err(stderr_text(&output));
    }
    Ok(stdout_text(&output))
}

fn repository_identity(root: &Path) -> Result<String, String> {
    let output = execute(
        git_tags_in(root, &["rev-parse", "--absolute-git-dir"]),
        Collect::default(),
    )?
    .0;
    if output.status.success() {
        Ok(stdout_text(&output))
    } else {
        Err(stderr_text(&output))
    }
}

#[cfg(test)]
#[path = "tags_tests.rs"]
mod tests;
