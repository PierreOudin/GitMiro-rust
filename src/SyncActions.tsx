import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { useEffect, useMemo, useRef, useState, type SyntheticEvent } from "react";
import { headText, type Branches, type Invoke } from "./branches";
import type { Listen, Remotes } from "./remotes";
import { confirmPullArgs, errorMessage, newSyncOperationId, phaseText, pullBranchArgs, pullOutcomeText, pushLocalPreviewArgs, refChangeText, runPull, runPush, shortOid, type PullPreview, type PullProgress, type PullReport, type PushConfirmation, type PushGraph, type PushMode, type PushObservation, type PushPreview, type PushProgress, type PushReport, type RemoteCheck } from "./sync";

type Props = { path: string; branches: Branches | null; remotes: Remotes | null; networkBusy: boolean; locked: boolean; onNetwork: (busy: boolean) => void; onFinished: (path: string, message: string) => void };
type PullDialog = { preview: PullPreview | null; error: string | null; report: PullReport | null; operationId: string | null; progress: PullProgress | null; cancelling: boolean; confirmingNew: boolean };
type PushDialog = { mode: PushMode; remote: string; destination: string; setUpstream: boolean; upstreamBlocked: string | null; local: PushPreview | null; observation: PushObservation | null; confirmation: PushConfirmation | null; typed: string; report: PushReport | null; check: RemoteCheck | null; error: string | null; operationId: string | null; progress: PushProgress | null; cancelling: boolean };
const shortRef = (ref: string | null | undefined) => ref?.replace(/^refs\/(heads|remotes)\//, "") ?? "(none)";
const branchOf = (b: Branches | null) => b?.local.find(x => x.current) ?? null;
function dialogShow(node: HTMLDialogElement | null) { node?.showModal(); }
function Id({ id }: { id: string | null | undefined }) { return <code className="sync-id" title={id ?? "unknown"}>{shortOid(id)}</code>; }

/** Pull and push use only the Rust snapshots and confirmation tokens returned by their IPC commands. */
export function SyncActions({ path, branches, remotes, networkBusy, locked, onNetwork, onFinished }: Props) {
  const [pull, setPull] = useState<PullDialog | null>(null);
  const [push, setPush] = useState<PushDialog | null>(null);
  const opener = useRef<HTMLElement | null>(null);
  const pullRef = useRef<HTMLDialogElement>(null);
  const pushRef = useRef<HTMLDialogElement>(null);
  const branch = branchOf(branches);
  const remoteNames = useMemo(() => remotes?.remotes.map(r => r.name) ?? [], [remotes]);
  const context = `${path}:${branches?.token ?? ""}:${remotes?.token ?? ""}`;
  const contextRef = useRef(context); contextRef.current = context;
  const pushContextRef = useRef(context);
  const operationBusy = networkBusy || !!pull?.operationId || !!push?.operationId;
  useEffect(() => {
    function keys(e: KeyboardEvent) {
      if (!(e.ctrlKey || e.metaKey) || e.altKey || e.shiftKey) return;
      if (document.querySelector("dialog[open]")) return;
      const target = e.target;
      if (target instanceof HTMLElement && (target.matches("input, textarea, select") || target.isContentEditable)) return;
      if (e.key.toLowerCase() === "u" && !operationBusy && !locked && branch) { e.preventDefault(); openPull(document.activeElement as HTMLElement); }
      if (e.key.toLowerCase() === "p" && !operationBusy && !locked && branch) { e.preventDefault(); openPush(document.activeElement as HTMLElement); }
    }
    document.addEventListener("keydown", keys); return () => document.removeEventListener("keydown", keys);
  });
  useEffect(() => {
    if (!pull?.preview) return;
    if (pull.report?.outcome === "needs_confirmation") return;
    if (pull.preview.branches_token !== branches?.token || pull.preview.remotes_token !== remotes?.token) {
      setPull({ ...pull, preview: null, error: "Repository context changed. Reload the preview before confirming.", report: null });
    }
  }, [branches?.token, remotes?.token]);
  useEffect(() => {
    if (!push || push.report || push.operationId || pushContextRef.current === context) return;
    pushContextRef.current = context;
    if (push.local || push.observation || push.confirmation) setPush({ ...push, local: null, observation: null, confirmation: null, typed: "", error: "Repository context changed. Prepare and observe the destination again.", upstreamBlocked: null });
  }, [context]);
  function close(which: "pull" | "push") {
    which === "pull" ? setPull(null) : setPush(null);
    queueMicrotask(() => { if (opener.current?.isConnected) opener.current.focus(); });
  }
  async function openPull(from: HTMLElement | null) {
    if (!branch || locked || operationBusy) return;
    opener.current = from;
    const snapshot = contextRef.current;
    setPull({ preview: null, error: null, report: null, operationId: null, progress: null, cancelling: false, confirmingNew: false });
    try { const preview = await invoke<PullPreview>("pull_preview", { path }); if (contextRef.current !== snapshot) return; setPull(p => p ? { ...p, preview } : p); }
    catch (error) { setPull(p => p ? { ...p, error: errorMessage(error) } : p); }
  }
  async function reloadPullPreview() {
    if (!pull || operationBusy) return;
    const snapshot = contextRef.current;
    setPull({ ...pull, preview: null, error: null, report: null, operationId: null, progress: null, confirmingNew: false });
    try { const preview = await invoke<PullPreview>("pull_preview", { path }); if (contextRef.current === snapshot) setPull(p => p ? { ...p, preview, error: null } : p); }
    catch (error) { setPull(p => p ? { ...p, error: errorMessage(error) } : p); }
  }
  function openPush(from: HTMLElement | null) {
    if (!branch || locked || operationBusy) return;
    opener.current = from;
    pushContextRef.current = context;
    setPush({ mode: "normal", remote: branch?.config.remote ?? "", destination: branch?.config.merge?.replace(/^refs\/heads\//, "") ?? branch?.name ?? "", setUpstream: false, upstreamBlocked: null, local: null, observation: null, confirmation: null, typed: "", report: null, check: null, error: null, operationId: null, progress: null, cancelling: false });
  }
  async function observePull(confirmingNew = false) {
    const p = pull; if (!p?.preview || p.preview.blocked || operationBusy) return;
    const id = confirmingNew && p.report ? p.report.operation_id : newSyncOperationId(); const preview = p.preview;
    setPull({ ...p, operationId: id, progress: null, cancelling: false, confirmingNew }); onNetwork(true);
    try {
      const report = await runPull(invoke as Invoke, listen as Listen, confirmingNew ? "confirm_pull" : "pull_branch", confirmingNew
        ? confirmPullArgs(path, p.report!, preview.tracking_id!)
        : pullBranchArgs(path, preview, id), id,
      progress => setPull(s => s?.operationId === id ? { ...s, progress } : s));
      setPull(s => s?.operationId === id ? { ...s, operationId: null, report, progress: null, confirmingNew: false, preview: report.outcome === "needs_confirmation" ? { ...preview, tracking_id: report.fetched_id, ahead: report.ahead, behind: report.behind, incoming: report.incoming, incoming_count: report.incoming_count } : s.preview } : s);
      onFinished(path, pullOutcomeText(report));
    } catch (error) { setPull(s => s?.operationId === id ? { ...s, operationId: null, preview: null, report: null, error: errorMessage(error) } : s); onFinished(path, "Pull finished with an error; repository state refreshed."); }
    finally { onNetwork(false); }
  }
  function cancelNetwork() {
    const id = pull?.operationId ?? push?.operationId; if (!id) return;
    setPull(s => s?.operationId === id ? { ...s, cancelling: true } : s);
    setPush(s => s?.operationId === id ? { ...s, cancelling: true } : s);
    void invoke("cancel_fetch", { operationId: id }).catch(error => {
      setPull(s => s?.operationId === id ? { ...s, cancelling: false, error: `Could not request cancellation: ${error}` } : s);
      setPush(s => s?.operationId === id ? { ...s, cancelling: false, error: `Could not request cancellation: ${error}` } : s);
    });
  }
  function updatePush(change: Partial<PushDialog>) { setPush(s => s ? { ...s, ...change, ...(Object.keys(change).some(k => ["remote","destination","mode","setUpstream"].includes(k)) ? { local:null, observation:null, confirmation:null, typed:"", report:null, check:null, error:null, upstreamBlocked:null } : {}) } : s); }
  async function prepareLocal() {
    const s = push; if (!s?.remote || !s.destination || operationBusy) return;
    updatePush({ local:null, observation:null, confirmation:null, report:null, check:null, error:null });
    try { const local = await invoke<PushPreview>("push_local_preview", pushLocalPreviewArgs(path, s.remote, s.destination, s.mode, s.setUpstream));
      setPush(p => p && p.remote===s.remote && p.destination===s.destination && p.mode===s.mode && p.setUpstream===s.setUpstream
        ? {...p,local: local.upstream_unavailable_reason && local.set_upstream ? null : local, setUpstream: local.upstream_unavailable_reason ? false : p.setUpstream, upstreamBlocked:local.upstream_unavailable_reason, error:local.upstream_unavailable_reason && local.set_upstream ? "Fetch and push destinations differ. Upstream was turned off; prepare the preview again to continue without configuring it." : null} : p); }
    catch (error) { setPush(p => p ? {...p,error:errorMessage(error)} : p); }
  }
  async function observeRemote() {
    const s=push; if (!s?.local || operationBusy) return; const id=newSyncOperationId(); const preview=s.local;
    setPush({...s,operationId:id,error:null,progress:null,cancelling:false}); onNetwork(true);
    try { const observation=await invoke<PushObservation>("push_observe_remote",{path,previewToken:preview.preview_token,operationId:id});
      setPush(p=>p?.operationId===id?{...p,operationId:null,observation,confirmation:null,error:null,progress:null}:p);
    } catch(error) { setPush(p=>p?.operationId===id?{...p,operationId:null,local:null,observation:null,confirmation:null,error:errorMessage(error)}:p); }
    finally { onNetwork(false); }
  }
  async function confirmPush() {
    const s=push; const obs=s?.observation; if (!s || !obs || obs.preparation.state!=="confirmable" || operationBusy) return;
    const token=obs.preparation.confirmation_token; const typed=s.mode==="force_with_lease"?s.typed:null;
    try { const confirmation=await invoke<PushConfirmation>("push_validate_confirmation",{path,confirmationToken:token,typedDestination:typed}); setPush(p=>p?.observation?.preparation.state==="confirmable"&&p.observation.preparation.confirmation_token===token?{...p,confirmation,error:null}:p); }
    catch(error) { setPush(p=>p?{...p,local:null,observation:null,confirmation:null,error:errorMessage(error)}:p); }
  }
  async function executePush() {
    const s=push; const obs=s?.observation; const confirmation=obs?.preparation.state==="confirmable"?obs.preparation:null;
    if(!s||!confirmation||!s.confirmation||operationBusy) return;
    const id=newSyncOperationId(); const token=confirmation.confirmation_token; const typed=s.mode==="force_with_lease"?s.typed:null;
    setPush({...s,operationId:id,progress:null,cancelling:false,error:null}); onNetwork(true);
    try { const report=await runPush(invoke as Invoke,listen as Listen,{path,confirmationToken:token,typedDestination:typed,operationId:id},id,p=>setPush(x=>x?.operationId===id?{...x,progress:p}:x));
      setPush(x=>x?.operationId===id?{...x,operationId:null,progress:null,report,confirmation:null}:x);
      onFinished(path,report.outcome==="remote_unknown"?"Push result is unknown; remote verification is available.":`Push result: ${report.outcome}.`);
    } catch(error) { setPush(x=>x?.operationId===id?{...x,operationId:null,progress:null,error:errorMessage(error),local:null,observation:null,confirmation:null}:x); onFinished(path,"Push finished with an error; repository state refreshed."); }
    finally { onNetwork(false); }
  }
  async function verifyRemote() {
    const s=push; const report=s?.report; if(!s||!report?.verification_token||operationBusy) return; const id=newSyncOperationId(); setPush({...s,operationId:id,cancelling:false,error:null}); onNetwork(true);
    try {const check=await invoke<RemoteCheck>("push_recheck_remote",{path,verificationToken:report.verification_token,operationId:id}); setPush(p=>p?.operationId===id?{...p,operationId:null,check}:p);}
    catch(error){setPush(p=>p?.operationId===id?{...p,operationId:null,error:errorMessage(error)}:p);}
    finally{onNetwork(false);onFinished(path,"Remote verification finished; repository state refreshed.");}
  }
  const onEscape = (event: SyntheticEvent<HTMLDialogElement>) => { if(operationBusy){event.preventDefault();return;} event.preventDefault(); if(pull) close("pull"); else close("push"); };
  return <section className="reference-group sync-group" aria-label="Branch synchronization">
    <h2>Sync</h2>
    {branches?.head.state === "detached" && <p className="muted">Detached HEAD: pull and push require a current local branch.</p>}
    {branch && <>
      <p>Current branch <code>{branch.name}</code> · <Id id={branch.id}/></p>
      {branch.upstream ? <p>Upstream <code>{branch.upstream.name}</code> · {branch.upstream.gone ? "missing" : `${branch.upstream.ahead ?? "?"} ahead / ${branch.upstream.behind ?? "?"} behind`} <span className="muted">(last fetched refs)</span></p> : <p>No upstream is configured.</p>}
      {branch.upstream?.gone && <p className="sync-warning">The tracked remote branch is missing locally. Last fetched refs do not prove current server state.</p>}
      <div className="branch-actions">
        <button className="status-action" type="button" title="Ctrl+U" disabled={locked||operationBusy} onClick={e=>void openPull(e.currentTarget)}>Pull… <kbd>Ctrl+U</kbd></button>
        <button className="status-action" type="button" title="Ctrl+P" disabled={locked||operationBusy} onClick={e=>openPush(e.currentTarget)}>Push… <kbd>Ctrl+P</kbd></button>
      </div>
    </>}
    {pull && <dialog className="dialog branch-dialog sync-dialog" aria-labelledby="sync-pull-title" ref={node=>{pullRef.current=node;if(node&&!node.open)dialogShow(node);}} onCancel={onEscape}>
      <form onSubmit={e=>{e.preventDefault();if(pull.report?.outcome==="needs_confirmation") void observePull(true); else void observePull(false);}}>
        <h2 id="sync-pull-title">Pull · fast-forward only</h2>
        {!pull.preview&&!pull.error&&<p role="status">Reading local branch and upstream state…</p>}
        {pull.preview && <>
          <dl><dt>Local branch</dt><dd><code>{pull.preview.head.state==="attached"?pull.preview.head.name:pull.preview.head.state}</code> · <Id id={pull.preview.head.state==="attached"?pull.preview.head.id:pull.preview.head.state==="detached"?pull.preview.head.id:null}/></dd>
          <dt>Remote / upstream</dt><dd><code>{pull.preview.remote??"none"}</code> / <code>{pull.preview.merge??"none"}</code></dd>
          <dt>Effective fetch URL</dt><dd><code>{pull.preview.url??"unavailable"}</code></dd>
          <dt>Tracking ref (last fetch)</dt><dd><code>{pull.preview.upstream??"none"}</code> · <Id id={pull.preview.tracking_id}/></dd>
          <dt>Local relation (last fetch)</dt><dd>{pull.preview.ahead??"?"} ahead / {pull.preview.behind??"?"} behind</dd>
          <dt>Incoming commits</dt><dd>{pull.preview.incoming_count??"unknown"} total{pull.preview.incoming.length>0&&<ul>{pull.preview.incoming.map(c=><li key={c.id}><Id id={c.id}/> {c.subject}</li>)}</ul>}</dd>
          <dt>Untracked files</dt><dd>{pull.preview.untracked}</dd></dl>
          <p className="muted">Ahead/behind and incoming commits reflect the last fetch. Pull will fetch the current upstream after you confirm.</p>
          {pull.preview.blocked&&<p className="error-message" role="alert">Pull refused: {pull.preview.blocked}</p>}
        </>}
        {pull.report && <div className={pull.report.outcome==="fast_forwarded"?"":"sync-warning"} role="status"><p>{pullOutcomeText(pull.report)}</p><p>Fetch: {pull.report.fetch?.outcome??"not run"}{pull.report.fetch?.message&&`: ${pull.report.fetch.message}`}</p>{pull.report.fetch?.changes?.length ? <ul aria-label="Fetch reference changes">{pull.report.fetch.changes.map(c=><li key={c.refname}><code>{refChangeText(c)}</code></li>)}</ul> : pull.report.fetch?.changes?.length===0 ? <p>Fetch reports no remote-tracking ref changes.</p> : pull.report.fetch&&<p>Fetch reference changes are unknown.</p>}{!!pull.report.fetch?.other_changes?.length&&<><p>Other refs changed while Git ran (not necessarily due to this fetch):</p><ul>{pull.report.fetch.other_changes.map(c=><li key={c.refname}><code>{refChangeText(c)}</code></li>)}</ul></>}<p>Local integration: <code>{pull.report.outcome}</code>; branch {shortRef(pull.report.refname)} <Id id={pull.report.old_id}/> → <Id id={pull.report.new_id}/></p>{pull.report.head&&<p>HEAD after integration: {headText(pull.report.head)}</p>}{pull.report.incoming_count!==null&&pull.report.incoming_count>0&&<><p>Incoming at fetched OID: {pull.report.incoming_count} total</p><ul>{pull.report.incoming.map(c=><li key={c.id}><Id id={c.id}/> {c.subject}</li>)}</ul></>}{pull.report.ref_changes?.length ? <ul aria-label="Local integration ref changes">{pull.report.ref_changes.map(c=><li key={c.refname}><code>{refChangeText(c)}</code></li>)}</ul> : pull.report.ref_changes?.length===0 ? <p>Integration reports no local ref changes.</p> : pull.report.outcome==="unknown"&&<p>Local ref changes are unknown.</p>}{pull.report.message&&<p>{pull.report.message}</p>}{pull.report.orig_head&&<p>ORIG_HEAD: <Id id={pull.report.orig_head}/></p>}{pull.report.clean===false&&<p>Local state is not clean (a submodule or file change may remain).</p>}{pull.report.clean===null&&pull.report.outcome==="unknown"&&<p>Local worktree state is unknown.</p>}</div>}
        {pull.error&&<p role="alert" className="error-message">{pull.error}</p>}
        {pull.operationId&&<div aria-busy="true"><p role="status">{pull.cancelling?"Cancelling…":pull.progress?phaseText(pull.progress):"Starting pull…"}</p>{pull.progress?.cancellable===false&&<p className="muted">Fast-forward has started and cannot be interrupted.</p>}<progress aria-label="Pull in progress"/><button type="button" className="status-action" disabled={pull.cancelling||pull.progress?.cancellable===false} onClick={cancelNetwork}>Cancel pull</button></div>}
        <footer><button type="button" data-cancel autoFocus className="button button-secondary" disabled={!!pull.operationId} onClick={()=>close("pull")}>Cancel</button>
          {pull.report?.outcome==="needs_confirmation"&&<><p className="sync-warning">The remote branch changed after the first preview. Review the new OID and incoming commits, then confirm this exact fetched commit. GitMiro will not fetch again.</p><button className="button button-primary" type="submit" disabled={!!pull.operationId}>Confirm updated upstream</button></>}
          {(!pull.preview||pull.error)&&<button type="button" className="button button-secondary" disabled={!!pull.operationId} onClick={()=>void reloadPullPreview()}>Reload preview</button>}
          {!pull.report&&<button className="button button-primary" type="submit" disabled={!pull.preview||!!pull.preview.blocked||!!pull.error||!!pull.operationId}>Confirm pull</button>}
          {pull.report&&pull.report.outcome!=="needs_confirmation"&&<button type="button" className="button button-primary" onClick={()=>close("pull")}>Done</button>}
        </footer>
      </form>
    </dialog>}
    {push&&<dialog className="dialog branch-dialog sync-dialog" aria-labelledby="sync-push-title" ref={node=>{pushRef.current=node;if(node&&!node.open){dialogShow(node);node.querySelector<HTMLElement>("[data-cancel]")?.focus();}}} onCancel={onEscape}>
      <form onSubmit={e=>{e.preventDefault();if(push.report?.outcome==="remote_unknown")void verifyRemote();else if(push.confirmation)void executePush();else if(push.observation)void confirmPush();else if(push.local)void observeRemote();else void prepareLocal();}}>
        <h2 id="sync-push-title">{push.mode==="force_with_lease"?"Force push with lease":"Push branch"}</h2>
        {!push.observation&&!push.report&&<>
          <label htmlFor="sync-remote">Remote</label><select id="sync-remote" value={push.remote} disabled={!!push.operationId} onChange={e=>updatePush({remote:e.target.value})}><option value="">Choose a remote…</option>{remoteNames.map(n=><option key={n}>{n}</option>)}</select>
          <label htmlFor="sync-destination">Remote branch under refs/heads/</label><input id="sync-destination" value={push.destination} disabled={!!push.operationId} onChange={e=>updatePush({destination:e.target.value})}/>
          <div className="branch-actions"><button type="button" className={push.mode==="normal"?"button button-primary":"button button-secondary"} onClick={()=>updatePush({mode:"normal"})}>Normal push</button><button type="button" className={push.mode==="force_with_lease"?"button button-danger":"button button-secondary"} onClick={()=>updatePush({mode:"force_with_lease"})}>Force-with-lease…</button></div>
          {push.mode==="force_with_lease"&&<p className="error-message">This rewrites the remote branch history. Commits listed as lost may no longer be reachable from this branch.</p>}
          <label className="amend-option"><input type="checkbox" checked={push.setUpstream} disabled={!!push.operationId||!push.remote||!push.destination||push.upstreamBlocked==="fetch_destination_not_shared"} onChange={e=>updatePush({setUpstream:e.target.checked})}/> Configure upstream after a successful push (optional)</label>
          {push.upstreamBlocked==="fetch_destination_not_shared"&&<p className="sync-warning">Fetch and push destinations differ. A reliable local tracking branch cannot be configured automatically.</p>}
          {push.local&&<dl><dt>Local source</dt><dd><code>{push.local.source_ref}</code> <Id id={push.local.source_id}/></dd><dt>Push URL</dt><dd><code>{push.local.push_url}</code></dd><dt>Remote destination / refspec</dt><dd><code>{push.local.destination}</code> · <code>{push.local.refspec}</code></dd><dt>Current upstream</dt><dd><code>{push.local.current_upstream??"none"}</code></dd></dl>}
        </>}
        {push.observation&&<><dl><dt>Remote destination</dt><dd><code>{push.observation.remote}</code> / <code>{push.observation.destination}</code></dd><dt>Push URL</dt><dd><code>{push.observation.push_url}</code></dd><dt>Exact refspec</dt><dd><code>{push.observation.refspec}</code></dd><dt>Source OID</dt><dd><Id id={push.observation.source_id}/></dd><dt>Observed remote OID</dt><dd>{push.observation.remote_state.state==="present"?<Id id={push.observation.remote_state.id}/>:"Branch absent"}</dd></dl>
          {push.observation.preparation.state==="security_refusal"?<p role="alert" className="error-message">Push refused: {push.observation.preparation.message}</p>:<><Graph graph={push.observation.preparation.graph} mode={push.mode}/>{push.mode==="force_with_lease"&&<><p className="error-message"><strong>History rewrite warning:</strong> the lease expects {push.observation.remote_state.state==="present"?push.observation.remote_state.id:"an absent branch"}.</p><label htmlFor="sync-type-destination">Type exactly <code>{push.observation.destination.replace(/^refs\/heads\//,"")}</code> to confirm</label><input id="sync-type-destination" autoComplete="off" value={push.typed} onChange={e=>updatePush({typed:e.target.value})}/></>}</>}
        </>}
        {push.confirmation&&<p role="status">Confirmation revalidated by Rust for <code>{push.confirmation.refspec}</code>. Review the final report before execution.</p>}
        {push.report&&<div role="status" className={push.report.outcome==="remote_unknown"?"sync-warning":""}><p>Remote result: <strong>{push.report.outcome}</strong>.</p><p>Expected destination state: {push.report.expected_remote.state==="present"?shortOid(push.report.expected_remote.id):"absent"}.</p><p>Tracking update: {push.report.tracking?.state??"not reported"}{push.report.tracking?.message&&`: ${push.report.tracking.message}`}. Upstream update: {push.report.upstream?.state??"not reported"}{push.report.upstream?.message&&`: ${push.report.upstream.message}`}</p>{push.report.outcome==="remote_unknown"&&<p>GitMiro cannot confirm whether the server received the push. Verify remote reads the frozen destination and never retries the push.</p>}</div>}
        {push.check&&<p role="status">Remote state observed now: <strong>{push.check.comparison}</strong>. This read cannot prove which operation caused the state.</p>}
        {push.error&&<p role="alert" className="error-message">{push.error}</p>}
        {push.operationId&&<div aria-busy="true"><p role="status">{push.cancelling?"Cancellation requested; waiting for Git…":push.progress?phaseText(push.progress):"Checking remote…"}</p>{push.progress?.cancellable===false&&<p className="muted">This phase cannot be interrupted.</p>}<progress aria-label="Push operation in progress"/><button type="button" className="status-action" disabled={push.cancelling||push.progress?.cancellable===false} onClick={cancelNetwork}>Cancel network operation</button></div>}
        <footer><button data-cancel autoFocus type="button" className="button button-secondary" disabled={!!push.operationId} onClick={()=>close("push")}>Cancel</button>
          {!push.observation&&!push.report&&<button className="button button-primary" type="button" disabled={!push.remote||!push.destination||!!push.operationId} onClick={()=>push.local?void observeRemote():void prepareLocal()}>{push.local?"Observe remote…":"Prepare preview"}</button>}
          {push.observation?.preparation.state==="confirmable"&&!push.confirmation&&!push.report&&<button className="button button-primary" type="button" disabled={push.mode==="force_with_lease"&&push.typed!==push.observation.destination.replace(/^refs\/heads\//,"")} onClick={()=>void confirmPush()}>Validate confirmation</button>}
          {push.confirmation&&!push.report&&<button className={push.mode==="force_with_lease"?"button button-danger":"button button-primary"} type="submit" disabled={!!push.operationId||push.mode==="force_with_lease"&&push.typed!==push.confirmation.destination.replace(/^refs\/heads\//,"")}>{push.mode==="force_with_lease"?"Rewrite remote branch":"Confirm push"}</button>}
          {push.report?.outcome==="remote_unknown"&&push.report.verification_token&&<button type="button" className="button button-primary" disabled={!!push.operationId||!!push.check} onClick={()=>void verifyRemote()}>Verify remote</button>}
          {(push.report||push.check)&&<button type="button" className="button button-primary" onClick={()=>close("push")}>Done</button>}
        </footer>
      </form>
    </dialog>}
  </section>;
}
function Graph({graph,mode}:{graph:PushGraph;mode:PushMode}) { return <div><p>{graph.outgoing_count} outgoing commit(s). Remote is {graph.remote_is_ancestor===null?"not verifiably related":graph.remote_is_ancestor?"an ancestor of source":"not an ancestor of source"}.</p>{mode==="force_with_lease"&&<><p><strong>{graph.lost_count} commit(s)</strong> will no longer be reachable from this remote branch:</p>{graph.lost_ids.length?<ul>{graph.lost_ids.map(id=><li key={id}><Id id={id}/></li>)}</ul>:<p>None listed.</p>}</>}</div>;}
