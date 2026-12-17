import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { useEffect, useLayoutEffect, useRef, useState } from "react";
import type { Invoke } from "./branches";
import type { Listen } from "./remotes";
import { newSyncOperationId, shortOid, type PushProgress } from "./sync";
import { issueText, observationText, publicationMatches, runTagPublish, tagCheckText, tagPhaseText, tagPublishPreviewArgs, tagReportText, type TagPublishConfirmation, type TagPublishObservation, type TagPublishPreview, type TagPublishReport, type TagRemoteCheck } from "./tag-publish";

type Props = {
  path: string; tag: { name: string | null; refname: string | null; ref_object_id: string | null };
  remotes: string[]; remotesToken: string; busy: boolean;
  onNetwork: (busy: boolean) => void; onFinished: (path: string, message: string) => void; onClose: () => void;
};
type State = {
  remote: string; preview: TagPublishPreview | null; observation: TagPublishObservation | null; confirmation: TagPublishConfirmation | null;
  report: TagPublishReport | null; check: TagRemoteCheck | null; error: string | null; operationId: string | null; progress: PushProgress | null;
  cancelling: boolean; reading: boolean;
};
const initial: State = { remote: "", preview: null, observation: null, confirmation: null, report: null, check: null, error: null, operationId: null, progress: null, cancelling: false, reading: false };

/** GM-103 publication of one local tag: explicit remote, local preparation, explicit observation, validation, then
 * one confirmed push of the exact tag object. Everything that authorizes the push stays in Rust. */
export function TagPublish({ path, tag, remotes, remotesToken, busy, onNetwork, onFinished, onClose }: Props) {
  const [s, setS] = useState<State>(initial);
  const cancel = useRef<HTMLButtonElement>(null);
  // Any reset bumps it: a late answer from an older step or another repository is dropped.
  const epoch = useRef(0);
  const context = `${path}\n${tag.refname}\n${tag.ref_object_id}\n${remotesToken}`;
  const contextRef = useRef(context);
  const running = !!s.operationId;
  useEffect(() => {
    if (contextRef.current === context) return;
    contextRef.current = context;
    if (running || s.report) return;
    epoch.current++;
    setS(x => x.preview || x.observation || x.confirmation ? { ...initial, remote: x.remote, error: "The repository, tag or remotes changed. Prepare the publication again." } : x);
  }, [context, running, s.report]);
  const stage = s.report ? "report" : s.confirmation ? "confirm" : s.observation ? "observed" : s.preview ? "prepared" : "choose";
  useLayoutEffect(() => { if (!running) cancel.current?.focus(); }, [stage, running]);

  function begin() { const id = ++epoch.current; return () => id === epoch.current; }
  function chooseRemote(remote: string) { epoch.current++; setS({ ...initial, remote }); }
  async function prepare() {
    if (!s.remote || !tag.refname || busy || running) return;
    const current = begin(); const remote = s.remote;
    setS({ ...initial, remote, reading: true });
    try {
      const preview = await invoke<TagPublishPreview>("tag_publish_preview", tagPublishPreviewArgs(path, remote, tag.refname));
      if (!current()) return;
      setS(x => publicationMatches(preview, tag) ? { ...x, preview, reading: false } : { ...x, reading: false, error: "The tag changed while it was read. Prepare the publication again." });
    } catch (error) { if (current()) setS(x => ({ ...x, reading: false, error: issueText(error) })); }
  }
  // Read-only: no local state changes, so nothing is refreshed (a refresh is harmless but useless here).
  async function observe() {
    const preview = s.preview; if (!preview || busy || running) return;
    const current = begin(); const id = newSyncOperationId();
    setS(x => ({ ...x, operationId: id, error: null, progress: null, cancelling: false })); onNetwork(true);
    try {
      const observation = await invoke<TagPublishObservation>("push_observe_remote", { path, previewToken: preview.preview_token, operationId: id });
      if (current()) setS(x => ({ ...x, operationId: null, observation }));
    } catch (error) { if (current()) setS(x => ({ ...x, operationId: null, preview: null, error: `${issueText(error)}. Prepare the publication again.` })); }
    finally { onNetwork(false); }
  }
  async function validate() {
    const prep = s.observation?.preparation; if (prep?.state !== "confirmable" || busy || running) return;
    const current = begin();
    setS(x => ({ ...x, reading: true, error: null }));
    try {
      const confirmation = await invoke<TagPublishConfirmation>("push_validate_confirmation", { path, confirmationToken: prep.confirmation_token, typedDestination: null });
      if (current()) setS(x => ({ ...x, reading: false, confirmation }));
    } catch (error) { if (current()) setS(x => ({ ...x, reading: false, preview: null, observation: null, error: `${issueText(error)}. Prepare the publication again.` })); }
  }
  async function publish() {
    const prep = s.observation?.preparation; if (prep?.state !== "confirmable" || !s.confirmation || busy || running) return;
    const current = begin(); const id = newSyncOperationId();
    setS(x => ({ ...x, operationId: id, progress: null, cancelling: false, error: null })); onNetwork(true);
    try {
      const report = await runTagPublish(invoke as Invoke, listen as Listen, path, prep.confirmation_token, id, progress => { if (current()) setS(x => x.operationId === id ? { ...x, progress } : x); });
      if (current()) setS(x => ({ ...x, operationId: null, progress: null, report }));
      onFinished(path, `Tag ${report.tag.name}: ${tagReportText(report)}`);
    } catch (error) {
      // The token was consumed or refused: only a new preparation can publish.
      const message = `Tag publication refused before any push: ${issueText(error)}. Prepare the publication again.`;
      if (current()) setS(x => ({ ...initial, remote: x.remote, error: message }));
      onFinished(path, message);
    } finally { onNetwork(false); }
  }
  async function verify() {
    const token = s.report?.verification_token; if (!token || busy || running) return;
    const current = begin(); const id = newSyncOperationId();
    setS(x => ({ ...x, operationId: id, cancelling: false, error: null })); onNetwork(true);
    try {
      const check = await invoke<TagRemoteCheck>("push_recheck_remote", { path, verificationToken: token, operationId: id });
      if (current()) setS(x => ({ ...x, operationId: null, check }));
    } catch (error) { if (current()) setS(x => ({ ...x, operationId: null, error: issueText(error) })); }
    finally { onNetwork(false); }
  }
  function cancelNetwork() {
    const id = s.operationId; if (!id) return;
    setS(x => x.operationId === id ? { ...x, cancelling: true } : x);
    void invoke("cancel_fetch", { operationId: id }).catch(error => setS(x => x.operationId === id ? { ...x, cancelling: false, error: `Could not request cancellation: ${error}` } : x));
  }

  const shown = s.confirmation ?? s.observation ?? s.preview;
  const remoteState = s.observation ? (s.observation.remote_state.state === "present" ? <>present at <code>{s.observation.remote_state.id}</code></> : "absent") : "not observed yet";
  const idle = !running && !s.reading;
  return <div className="tag-checkout-review tag-publish-review" aria-labelledby="tag-publish-title">
    <h3 id="tag-publish-title">Publish tag {tag.name}</h3>
    {!s.report && <>
      <label htmlFor="tag-publish-remote">Remote</label>
      <select id="tag-publish-remote" value={s.remote} disabled={!idle} onChange={e => chooseRemote(e.target.value)}>
        <option value="">Choose a remote…</option>{remotes.map(name => <option key={name}>{name}</option>)}
      </select>
    </>}
    {shown && <dl>
      <dt>Tag</dt><dd><code>{shown.tag.name}</code> · {shown.tag.mode} ({shown.tag.object_type} object)</dd>
      <dt>Direct object ID</dt><dd><code>{shown.source_id}</code></dd>
      <dt>Commit</dt><dd>{shown.tag.commit_id ? <code>{shown.tag.commit_id}</code> : `none (${shown.tag.target_object_type ?? "unknown"} target)`}</dd>
      <dt>Remote / push URL</dt><dd><code>{shown.remote}</code> · <code>{shown.push_url}</code></dd>
      <dt>Remote ref / refspec</dt><dd><code>{shown.destination}</code> · <code>{shown.refspec}</code></dd>
      <dt>Remote state</dt><dd>{remoteState}</dd>
    </dl>}
    {shown && !s.report && <p className="muted">Creates <code>{shown.destination}</code> only if it is still absent on the remote (empty lease). A remote tag is never replaced or deleted, and no branch or other tag is sent.</p>}
    {s.observation && !s.report && <p role="status" className={s.observation.preparation.state === "confirmable" ? "" : "sync-warning"}>{observationText(s.observation)}</p>}
    {s.confirmation && !s.report && <p role="status">Confirmation checked again by GitMiro for <code>{s.confirmation.refspec}</code>. Publish creates this exact remote tag.</p>}
    {s.report && <div role="status" className={s.report.outcome === "published" ? "" : "sync-warning"}>
      <p>{tagReportText(s.report)}</p>
      <p>Remote ref <code>{s.report.destination}</code> · confirmed object <code>{shortOid(s.report.source_id)}</code> · expected before: {s.report.expected_remote.state}</p>
    </div>}
    {s.check && <p role="status">Remote state read now: {tagCheckText(s.check)} This read cannot prove which operation wrote it.</p>}
    {s.reading && <p role="status">Reading…</p>}
    {s.error && <p role="alert" className="error-message">{s.error}</p>}
    {running && <div aria-busy="true"><p role="status">{s.cancelling ? "Cancellation requested; waiting for Git…" : s.progress ? tagPhaseText(s.progress) : "Contacting the remote…"}</p>
      {s.progress?.cancellable === false && <p className="muted">This phase cannot be interrupted.</p>}
      <progress aria-label="Tag publication in progress" />
      <button id="tag-publish-network-cancel" type="button" className="status-action" disabled={s.cancelling || s.progress?.cancellable === false} onClick={cancelNetwork}>Cancel network operation</button></div>}
    <div className="branch-dialog-actions">
      <button id="tag-publish-cancel" ref={cancel} data-cancel className="button button-secondary" type="button" disabled={running} onClick={onClose}>{s.report || (s.observation && s.observation.preparation.state !== "confirmable") ? "Close" : "Cancel"}</button>
      {stage === "choose" && <button id="tag-publish-prepare" className="button button-primary" type="button" disabled={!idle || busy || !s.remote} onClick={() => void prepare()}>Prepare publication</button>}
      {stage === "prepared" && <button id="tag-publish-observe" className="button button-primary" type="button" disabled={!idle || busy} onClick={() => void observe()}>Observe remote…</button>}
      {stage === "observed" && s.observation?.preparation.state === "confirmable" && <button id="tag-publish-validate" className="button button-primary" type="button" disabled={!idle || busy} onClick={() => void validate()}>Review confirmation</button>}
      {stage === "confirm" && <button id="tag-publish-confirm" className="button button-primary" type="button" disabled={!idle || busy} onClick={() => void publish()}>Publish tag</button>}
      {s.report?.outcome === "remote_unknown" && s.report.verification_token && !s.check && <button id="tag-publish-verify" className="button button-primary" type="button" disabled={!idle || busy} onClick={() => void verify()}>Verify remote</button>}
    </div>
  </div>;
}
