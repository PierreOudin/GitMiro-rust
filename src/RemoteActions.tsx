import type { MouseEvent } from "react";
import {
  type FetchPrompt,
  type FetchRun,
  type Remote,
  type RemoteAction,
  type RemoteSnapshot,
  changeLines,
  changesText,
  fetchSummary,
  isRunning,
  outcomeText,
  progressText,
  retryable,
  scopeText,
  shortId,
} from "./remotes";

// Stable, so React calls it only when the dialog is mounted.
function showModal(dialog: HTMLDialogElement | null) {
  dialog?.showModal();
}

export const FETCH_RUNNING = "A fetch is running: wait for it to finish or cancel it.";

/** Shown under the selected remote of the sidebar: its settings, why an action is refused, and every action. */
export function RemoteDetails({ remote, busy, fetching, onAction, onFetch }: {
  remote: Remote;
  busy: boolean;
  fetching: boolean;
  onAction: (action: RemoteAction, event: MouseEvent<HTMLButtonElement>) => void;
  onFetch: (event: MouseEvent<HTMLButtonElement>) => void;
}) {
  const blocked = (reason: string | null) => (fetching ? FETCH_RUNNING : reason);
  const actions: Array<{ label: string; reason: string | null; run: (event: MouseEvent<HTMLButtonElement>) => void }> = [
    { label: "Fetch…", reason: blocked(remote.fetch_blocked), run: onFetch },
    { label: "Edit…", reason: blocked(remote.edit_blocked), run: (event) => onAction("edit", event) },
    { label: "Remove…", reason: blocked(remote.remove_blocked), run: (event) => onAction("remove", event) },
  ];
  return (
    <div className="branch-details remote-details" role="group" aria-label={`Remote ${remote.name}`}>
      {remote.urls.length ? remote.urls.map((url) => <p key={url}>URL <code>{url}</code></p>) : <p>No URL.</p>}
      {remote.push_urls.map((url) => <p key={url}>Push URL <code>{url}</code></p>)}
      {remote.effective_urls && <p>Git contacts <code>{remote.effective_urls.join(", ")}</code> (rewritten by <code>insteadOf</code>)</p>}
      <p>Refspecs {remote.refspecs.length ? remote.refspecs.map((spec) => <code key={spec}>{spec} </code>) : "none"}</p>
      <p>Defined in {scopeText(remote.scopes)}. {remote.refs.length} remote-tracking ref{remote.refs.length === 1 ? "" : "s"}.</p>
      {remote.prune_configured && <p className="muted">Its Git config asks to prune on every fetch; GitMiro prunes only when you tick Prune.</p>}
      {remote.collides_with.length > 0 && <p>Its refs overlap those of {remote.collides_with.join(", ")}.</p>}
      {remote.fetch_blocked && <p className="muted">Fetch refused: {remote.fetch_blocked}.</p>}
      {remote.edit_blocked && <p className="muted">Edit refused: {remote.edit_blocked}.</p>}
      {remote.remove_blocked && remote.remove_blocked !== remote.edit_blocked && <p className="muted">Remove refused: {remote.remove_blocked}.</p>}
      <div className="branch-actions">
        {actions.map(({ label, reason, run }) => (
          <button key={label} className="status-action" type="button" title={reason ?? undefined} disabled={busy || reason !== null} onClick={run}>
            {label}
          </button>
        ))}
      </div>
    </div>
  );
}

/** An add, edit or remove dialog: what it was opened on, its fresh read (null while reading), and what was typed. */
export type RemotePrompt = {
  action: RemoteAction;
  /** The remote it was opened on; null for add. */
  target: string | null;
  snapshot: RemoteSnapshot | null;
  readError: string | null;
  /** The confirmed action failed (the remotes were reloaded): a new read and confirmation are needed. */
  error: string | null;
  name: string;
  url: string;
  pushUrl: string;
};

const TITLES: Record<RemoteAction, (name: string) => string> = {
  add: () => "Add a remote",
  edit: (name) => `Edit the remote ${name}`,
  remove: (name) => `Remove the remote ${name}?`,
};
const CONFIRMS: Record<RemoteAction, string> = { add: "Add remote", edit: "Save", remove: "Remove remote" };

function List({ items, empty }: { items: string[]; empty: string }) {
  return items.length ? <ul>{items.map((item) => <li key={item}><code>{item}</code></li>)}</ul> : <p className="muted">{empty}</p>;
}

/** Every remote dialog. Nothing runs before the confirm button; Cancel has the focus first and Escape presses it,
 * except while the action runs. */
export function RemoteDialog({ prompt, busy, progress, onChange, onCancel, onConfirm, onReload }: {
  prompt: RemotePrompt;
  busy: boolean;
  progress: string;
  onChange: (change: Partial<Pick<RemotePrompt, "name" | "url" | "pushUrl">>) => void;
  onCancel: () => void;
  onConfirm: () => void;
  onReload: () => void;
}) {
  const { action, snapshot } = prompt;
  const remote = snapshot?.remote ?? null;
  const name = remote?.name ?? prompt.target ?? "";
  const typed = action !== "remove";
  const invalid = typed && (!prompt.url.trim() || (action === "add" && !prompt.name.trim()));
  return (
    <dialog className="dialog branch-dialog" aria-labelledby="remote-title" aria-describedby="remote-body" ref={showModal}>
      <form onSubmit={(event) => {
        event.preventDefault();
        if (!busy && snapshot && !invalid) onConfirm();
      }}>
        <h2 id="remote-title">{TITLES[action](name)}</h2>
        <div id="remote-body" className="conflict-confirm">
          {!snapshot && !prompt.readError && !prompt.error && <p role="status">Reading the remotes…</p>}
          {snapshot && action === "add" && <p>The remote is only added: nothing is fetched. Git gives it the usual refspec
            (its branches go to <code>refs/remotes/&lt;name&gt;/</code>). Leave the push URL empty to push to the URL.</p>}
          {snapshot && action === "edit" && remote && <>
            <p>Only its URL and push URL change; its refspecs and other settings stay as they are.</p>
            <p className="muted">Parts shown as <code>***</code> are hidden secrets: leave a field as shown to keep the stored
              URL, or type the whole new URL. A masked value is never saved as a URL.</p>
          </>}
          {snapshot && action === "remove" && remote && <>
            <p>Git removes the remote <code>{remote.name}</code> and its settings. <strong>No local branch is deleted</strong>;
              commits only these refs held stay in the object store until Git's garbage collection.</p>
            <p>Remote-tracking refs deleted:</p>
            <List items={remote.removal.refs.map((ref) => `${ref.refname} (${shortId(ref.id)})`)} empty="None." />
            <p>Settings removed (branches that tracked it lose their upstream; push settings naming it go):</p>
            <List items={remote.removal.settings} empty="None." />
            {remote.removal.kept_settings.length > 0 && <>
              <p>Settings Git leaves, which will name a remote that no longer exists:</p>
              <List items={remote.removal.kept_settings} empty="None." />
            </>}
          </>}
          {snapshot && <p className="muted">Refused, with nothing changed, if the remotes change before you confirm.</p>}
        </div>
        {typed && <>
          {action === "add" && <>
            <label htmlFor="remote-name">Name</label>
            <input id="remote-name" value={prompt.name} disabled={busy || !snapshot} spellCheck={false} autoComplete="off"
              onChange={(event) => onChange({ name: event.target.value })} />
          </>}
          <label htmlFor="remote-url">URL</label>
          <input id="remote-url" value={prompt.url} disabled={busy || !snapshot} spellCheck={false} autoComplete="off"
            placeholder="https://host/owner/repository.git" onChange={(event) => onChange({ url: event.target.value })} />
          <label htmlFor="remote-push-url">Push URL (optional)</label>
          <input id="remote-push-url" value={prompt.pushUrl} disabled={busy || !snapshot} spellCheck={false} autoComplete="off"
            placeholder="Same as the URL" onChange={(event) => onChange({ pushUrl: event.target.value })} />
        </>}
        {(prompt.readError || prompt.error) && (
          <div className="branch-error">
            <p className="error-message" role="alert">{prompt.error ?? prompt.readError}</p>
            {prompt.error && <p className="muted">The remotes were reloaded. Nothing is retried: reload to review the
              remote again before confirming.</p>}
            <button id="remote-reload" className="button button-secondary" type="button" disabled={busy} onClick={onReload}>Reload</button>
          </div>
        )}
        <footer>
          <p className="clone-progress" role="status">{busy ? progress : ""}</p>
          <button id="remote-cancel" className="button button-secondary" type="button" data-cancel autoFocus disabled={busy} onClick={onCancel}>
            Cancel
          </button>
          <button className="button button-primary" type="submit" disabled={busy || !snapshot || invalid}>{CONFIRMS[action]}</button>
        </footer>
      </form>
    </dialog>
  );
}

export function FetchDialog({ prompt, busy, onPrune, onCancel, onConfirm, onReload }: {
  prompt: FetchPrompt;
  busy: boolean;
  onPrune: (prune: boolean) => void;
  onCancel: () => void;
  onConfirm: () => void;
  onReload: () => void;
}) {
  const { snapshot, prune } = prompt;
  const targets = snapshot?.remotes.filter((remote) => prompt.remote === null || remote.name === prompt.remote) ?? [];
  const space = prompt.remote === null ? "refs/remotes/<name>/ of each remote" : `refs/remotes/${prompt.remote}/`;
  return (
    <dialog className="dialog branch-dialog" aria-labelledby="fetch-title" aria-describedby="fetch-body" ref={showModal}>
      <form onSubmit={(event) => {
        event.preventDefault();
        if (!busy && snapshot && targets.length) onConfirm();
      }}>
        <h2 id="fetch-title">{prompt.remote === null ? "Fetch every remote" : `Fetch ${prompt.remote}`}</h2>
        <div id="fetch-body" className="conflict-confirm">
          {!snapshot && !prompt.readError && <p role="status">Reading the remotes…</p>}
          {snapshot && <>
            <p>Git downloads the new commits and updates the remote-tracking branches only. Local branches, tags, the
              index and your files are not changed.{targets.length > 1 && " Remotes are fetched one after the other."}</p>
            {targets.length ? <ul>{targets.map((remote) => (
              <li key={remote.name}><code>{remote.name}</code>{remote.fetch_blocked && <span className="muted"> will be refused: {remote.fetch_blocked}</span>}</li>
            ))}</ul> : <p>There is no remote to fetch.</p>}
          </>}
        </div>
        <label className="amend-option">
          <input id="fetch-prune" type="checkbox" checked={prune} disabled={busy || !snapshot} onChange={(event) => onPrune(event.target.checked)} />
          Prune: also delete remote-tracking branches whose branch is gone from the remote
        </label>
        {prune && <p className="muted">Only refs under <code>{space}</code> are deleted, for this fetch only. Local branches
          and tags are never deleted; a branch that tracked a pruned ref shows it as gone.</p>}
        {prompt.readError && (
          <div className="branch-error">
            <p className="error-message" role="alert">{prompt.readError}</p>
            <button id="fetch-reload" className="button button-secondary" type="button" onClick={onReload}>Reload</button>
          </div>
        )}
        <footer>
          <button id="fetch-dialog-cancel" className="button button-secondary" type="button" data-cancel autoFocus onClick={onCancel}>Cancel</button>
          <button className="button button-primary" type="submit" disabled={busy || !snapshot || !targets.length}>
            {prune ? "Fetch and prune" : "Fetch"}
          </button>
        </footer>
      </form>
    </dialog>
  );
}

/** The running or last fetch: progress (per remote, never a made-up percentage), Cancel, then one result per remote. */
export function FetchPanel({ run, onCancel, onRetry, onClose }: {
  run: FetchRun;
  onCancel: () => void;
  onRetry: (remote: string | null) => void;
  onClose: () => void;
}) {
  const running = isRunning(run);
  const summary = run.report && fetchSummary(run.report);
  const again = run.report ? retryable(run.report) : [];
  return (
    <section className="fetch-panel" aria-label="Fetch" aria-busy={running}>
      {running && <>
        <p role="status">{progressText(run)}</p>
        <progress aria-label={progressText(run)} />
        {/* Kept focusable while cancelling (a disabled button drops the focus): the click is ignored then. */}
        <button id="fetch-cancel" className="status-action" type="button" aria-disabled={run.cancelling} onClick={onCancel}>
          {run.cancelling ? "Cancelling…" : "Cancel fetch"}
        </button>
      </>}
      {run.error !== null && <p className="error-message" role="alert">Nothing was fetched: {run.error}</p>}
      {summary && <>
        <p id="fetch-summary" className={summary.kind === "failed" || summary.kind === "partial" ? "error-message" : undefined} tabIndex={-1}>{summary.text}</p>
        <ul className="fetch-results">
          {run.report!.remotes.map((result) => (
            <li key={result.remote}>
              <p><code>{result.remote}</code> {outcomeText(result.outcome)}</p>
              {result.message && <p className="muted">{result.message}</p>}
              {changesText(result) && <p className="muted">{changesText(result)}</p>}
              {result.changes && result.changes.length > 0 && <ul>{changeLines(result.changes).map((line) => <li key={line}><code>{line}</code></li>)}</ul>}
              {result.other_changes && result.other_changes.length > 0 && <>
                <p className="muted">Other refs changed while Git ran (another program or action, not necessarily this fetch):</p>
                <ul>{changeLines(result.other_changes).map((line) => <li key={line}><code>{line}</code></li>)}</ul>
              </>}
              {result.outcome !== "fetched" && run.report!.remotes.length > 1 && (
                <button className="status-action" type="button" onClick={() => onRetry(result.remote)}>Fetch {result.remote} again…</button>
              )}
            </li>
          ))}
        </ul>
      </>}
      {!running && <div className="branch-actions">
        {(run.error !== null || again.length > 0) && <button id="fetch-retry" className="status-action" type="button" onClick={() => onRetry(run.remote)}>
          {run.remote === null ? "Fetch all again…" : `Fetch ${run.remote} again…`}
        </button>}
        <button className="status-action" type="button" onClick={onClose}>Dismiss</button>
      </div>}
    </section>
  );
}
