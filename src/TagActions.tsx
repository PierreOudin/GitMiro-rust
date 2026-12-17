import { invoke } from "@tauri-apps/api/core";
import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { type CheckoutPreparation, checkoutConfirmable, checkoutHeadLabel, creationTarget, deleteSnapshotMatches } from "./tag-actions";
import { TagPublish } from "./TagPublish";

type TagMode = "lightweight" | "annotated";
type Tag = {
  name: string | null; refname: string | null; ref_object_id: string | null; ref_object_type: string | null; mode: TagMode | null;
  tag_object_id: string | null; target_object_id: string | null; target_object_type: string | null; commit_id: string | null; tagger: string | null; tagger_date: string | null;
  message: string | null; message_has_invalid_utf8: boolean; signature_present: boolean; resolved: boolean; unavailable_reason: string | null; mutable: boolean;
};
type TagList = { tags: Tag[]; token: string };
type CreateRequest = { name: string; commit_id: string; mode: TagMode; message: string | null; sign: boolean };
type CreatePreparation = { signature_required: boolean; token: string };
type DeletePreparation = { refname: string; ref_object_id: string; commit_id: string | null; token: string };
type Props = { path: string; head: string | null; refreshKey: string; selectedCommit: { id: string; subject: string; author: string; date: string } | null; busy: boolean; onNavigate: (refname: string, commitId: string) => void; onChanged: () => void;
  /** Runs the confirmed detached checkout and refreshes the repository; resolves to the error, if any. */
  onCheckout: (preparation: CheckoutPreparation) => Promise<string | null>;
  /** GM-103 publication: remote names and the token of the remote list they come from; the sync network callbacks. */
  remotes: string[]; remotesToken: string; onNetwork: (busy: boolean) => void; onFinished: (path: string, message: string) => void };

export function TagActions({ path, head, refreshKey, selectedCommit, busy, onNavigate, onChanged, onCheckout, remotes, remotesToken, onNetwork, onFinished }: Props) {
  const [list, setList] = useState<TagList | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [createOpen, setCreateOpen] = useState(false);
  const [selected, setSelected] = useState<Tag | null>(null);
  const [name, setName] = useState("");
  const [commitId, setCommitId] = useState(head ?? "");
  const [mode, setMode] = useState<TagMode>("lightweight");
  const [message, setMessage] = useState("");
  const [sign, setSign] = useState(false);
  const [createPreparation, setCreatePreparation] = useState<CreatePreparation | null>(null);
  const [working, setWorking] = useState(false);
  const [confirmDelete, setConfirmDelete] = useState(false);
  const [deletePreparation, setDeletePreparation] = useState<DeletePreparation | null>(null);
  const [checkoutPreparation, setCheckoutPreparation] = useState<CheckoutPreparation | null>(null);
  // A refused checkout often comes with changed refs, whose refresh resets this panel: keep its error until another try.
  const [checkoutFailure, setCheckoutFailure] = useState<string | null>(null);
  const [publishOpen, setPublishOpen] = useState(false);
  const publishButton = useRef<HTMLButtonElement>(null);
  const [notice, setNotice] = useState("");
  const createDialog = useRef<HTMLDialogElement>(null);
  const actionDialog = useRef<HTMLDialogElement>(null);
  const opener = useRef<HTMLElement | null>(null);
  const cancelButton = useRef<HTMLButtonElement>(null);
  const listRequest = useRef(0);

  async function reload() {
    const request = ++listRequest.current;
    try { const result = await invoke<TagList>("list_tags", { path }); if (request === listRequest.current) { setList(result); setError(null); } }
    catch (e) { if (request === listRequest.current) setError(String(e)); }
  }
  useEffect(() => {
    setList(null); setSelected(null); setCreateOpen(false); setConfirmDelete(false); setDeletePreparation(null); setCheckoutPreparation(null); setPublishOpen(false); setError(null); setNotice("");
    void reload();
    return () => { listRequest.current++; };
  }, [path, refreshKey]);
  useEffect(() => setCheckoutFailure(null), [path]);
  useEffect(() => { createOpen ? createDialog.current?.showModal() : createDialog.current?.close(); }, [createOpen]);
  useEffect(() => { selected ? actionDialog.current?.showModal() : actionDialog.current?.close(); }, [selected]);
  useLayoutEffect(() => { if ((confirmDelete || checkoutPreparation) && !working) cancelButton.current?.focus(); }, [confirmDelete, checkoutPreparation, working]);
  function closeCreate() { setCreateOpen(false); queueMicrotask(() => opener.current?.focus()); }
  function closeAction() { setSelected(null); setConfirmDelete(false); setDeletePreparation(null); setCheckoutPreparation(null); setPublishOpen(false); queueMicrotask(() => opener.current?.focus()); }
  function closePublish() { setPublishOpen(false); queueMicrotask(() => publishButton.current?.focus()); }
  function createRequest(): CreateRequest {
    return { name: name.trim(), commit_id: commitId.trim(), mode, message: mode === "annotated" ? message : null, sign: mode === "annotated" && sign };
  }
  async function prepareCreate() {
    const request = createRequest();
    setWorking(true); setError(null);
    try {
      const preparation = await invoke<CreatePreparation>("prepare_tag_creation", { path, request });
      setCreatePreparation(preparation);
    } catch (e) { setError(String(e)); }
    finally { setWorking(false); }
  }
  async function create() {
    const request = createRequest();
    const preparation = createPreparation;
    if (!preparation) return;
    setWorking(true); setError(null);
    try {
      if (preparation.signature_required && !request.sign) throw new Error("This repository requires a signature. Select signing and review the policy again.");
      await invoke("create_tag_confirmed", { path, request, preparation });
      setNotice(`Created tag ${request.name}`); setCreateOpen(false); await reload(); onChanged();
    } catch (e) { setError(String(e)); await reload(); }
    finally { setWorking(false); }
  }
  async function remove() {
    if (!selected?.refname) return;
    setWorking(true); setError(null);
    try {
      const preparation = deletePreparation;
      if (!preparation || !deleteSnapshotMatches(selected, preparation)) {
        throw new Error("The selected tag changed. Prepare and review deletion again.");
      }
      await invoke("delete_tag_confirmed", { path, preparation, confirmation: { token: preparation.token } });
      setNotice(`Deleted tag ${selected.name ?? selected.refname}`); setSelected(null); setConfirmDelete(false); await reload(); onChanged();
    } catch (e) { setError(String(e)); await reload(); }
    finally { setWorking(false); }
  }
  async function prepareDelete() {
    if (!selected?.refname || !selected.mutable) return;
    setWorking(true); setError(null); setDeletePreparation(null); setCheckoutPreparation(null);
    try {
      const preparation = await invoke<DeletePreparation>("prepare_tag_deletion", { path, refname: selected.refname });
      if (preparation.ref_object_id !== selected.ref_object_id) throw new Error("The tag changed. Reload it and review deletion again.");
      setDeletePreparation(preparation);
      setConfirmDelete(true);
    } catch (e) { setError(String(e)); }
    finally { setWorking(false); }
  }
  // GM-103: read-only preparation; the dialog shows it and only it can be confirmed.
  async function prepareCheckout() {
    if (!selected?.refname || !selected.commit_id) return;
    setWorking(true); setError(null); setCheckoutFailure(null); setConfirmDelete(false); setDeletePreparation(null); setCheckoutPreparation(null);
    try {
      setCheckoutPreparation(await invoke<CheckoutPreparation>("prepare_tag_checkout", { path, refname: selected.refname }));
    } catch (e) { setError(String(e)); }
    finally { setWorking(false); }
  }
  // Sent once; any error drops the preparation, so trying again needs a new review and confirmation.
  async function checkout() {
    const preparation = checkoutPreparation;
    if (!selected || !preparation || !checkoutConfirmable(selected, preparation, busy)) return;
    setWorking(true); setError(null);
    const failure = await onCheckout(preparation);
    setWorking(false); setCheckoutPreparation(null);
    if (failure) {
      const message = `Tag checkout failed: ${failure} Review the tag and prepare the checkout again.`;
      setCheckoutFailure(message); await reload(); return;
    }
    setNotice(`Checked out tag ${preparation.name}: HEAD is detached at ${preparation.commit_id}`);
    closeAction(); await reload();
  }
  return <section className="reference-group tag-group" aria-label="Tags">
    <h2>Tags</h2>
    <div className="branch-actions">
      <button className="status-action" type="button" disabled={busy || working} onClick={(e) => { opener.current = e.currentTarget; setName(""); setCommitId(creationTarget(selectedCommit?.id ?? null, head)); setMode("lightweight"); setMessage(""); setSign(false); setCreatePreparation(null); setError(null); setCreateOpen(true); }}>New tag…</button>
      <button className="status-action" type="button" disabled={working} onClick={() => void reload()}>Reload</button>
    </div>
    {notice && <p className="muted" role="status">{notice}</p>}
    {error && !createOpen && !selected && <p className="error-message" role="alert">{error}</p>}
    {checkoutFailure && !selected && <p className="error-message" role="alert">{checkoutFailure}</p>}
    {!list && !error && <p className="muted">Reading tags…</p>}
    {list && list.tags.length === 0 && <p className="muted">No local tags.</p>}
    <ul>{list?.tags.map((tag, i) => <li key={tag.refname ?? `invalid-${i}`}>
      <button className="reference-item" type="button" onClick={(e) => { opener.current = e.currentTarget; setSelected(tag); setError(null); setCheckoutFailure(null); setDeletePreparation(null); setConfirmDelete(false); setCheckoutPreparation(null); setPublishOpen(false); }}>
        <span className="reference-dot" aria-hidden="true" /><span className="reference-name">{tag.name ?? "Unrepresentable tag"}</span>
      </button>
    </li>)}</ul>
    <dialog ref={createDialog} className="branch-dialog" aria-labelledby="tag-create-title" onCancel={(e) => { e.preventDefault(); if (!working) closeCreate(); }}>
      <form method="dialog" onSubmit={(e) => { e.preventDefault(); void create(); }}>
        <h2 id="tag-create-title">Create local tag</h2>
        <label>Tag name<input autoFocus required value={name} onChange={(e) => { setName(e.target.value); setCreatePreparation(null); }} disabled={working} /></label>
        {selectedCommit && selectedCommit.id === commitId && <p>Selected history commit: <strong>{selectedCommit.subject}</strong> · {selectedCommit.author} · {new Date(selectedCommit.date).toLocaleString()}<br /><code>{selectedCommit.id}</code></p>}
        <label>Target commit ID<input required spellCheck={false} value={commitId} onChange={(e) => { setCommitId(e.target.value); setCreatePreparation(null); }} disabled={working} /></label>
        <label>Type<select value={mode} onChange={(e) => { setMode(e.target.value as TagMode); setCreatePreparation(null); }} disabled={working}><option value="lightweight">Lightweight</option><option value="annotated">Annotated</option></select></label>
        {mode === "annotated" && <><label>Message<textarea value={message} onChange={(e) => { setMessage(e.target.value); setCreatePreparation(null); }} disabled={working} /></label><label><input type="checkbox" checked={sign} onChange={(e) => { setSign(e.target.checked); setCreatePreparation(null); }} disabled={working} /> Sign this tag</label></>}
        {createPreparation && <p role="status">Signature policy: {createPreparation.signature_required ? "required; this tag must be signed" : sign ? "sign this annotated tag" : "optional; this tag will not be signed"}. Review before creating.</p>}
        {error && <p className="error-message" role="alert">{error}</p>}
        <div className="branch-dialog-actions"><button className="button button-secondary" type="button" disabled={working} onClick={closeCreate}>Cancel</button>{createPreparation ? <button className="button button-primary" type="submit" disabled={working || busy || (createPreparation.signature_required && !sign)}>{working ? "Creating…" : "Confirm creation"}</button> : <button className="button button-primary" type="button" disabled={working || busy || !name.trim() || !commitId.trim()} onClick={() => void prepareCreate()}>{working ? "Reviewing…" : "Review creation"}</button>}</div>
      </form>
    </dialog>
      <dialog ref={actionDialog} className="branch-dialog" aria-labelledby="tag-detail-title" onCancel={(e) => { e.preventDefault(); if (!working) closeAction(); }}>
      {selected && <div><h2 id="tag-detail-title">{selected.name ?? "Tag details"}</h2>
        <p>Type: {selected.mode ?? "Unknown"} · Direct OID: <code>{selected.ref_object_id ?? "unavailable"}</code>{selected.tag_object_id && <> · Tag object OID: <code>{selected.tag_object_id}</code></>}</p>
        {selected.target_object_id && <p>Direct target: {selected.target_object_type ?? "object"} <code>{selected.target_object_id}</code></p>}
        {selected.commit_id ? <p>Final commit: <code>{selected.commit_id}</code></p> : <p className="muted">{selected.unavailable_reason ?? "No commit target is available."}</p>}
        {selected.tagger && <p>Tagger: {selected.tagger}{selected.tagger_date ? ` · ${selected.tagger_date}` : ""}</p>}
        {selected.signature_present && <p className="muted">Signature block detected; signature not verified.</p>}
        {selected.message_has_invalid_utf8 && <p className="muted">Annotation contains non-UTF-8 bytes; displayed with replacement characters.</p>}
        {selected.message && <pre className="tag-message">{selected.message}</pre>}
        {publishOpen ? <TagPublish path={path} tag={selected} remotes={remotes} remotesToken={remotesToken} busy={busy || working} onNetwork={onNetwork} onFinished={onFinished} onClose={closePublish} /> : <>
        {selected.commit_id && <button className="status-action" type="button" onClick={() => { onNavigate(selected.refname ?? "", selected.commit_id!); closeAction(); }}>Show commit in history</button>}
        <button id="tag-publish" ref={publishButton} className="status-action" type="button" disabled={working || busy || !selected.mutable || !!checkoutPreparation || confirmDelete} title={selected.mutable ? undefined : "Only a direct, readable local tag can be published"} onClick={() => { setError(null); setPublishOpen(true); }}>Publish tag…</button>
        <button id="tag-checkout" className="status-action" type="button" disabled={working || busy || !selected.commit_id || !selected.refname} title={selected.commit_id ? undefined : "This tag does not resolve to a commit"} onClick={() => void prepareCheckout()}>Checkout tag…</button>
        {checkoutPreparation && <div className="tag-checkout-review" role="alert" aria-labelledby="tag-checkout-title">
          <h3 id="tag-checkout-title">Check out tag {checkoutPreparation.name}?</h3>
          <p>Tag: <strong>{checkoutPreparation.name}</strong> (<code>{checkoutPreparation.refname}</code>, {checkoutPreparation.mode})</p>
          <p>Target commit: {checkoutPreparation.commit_subject}<br /><code>{checkoutPreparation.commit_id}</code></p>
          <p>Current HEAD: {checkoutHeadLabel(checkoutPreparation)}</p>
          <p>HEAD will be detached at this exact commit. No branch is created or moved; untracked and ignored files are kept.</p>
          {checkoutPreparation.blocker && <p className="error-message">Cannot check out: {checkoutPreparation.blocker}</p>}
        </div>}
        {confirmDelete && <div role="alert"><p>Delete this local tag? Its target commit and other refs will remain unchanged.</p><p>{selected.name} · {selected.ref_object_id} · {selected.mode} · {selected.target_object_id}</p></div>}
        <div className="branch-dialog-actions"><button ref={cancelButton} data-cancel autoFocus className="button button-secondary" type="button" disabled={working} onClick={confirmDelete ? () => { setConfirmDelete(false); setDeletePreparation(null); } : checkoutPreparation ? () => setCheckoutPreparation(null) : closeAction}>{confirmDelete ? "Keep tag" : checkoutPreparation ? "Cancel" : "Close"}</button>{checkoutPreparation ? <button id="tag-checkout-confirm" className="button button-primary" type="button" disabled={working || !checkoutConfirmable(selected, checkoutPreparation, busy)} onClick={() => void checkout()}>{working ? "Checking out…" : "Confirm checkout"}</button> : confirmDelete ? <button className="button button-primary" type="button" disabled={working || busy || !deletePreparation} onClick={() => void remove()}>Confirm delete</button> : <button className="button button-secondary" type="button" disabled={working || busy || !selected.mutable} onClick={() => void prepareDelete()}>Delete…</button>}</div></>}
        {(error ?? checkoutFailure) && <p className="error-message" role="alert">{error ?? checkoutFailure}</p>}
      </div>}
    </dialog>
  </section>;
}
