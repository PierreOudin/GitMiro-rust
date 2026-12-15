//! GM-102: faithful local tag listing and explicit, snapshot-bound local tag mutations.

use crate::{
    Collect, MAX_HISTORY_REFS_BYTES, execute, execute_ok, git_in, is_object_id, stderr_text,
    stdout_text,
};
use serde::{Deserialize, Serialize};
use std::{path::Path, process::Command};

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

fn git_tags_in(root: &Path, args: &[&str]) -> Command {
    let mut command = git_in(root, args);
    // Missing promisor objects must remain missing during tag refresh/validation.
    command.env("GIT_NO_LAZY_FETCH", "1");
    command
}

pub(crate) fn list(root: &Path) -> Result<Tags, String> {
    let output = execute_ok(
        git_tags_in(
            root,
            &[
                "for-each-ref",
                "--sort=refname",
                "--format=%(refname)%00%(objectname)%00%(symref)",
                "refs/tags/",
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
        let fields: Vec<&[u8]> = row.splitn(3, |byte| *byte == 0).collect();
        if fields.len() != 3 {
            continue;
        }
        let refname = std::str::from_utf8(fields[0]).ok().map(str::to_owned);
        let ref_id = std::str::from_utf8(fields[1]).ok().map(str::to_owned);
        let symbolic = std::str::from_utf8(fields[2])
            .ok()
            .filter(|value| !value.is_empty())
            .map(str::to_owned);
        let name = refname
            .as_deref()
            .and_then(|r| r.strip_prefix("refs/tags/"))
            .map(str::to_owned);
        tags.push(describe(root, name, refname, ref_id, None, symbolic));
    }
    let token_source = tags
        .iter()
        .map(|tag| format!("{:?}", tag))
        .collect::<Vec<_>>()
        .join("\n");
    let token = fingerprint(root, &token_source)?;
    Ok(Tags { tags, token })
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
        "{}\n{}\n{}\n{}\n{}\n{}\n{}\n{}\n{}\n{}",
        root.display(),
        repository_id,
        refname,
        request.commit_id,
        request.mode.as_mode(),
        request.message.as_deref().unwrap_or(""),
        request.sign,
        force_annotated,
        sign_only,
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
    let zero = "0".repeat(request.commit_id.len());
    if request.mode == TagMode::Lightweight {
        let output = execute(
            git_tags_in(
                root,
                &[
                    "update-ref",
                    &preparation.refname,
                    &request.commit_id,
                    &zero,
                ],
            ),
            Collect::default(),
        )?
        .0;
        if !output.status.success() {
            return Err(creation_failure(root, &preparation.refname));
        }
    } else {
        let mut args = vec!["tag"];
        if request.sign {
            args.push("--sign");
        } else {
            args.push("--annotate");
        }
        args.extend([
            "--file=-",
            "--",
            request.name.as_str(),
            request.commit_id.as_str(),
        ]);
        let mut command = git_tags_in(root, &args);
        command.stdin(std::process::Stdio::piped());
        let input = request.message.as_deref().unwrap_or_default().as_bytes();
        let result = execute(
            command,
            Collect {
                input: Some(input),
                ..Collect::default()
            },
        )?;
        if !result.0.status.success() {
            return Err(creation_failure(root, &preparation.refname));
        }
    }
    let actual = list(root)?
        .tags
        .into_iter()
        .find(|tag| tag.refname.as_deref() == Some(&preparation.refname));
    let Some(actual) = actual else {
        return Err("Git returned success but the tag ref is absent; state is unknown".to_owned());
    };
    let (force_annotated, sign_only) = signing_policy(root)?;
    let signature_required_now =
        sign_only || (force_annotated && request.mode == TagMode::Annotated);
    if !actual.resolved || actual.target_object_id.as_deref() != Some(&request.commit_id) {
        return Err(
            "The tag ref exists but does not resolve to the requested commit; inspect the tag list"
                .to_owned(),
        );
    }
    if (request.sign || signature_required_now) && !actual.signature_present {
        let cleanup = actual
            .ref_object_id
            .as_deref()
            .is_some_and(|id| delete_ref(root, &preparation.refname, id).is_ok());
        let remains = list(root)?
            .tags
            .into_iter()
            .find(|tag| tag.refname.as_deref() == Some(&preparation.refname));
        return Err(match remains {
            None if cleanup => "Git created an unsigned tag despite the requested signature; the matching ref was removed by OID CAS".to_owned(),
            Some(tag) => format!("Git created an unsigned tag but cleanup did not remove the ref; it currently points to {}", tag.ref_object_id.as_deref().unwrap_or("an unknown object")),
            None => "Git created an unsigned tag; ref state after cleanup is unknown".to_owned(),
        });
    }
    if actual.commit_id.as_deref() == Some(&request.commit_id)
        && (request.mode == TagMode::Lightweight || actual.mode == Some(TagMode::Annotated))
        && (!preparation.signature_required || actual.signature_present)
    {
        Ok(())
    } else {
        Err("Git reported creation but the requested tag state could not be confirmed; inspect the tag list".to_owned())
    }
}

fn creation_failure(root: &Path, refname: &str) -> String {
    match list(root) {
        Ok(tags) => match tags
            .tags
            .into_iter()
            .find(|tag| tag.refname.as_deref() == Some(refname))
        {
            Some(tag) => format!(
                "Git reported failure; tag ref currently exists at {}. Reload before continuing",
                tag.ref_object_id.as_deref().unwrap_or("an unknown object")
            ),
            None => {
                "Git refused tag creation; no tag ref is present at the requested name".to_owned()
            }
        },
        Err(_) => {
            "Git reported failure and the resulting tag ref state could not be read".to_owned()
        }
    }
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
    let output = execute(
        git_tags_in(root, &["update-ref", "--no-deref", "-d", refname, expected]),
        Collect::default(),
    )?
    .0;
    if output.status.success() {
        Ok(())
    } else {
        Err("Tag ref changed or Git refused deletion; nothing else was removed".to_owned())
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
