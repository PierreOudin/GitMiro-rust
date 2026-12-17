// GM-103: tag publication reuses the GM-98 push commands; only the preparation is tag-specific. Rust holds every
// snapshot and token: the page sends back tokens, never a remote URL, refspec or object id to push.
import type { Invoke } from "./branches";
import type { Listen } from "./remotes";
import { errorMessage, runPush, type PushConfirmation, type PushObservation, type PushPreview, type PushProgress, type PushReport, type RemoteCheck } from "./sync.ts";

export type TagSource = { name: string; mode: "lightweight" | "annotated"; object_type: string; target_object_type: string | null; commit_id: string | null };
type WithTag<T> = Omit<T, "preparation"> & { tag: TagSource };
export type TagPublishPreview = PushPreview & { tag: TagSource };
export type TagPublishObservation = WithTag<PushObservation> & { preparation:
  | { state: "confirmable"; confirmation_token: string; graph: null }
  | { state: "security_refusal"; message: string; graph: null }
  | { state: "already_published" } };
export type TagPublishConfirmation = PushConfirmation & { tag: TagSource };
export type TagPublishReport = PushReport & { tag: TagSource };
export type TagRemoteCheck = RemoteCheck & { tag: TagSource };

/** Local preparation only: Rust reads the tag and freezes the destination, without contacting the remote. */
export const tagPublishPreviewArgs = (path: string, remote: string, refname: string) => ({ path, remote, refname });

export function runTagPublish(invoke: Invoke, listen: Listen, path: string, confirmationToken: string, operationId: string, onProgress: (p: PushProgress) => void) {
  return runPush(invoke, listen, { path, confirmationToken, typedDestination: null, operationId }, operationId, onProgress) as Promise<TagPublishReport>;
}

/** A preparation is only shown for the tag the dialog still shows, at the object id it still shows. */
export function publicationMatches(prepared: { source_ref: string; source_id: string } | null, tag: { refname: string | null; ref_object_id: string | null }) {
  return prepared !== null && prepared.source_ref === tag.refname && prepared.source_id === tag.ref_object_id;
}

export function tagPhaseText(progress: PushProgress) {
  return progress.phase === "preparing" ? "Checking the confirmed tag and destination again…"
    : progress.phase === "transferring" ? "Sending the confirmed tag object…" : "Finishing the publication…";
}

export function observationText(observation: TagPublishObservation) {
  const remote = observation.remote_state;
  if (observation.preparation.state === "already_published") return "Already published: the remote tag has this exact object id. Nothing will be pushed.";
  if (observation.preparation.state === "security_refusal") return `Publication refused: ${observation.preparation.message}.`;
  return remote.state === "absent" ? "The remote tag is absent: it can be created." : "The remote state changed; prepare again.";
}

export function tagReportText(report: TagPublishReport) {
  const texts: Record<string, string> = {
    published: "Tag published: the remote tag now has the confirmed object id.",
    already_up_to_date: "Nothing was written: another client published this exact tag object after the observation.",
    lease_stale: "Refused: the remote tag was created by someone else after the observation. GitMiro never replaces a remote tag; nothing was written.",
    hook_rejected: "The pre-push hook refused the publication; nothing was sent.",
    server_rejected: "The server refused the tag; it was not created.",
    cancelled_before_launch: "Cancelled before Git started; nothing was sent.",
    remote_unknown: "Result unknown: the server may or may not have received the tag. Verify the remote; GitMiro never retries on its own.",
  };
  return texts[report.outcome] ?? `Unexpected publication result (${report.outcome}); verify the remote before going on.`;
}

export function tagCheckText(check: TagRemoteCheck) {
  return check.comparison === "matches_source" ? "The remote tag now has the confirmed object id."
    : check.comparison === "matches_previous" ? "The remote tag is still absent."
    : "The remote now has a different object under this tag name.";
}

/** A refusal from Rust, in words: a stale snapshot or an unreadable remote is never taken for an absent tag. */
export function issueText(error: unknown) {
  const issue = error && typeof error === "object" ? error as { kind?: unknown; reason?: unknown } : null;
  if (issue?.kind === "snapshot_stale") return "The tag, the remote configuration or the repository changed since it was prepared (snapshot stale). Nothing was pushed";
  if (issue?.kind === "remote_unknown") return `The remote tag could not be read (${String(issue.reason ?? "unknown").replace(/_/g, " ")}): its state is unknown, not absent. Nothing was pushed`;
  return errorMessage(error);
}
