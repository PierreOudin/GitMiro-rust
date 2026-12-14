// GM-99: UI types mirror the serialized GM-97/GM-98 IPC contracts. Rust owns every security snapshot and token.
import type { Head, Invoke } from "./branches";
import type { Listen } from "./remotes";

export type CommitLine = { id: string; subject: string };
export type RefChange = { refname: string; old_id: string | null; new_id: string | null };
export type PullPreview = {
  head: Head; remote: string | null; url: string | null; merge: string | null; upstream: string | null;
  tracking_id: string | null; ahead: number | null; behind: number | null; incoming: CommitLine[];
  incoming_count: number | null; untracked: number; blocked: string | null; branches_token: string; remotes_token: string;
};
export type PullReport = {
  operation_id: string; refname: string; outcome: string; remote: string | null; upstream: string | null;
  fetch: { outcome: string; message: string | null; changes: RefChange[] | null; other_changes: RefChange[] | null } | null;
  old_id: string; new_id: string | null; tracking_before: string | null; fetched_id: string | null;
  ahead: number | null; behind: number | null; incoming: CommitLine[]; incoming_count: number | null;
  head: Head | null; orig_head: string | null; ref_changes: RefChange[] | null; clean: boolean | null; message: string | null;
};
export type PullProgress = { operation_id: string; phase: "fetching" | "verifying" | "fast_forwarding"; cancellable: boolean };
export type PushMode = "normal" | "force_with_lease";
export type PushTarget = {
  source_ref: string; source_id: string; remote: string; destination: string; refspec: string; push_url: string;
  current_upstream: string | null; mode: PushMode; set_upstream: boolean; proposed_tracking_ref: string | null;
  upstream_unavailable_reason: string | null;
};
export type PushPreview = PushTarget & { preview_token: string; remote_state: "unknown" };
export type RemoteRef = { state: "present"; id: string } | { state: "absent" };
export type PushGraph = { remote_is_ancestor: boolean | null; outgoing_count: number; outgoing_ids: string[]; lost_count: number; lost_ids: string[]; total_count: number };
export type PushObservation = PushTarget & { operation_id: string; remote_state: RemoteRef; preparation:
  | { state: "confirmable"; confirmation_token: string; graph: PushGraph }
  | { state: "security_refusal"; message: string; graph: PushGraph | null } };
export type PushConfirmation = PushTarget & { remote_state: RemoteRef; graph: PushGraph };
export type PushReport = PushTarget & {
  operation_id: string; expected_remote: RemoteRef; outcome: string; unknown_reason: string | null; verification_token: string | null;
  tracking: { state: string; refname?: string; message?: string } | null;
  upstream: { state: string; refname?: string; message?: string } | null;
};
export type RemoteCheck = PushTarget & { operation_id: string; expected_remote: RemoteRef; remote_state: RemoteRef; comparison: string };
export type PushProgress = { operation_id: string; phase: "preparing" | "transferring" | "updating_local_state" | "finished"; cancellable: boolean };
export const newSyncOperationId = () => `sync-${Array.from(crypto.getRandomValues(new Uint8Array(16)), b => b.toString(16).padStart(2,"0")).join("")}`;
export function pullBranchArgs(path: string, preview: PullPreview, operationId: string) {
  return { path, branchesToken: preview.branches_token, remotesToken: preview.remotes_token, operationId,
    refname: preview.head.state === "attached" ? preview.head.refname : "",
    expectedId: preview.head.state === "attached" ? preview.head.id : "", upstreamId: preview.tracking_id };
}
export function confirmPullArgs(path: string, report: PullReport, fetchedId: string) {
  return { path, operationId: report.operation_id, upstreamId: fetchedId };
}
export function pushLocalPreviewArgs(path: string, remote: string, destination: string, mode: PushMode, setUpstream: boolean) {
  return { path, request: { remote, destination: destination.startsWith("refs/heads/") ? destination : `refs/heads/${destination}`, mode, set_upstream: setUpstream } };
}
export function phaseText(event: PullProgress | PushProgress) {
  return event.phase === "fetching" ? "Fetching the upstream…"
    : event.phase === "verifying" ? "Verifying the fetched commit…"
    : event.phase === "fast_forwarding" ? "Fast-forwarding the local branch…"
    : event.phase === "preparing" ? "Preparing the confirmed push…"
    : event.phase === "transferring" ? "Transferring the confirmed branch…"
    : event.phase === "updating_local_state" ? "Updating local tracking state…" : "Finishing the push…";
}
export async function runPull(invoke: Invoke, listen: Listen, command: "pull_branch" | "confirm_pull", args: Record<string, unknown>, id: string, onProgress: (p: PullProgress) => void) {
  const stop = await listen<PullProgress>("pull-progress", e => { if (e.payload.operation_id === id) onProgress(e.payload); });
  try { return await invoke<PullReport>(command, args); } finally { stop(); }
}
export async function runPush(invoke: Invoke, listen: Listen, args: Record<string, unknown>, id: string, onProgress: (p: PushProgress) => void) {
  const stop = await listen<PushProgress>("push-progress", e => { if (e.payload.operation_id === id) onProgress(e.payload); });
  try { return await invoke<PushReport>("push_confirmed", args); } finally { stop(); }
}
export function shortOid(id: string | null | undefined) { return id ? id.slice(0, 12) : "unknown"; }
export function refChangeText(change: RefChange) {
  const ref = change.refname.replace(/^refs\/(heads|remotes|tags)\//, "");
  if (change.old_id === null) return `${ref}: created at ${shortOid(change.new_id)}`;
  if (change.new_id === null) return `${ref}: deleted (was ${shortOid(change.old_id)})`;
  return `${ref}: ${shortOid(change.old_id)} → ${shortOid(change.new_id)}`;
}
export function errorMessage(error: unknown): string {
  if (typeof error === "string") return error;
  if (error instanceof Error) return error.message;
  if (error && typeof error === "object") {
    const value = error as Record<string, unknown>;
    if (typeof value.message === "string") return value.message;
    if (typeof value.kind === "string") return `${value.kind.replace(/_/g, " ")}${typeof value.reason === "string" ? `: ${value.reason}` : ""}`;
    try { return JSON.stringify(value); } catch { return "The operation failed."; }
  }
  return String(error);
}
export function pullOutcomeText(report: PullReport) {
  const labels: Record<string,string> = { up_to_date:"Already synchronized.", ahead:"Local branch is ahead of upstream.", fast_forwarded:"Fast-forward completed.", needs_confirmation:"Remote branch advanced since the preview.", diverged:"Branches have diverged; fast-forward only refused.", unrelated:"Branches have no common ancestor.", upstream_gone:"Upstream branch no longer exists on the remote.", refused:"Pull refused by a safety check.", fetch_failed:"Fetch failed.", fetch_cancelled:"Fetch was cancelled.", cancelled:"Pull cancelled before integration.", merge_failed:"Local fast-forward failed; inspect the reported state.", unknown:"Pull result is unknown; inspect the repository state." };
  return labels[report.outcome] ?? `Unknown pull result (${report.outcome}).`;
}
