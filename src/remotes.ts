// GM-94: the page side of the remote commands of GM-92 and the fetch commands of GM-93 (docs/gm93-fetch-backend.md,
// "IPC contract"). Results are snake_case as Rust serializes them, command arguments camelCase (Tauri default). Rust
// checks every rule again (names, URLs, refspecs, collisions, tokens); this file only shows its answers.
import type { Invoke } from "./branches";

export type RemoteRef = { refname: string; id: string; symbolic_target: string | null };
export type Removal = { refs: RemoteRef[]; settings: string[]; kept_settings: string[] };
export type Remote = {
  name: string;
  /** Redacted, in config order. */
  urls: string[];
  /** Redacted; empty: push uses `urls`. */
  push_urls: string[];
  /** What Git really contacts when `insteadOf` rewrites `urls`, redacted. */
  effective_urls: string[] | null;
  refspecs: string[];
  scopes: string[];
  prune_configured: boolean;
  refs: RemoteRef[];
  collides_with: string[];
  fetch_blocked: string | null;
  edit_blocked: string | null;
  remove_blocked: string | null;
  removal: Removal;
};
export type Remotes = { remotes: Remote[]; token: string };

export type Outcome = "running" | "fetched" | "refused" | "failed" | "timed_out" | "cancelled" | "not_started";
/** `old_id` null: created; `new_id` null: deleted (pruned). */
export type RefChange = { refname: string; old_id: string | null; new_id: string | null };
export type RemoteFetch = {
  remote: string;
  outcome: Outcome;
  /** Under `refs/remotes/<name>/`; null: Git did not run, or the refs could not be read again (unknown, not empty). */
  changes: RefChange[] | null;
  /** Other refs that changed while Git ran: another program or action, not attributed to the fetch. */
  other_changes: RefChange[] | null;
  message: string | null;
};
export type FetchReport = { operation_id: string; prune: boolean; remotes: RemoteFetch[] };
export type FetchProgress = { operation_id: string; remote: string; index: number; total: number; outcome: Outcome };
export type Listen = <T>(event: string, handler: (event: { payload: T }) => void) => Promise<() => void>;

export const shortId = (id: string | null) => id?.slice(0, 7) ?? "";

const SCOPES: Record<string, string> = {
  local: "this repository's config",
  included: "a file the repository's config includes",
  worktree: "the worktree config",
  global: "your global Git config",
  system: "the system Git config",
  command: "the command line",
};
export const scopeText = (scopes: string[]) => scopes.map((scope) => SCOPES[scope] ?? scope).join(", ");

/** Short marks for the sidebar; the details spell them out. */
export function remoteBadges(remote: Remote): string[] {
  const badges: string[] = [];
  if (remote.urls.length > 1) badges.push(`${remote.urls.length} URLs`);
  if (remote.push_urls.length) badges.push("push URL");
  if (remote.effective_urls) badges.push("rewritten");
  if (remote.collides_with.length) badges.push("overlaps");
  if (remote.fetch_blocked) badges.push("no fetch");
  return badges;
}

/** Whether a remote-tracking ref (`refs/remotes/<name>/...`) belongs to `remote`, by the refs Rust listed for it. */
export const ownsRef = (remote: Remote, refname: string) => remote.refs.some((ref) => ref.refname === refname);

export type RemoteAction = "add" | "edit" | "remove";
export type RemoteSnapshot = { remotes: Remotes; remote: Remote | null };

/** Reads the remotes again when a dialog opens and finds the remote it was opened on (null for add). Throws why it
 * can no longer be confirmed. */
export async function readRemoteSnapshot(invoke: Invoke, path: string, action: RemoteAction, name: string | null): Promise<RemoteSnapshot> {
  const remotes = await invoke<Remotes>("list_remotes", { path });
  if (name === null) return { remotes, remote: null };
  const remote = remotes.remotes.find((candidate) => candidate.name === name);
  if (!remote) throw `The remote '${name}' no longer exists. Nothing was changed.`;
  const blocked = action === "edit" ? remote.edit_blocked : action === "remove" ? remote.remove_blocked : null;
  if (blocked) throw `'${name}' cannot be ${action === "edit" ? "edited" : "removed"} here: ${blocked}.`;
  return { remotes, remote };
}

/** The fields an edit starts with: the redacted values, which Rust reads back as "keep the stored one". */
export function editFields(remote: Remote) {
  return { name: remote.name, url: remote.urls[0] ?? "", pushUrl: remote.push_urls[0] ?? "" };
}

export type RemoteMutation = { command: string; args: Record<string, unknown>; running: string; done: string };

/** The command for a confirmed dialog, from the snapshot it showed (its token) and what the user typed. An empty push
 * URL means "push uses the URL". */
export function remoteMutation(action: RemoteAction, { remotes, remote }: RemoteSnapshot, input: { name: string; url: string; pushUrl: string }): RemoteMutation {
  const { token } = remotes;
  const url = input.url.trim();
  const pushUrl = input.pushUrl.trim() || null;
  if (action === "add") {
    const name = input.name.trim();
    return { command: "add_remote", args: { token, name, url, pushUrl }, running: `Adding the remote ${name}…`, done: `Added the remote ${name}` };
  }
  if (!remote) throw "No remote was chosen. Nothing was changed.";
  const { name } = remote;
  return action === "edit"
    ? { command: "update_remote", args: { token, name, url, pushUrl }, running: `Saving the remote ${name}…`, done: `Saved the remote ${name}` }
    : { command: "remove_remote", args: { token, name }, running: `Removing the remote ${name}…`, done: `Removed the remote ${name}` };
}

/** Opening a fetch: which remote (null: all), the fresh read it sends back, and the prune choice. */
export type FetchPrompt = { remote: string | null; snapshot: Remotes | null; readError: string | null; prune: boolean };
/** Every opening, reload and retry starts here: Prune is off, never remembered from an earlier fetch. */
export const newFetchPrompt = (remote: string | null): FetchPrompt => ({ remote, snapshot: null, readError: null, prune: false });

/** A new id for each fetch, so its events and its cancel never reach another one. */
export const newOperationId = () =>
  `fetch-${Array.from(crypto.getRandomValues(new Uint8Array(16)), (byte) => byte.toString(16).padStart(2, "0")).join("")}`;

/** The fetch the page started: which repository, what it asked, where it is, and how it ended. */
export type FetchRun = {
  operationId: string;
  path: string;
  /** null: every remote. */
  remote: string | null;
  prune: boolean;
  /** Cancel was asked; it stays until Rust returns the report. */
  cancelling: boolean;
  progress: FetchProgress | null;
  report: FetchReport | null;
  /** Nothing ran (stale token, another fetch, repository not open) or the call failed. */
  error: string | null;
};

export const isRunning = (run: FetchRun | null) => run !== null && !run.report && run.error === null;

/** Applies a `fetch-progress` event only to the running fetch it belongs to: a late event of an earlier fetch, or one
 * of a fetch already ended, changes nothing. */
export function applyProgress(run: FetchRun | null, event: FetchProgress): FetchRun | null {
  if (!run || !isRunning(run) || event.operation_id !== run.operationId) return run;
  return { ...run, progress: event };
}

export function progressText(run: FetchRun) {
  const target = run.remote ?? "every remote";
  if (run.cancelling) return "Cancelling the fetch…";
  if (!run.progress) return `Starting to fetch ${target}…`;
  const { remote, index, total, outcome } = run.progress;
  return outcome === "running"
    ? `Fetching ${remote} (${index} of ${total})…`
    : `${remote} ${OUTCOMES[outcome] ?? outcome} (${index} of ${total})`;
}

/** Runs one fetch: the progress listener is in place before Rust starts and removed however the call ends. */
export async function runFetch(invoke: Invoke, listen: Listen, run: FetchRun, token: string, onProgress: (event: FetchProgress) => void) {
  const unlisten = await listen<FetchProgress>("fetch-progress", (event) => onProgress(event.payload));
  try {
    return await invoke<FetchReport>("fetch_remotes", {
      path: run.path,
      token,
      operationId: run.operationId,
      remote: run.remote,
      prune: run.prune,
    });
  } finally {
    unlisten();
  }
}

export const OUTCOMES: Partial<Record<string, string>> = {
  fetched: "fetched",
  refused: "refused",
  failed: "failed",
  timed_out: "timed out",
  cancelled: "cancelled while running",
  not_started: "not started",
};
export const outcomeText = (outcome: string) => OUTCOMES[outcome] ?? `ended with an unknown outcome (${outcome})`;

export type FetchKind = "success" | "partial" | "failed" | "cancelled" | "nothing";

/** How a whole fetch ended: every remote fetched, some, none, or cancelled (whatever was fetched before). */
export function fetchSummary(report: FetchReport): { kind: FetchKind; text: string } {
  const total = report.remotes.length;
  const count = (outcomes: string[]) => report.remotes.filter((remote) => outcomes.includes(remote.outcome)).length;
  const fetched = count(["fetched"]);
  const stopped = count(["cancelled", "not_started"]);
  const pruned = report.prune ? " with prune" : "";
  if (!total) return { kind: "nothing", text: "There is no remote to fetch." };
  if (stopped) {
    return { kind: "cancelled", text: `Fetch cancelled: ${fetched} of ${total} fetched${pruned}, ${stopped} stopped or not started.` };
  }
  if (fetched === total) return { kind: "success", text: total === 1 ? `Fetched ${report.remotes[0].remote}${pruned}.` : `Fetched all ${total} remotes${pruned}.` };
  if (!fetched) return { kind: "failed", text: total === 1 ? `Could not fetch ${report.remotes[0].remote}.` : `No remote could be fetched (${total}).` };
  return { kind: "partial", text: `Fetched ${fetched} of ${total} remotes${pruned}; the others failed or were refused.` };
}

const short = (refname: string) => refname.replace(/^refs\/(remotes|heads|tags)\//, "");

/** One line per ref change, created, updated or deleted. */
export function changeLines(changes: RefChange[]): string[] {
  return changes.map(({ refname, old_id, new_id }) => {
    if (old_id === null) return `${short(refname)}: created at ${shortId(new_id)}`;
    if (new_id === null) return `${short(refname)}: deleted (was ${shortId(old_id)})`;
    return `${short(refname)}: ${shortId(old_id)} → ${shortId(new_id)}`;
  });
}

/** What the result says of a remote's refs: unknown (null) is never shown as "no change". */
export function changesText(result: RemoteFetch): string {
  if (result.changes === null) {
    return result.outcome === "refused" || result.outcome === "not_started"
      ? "Git did not run for it: nothing was written."
      : "What it changed is unknown: the refs could not be read again. Reload the repository before going on.";
  }
  return result.changes.length ? "" : "No remote-tracking branch changed.";
}

/** Remotes whose fetch did not succeed, to fetch again on request. */
export const retryable = (report: FetchReport) => report.remotes.filter((remote) => remote.outcome !== "fetched").map((remote) => remote.remote);
