import { invoke } from "@tauri-apps/api/core";
import { useEffect, useRef, useState } from "react";

type TagMode = "lightweight" | "annotated";
type Tag = {
  name: string | null; refname: string | null; ref_object_id: string | null; mode: TagMode | null;
  target_object_id: string | null; commit_id: string | null; tagger: string | null; tagger_date: string | null;
  message: string | null; signature_present: boolean; resolved: boolean; unavailable_reason: string | null; mutable: boolean;
};
type TagList = { tags: Tag[]; token: string };
type CreateRequest = { name: string; commit_id: string; mode: TagMode; message: string | null; sign: boolean };
type CreatePreparation = { signature_required: boolean; token: string };
type DeletePreparation = { refname: string; ref_object_id: string; commit_id: string | null; token: string };
type Props = { path: string; head: string | null; remotes: string[]; busy: boolean; onNavigate: (refname: string, commitId: string) => void; onChanged: () => void };

export function TagActions({ path, head, remotes, busy, onNavigate, onChanged }: Props) {
  const [list, setList] = useState<TagList | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [createOpen, setCreateOpen] = useState(false);
  const [selected, setSelected] = useState<Tag | null>(null);
  const [name, setName] = useState("");
  const [commitId, setCommitId] = useState(head ?? "");
  const [mode, setMode] = useState<TagMode>("lightweight");
  const [message, setMessage] = useState("");
  const [sign, setSign] = useState(false);
  const [remote, setRemote] = useState("");
  const [working, setWorking] = useState(false);
  const [confirmDelete, setConfirmDelete] = useState(false);
  const [notice, setNotice] = useState("");
  const createDialog = useRef<HTMLDialogElement>(null);
  const actionDialog = useRef<HTMLDialogElement>(null);
  const opener = useRef<HTMLElement | null>(null);
  const listRequest = useRef(0);

  async function reload() {
    const request = ++listRequest.current;
    try { const result = await invoke<TagList>("list_tags", { path }); if (request === listRequest.current) { setList(result); setError(null); } }
    catch (e) { if (request === listRequest.current) setError(String(e)); }
  }
  useEffect(() => { setList(null); void reload(); return () => { listRequest.current++; }; }, [path]);
  useEffect(() => { createOpen ? createDialog.current?.showModal() : createDialog.current?.close(); }, [createOpen]);
  useEffect(() => { selected ? actionDialog.current?.showModal() : actionDialog.current?.close(); }, [selected]);
  function closeCreate() { setCreateOpen(false); queueMicrotask(() => opener.current?.focus()); }
  function closeAction() { setSelected(null); queueMicrotask(() => opener.current?.focus()); }
  async function create() {
    const request: CreateRequest = { name: name.trim(), commit_id: commitId.trim(), mode, message: mode === "annotated" ? message : null, sign: mode === "annotated" && sign };
    setWorking(true); setError(null);
    try {
      const preparation = await invoke<CreatePreparation>("prepare_tag_creation", { path, request });
      if (preparation.signature_required && !request.sign) throw new Error("This repository requires a signature. Select signing and retry.");
      await invoke("create_tag_confirmed", { path, request, preparation });
      setNotice(`Created tag ${request.name}`); setCreateOpen(false); await reload(); onChanged();
    } catch (e) { setError(String(e)); await reload(); onChanged(); }
    finally { setWorking(false); }
  }
  async function remove() {
    if (!selected?.refname) return;
    setWorking(true); setError(null);
    try {
      const preparation = await invoke<DeletePreparation>("prepare_tag_deletion", { path, refname: selected.refname });
      await invoke("delete_tag_confirmed", { path, preparation, confirmation: { token: preparation.token } });
      setNotice(`Deleted tag ${selected.name ?? selected.refname}`); setSelected(null); setConfirmDelete(false); await reload(); onChanged();
    } catch (e) { setError(String(e)); await reload(); onChanged(); }
    finally { setWorking(false); }
  }
  async function publish() {
    if (!selected?.refname || !remote) return;
    setWorking(true); setError(null);
    try {
      await invoke("push_local_tag", { path, remote, refname: selected.refname, expectedObjectId: selected.ref_object_id });
      setNotice(`Published ${selected.name} to ${remote}`); setSelected(null); onChanged();
    } catch (e) { setError(String(e)); await reload(); }
    finally { setWorking(false); }
  }
  return <section className="reference-group tag-group" aria-label="Tags">
    <h2>Tags</h2>
    <div className="branch-actions">
      <button className="status-action" type="button" disabled={busy || working} onClick={(e) => { opener.current = e.currentTarget; setName(""); setCommitId(head ?? ""); setMode("lightweight"); setMessage(""); setSign(false); setError(null); setCreateOpen(true); }}>New tag…</button>
      <button className="status-action" type="button" disabled={working} onClick={() => void reload()}>Reload</button>
    </div>
    {notice && <p className="muted" role="status">{notice}</p>}
    {error && !createOpen && !selected && <p className="error-message" role="alert">{error}</p>}
    {!list && !error && <p className="muted">Reading tags…</p>}
    {list && list.tags.length === 0 && <p className="muted">No local tags.</p>}
    <ul>{list?.tags.map((tag, i) => <li key={tag.refname ?? `invalid-${i}`}>
      <button className="reference-item" type="button" onClick={(e) => { opener.current = e.currentTarget; setSelected(tag); setError(null); setRemote(remotes[0] ?? ""); }}>
        <span className="reference-dot" aria-hidden="true" /><span className="reference-name">{tag.name ?? "Unrepresentable tag"}</span>
      </button>
    </li>)}</ul>
    <dialog ref={createDialog} className="branch-dialog" aria-labelledby="tag-create-title" onCancel={(e) => { e.preventDefault(); if (!working) closeCreate(); }}>
      <form method="dialog" onSubmit={(e) => { e.preventDefault(); void create(); }}>
        <h2 id="tag-create-title">Create local tag</h2>
        <label>Tag name<input autoFocus required value={name} onChange={(e) => setName(e.target.value)} disabled={working} /></label>
        <label>Target commit ID<input required spellCheck={false} value={commitId} onChange={(e) => setCommitId(e.target.value)} disabled={working} /></label>
        <label>Type<select value={mode} onChange={(e) => setMode(e.target.value as TagMode)} disabled={working}><option value="lightweight">Lightweight</option><option value="annotated">Annotated</option></select></label>
        {mode === "annotated" && <><label>Message<textarea value={message} onChange={(e) => setMessage(e.target.value)} disabled={working} /></label><label><input type="checkbox" checked={sign} onChange={(e) => setSign(e.target.checked)} disabled={working} /> Sign this tag</label></>}
        {error && <p className="error-message" role="alert">{error}</p>}
        <div className="branch-dialog-actions"><button className="button button-secondary" type="button" disabled={working} onClick={closeCreate}>Cancel</button><button className="button button-primary" type="submit" disabled={working || busy}>{working ? "Creating…" : "Create tag"}</button></div>
      </form>
    </dialog>
    <dialog ref={actionDialog} className="branch-dialog" aria-labelledby="tag-detail-title" onCancel={(e) => { e.preventDefault(); if (!working) { setConfirmDelete(false); closeAction(); } }}>
      {selected && <div><h2 id="tag-detail-title">{selected.name ?? "Tag details"}</h2>
        <p>{selected.mode ?? "Unknown type"}{selected.signature_present ? " · signature block detected" : ""}</p>
        {selected.commit_id ? <p>Commit <code>{selected.commit_id}</code></p> : <p className="muted">{selected.unavailable_reason ?? "No commit target is available."}</p>}
        {selected.message && <pre className="tag-message">{selected.message}</pre>}
        {selected.commit_id && <button className="status-action" type="button" onClick={() => { onNavigate(selected.refname ?? "", selected.commit_id!); closeAction(); }}>Show commit in history</button>}
        <label>Publish this tag to<select value={remote} onChange={(e) => setRemote(e.target.value)} disabled={working || remotes.length === 0}><option value="">Choose remote…</option>{remotes.map((r) => <option key={r} value={r}>{r}</option>)}</select></label>
        {confirmDelete && <p role="alert">Delete this local tag? Its target commit and other refs will remain unchanged.</p>}
        <div className="branch-dialog-actions"><button className="button button-secondary" type="button" disabled={working} onClick={closeAction}>Close</button>{confirmDelete ? <><button className="button button-secondary" type="button" disabled={working} onClick={() => setConfirmDelete(false)}>Keep tag</button><button className="button button-primary" type="button" disabled={working || busy} onClick={() => void remove()}>Confirm delete</button></> : <button className="button button-secondary" type="button" disabled={working || busy || !selected.mutable} onClick={() => setConfirmDelete(true)}>Delete…</button>}<button className="button button-primary" type="button" disabled={working || busy || !selected.mutable || !remote} onClick={() => void publish()}>Publish selected tag</button></div>
        {error && <p className="error-message" role="alert">{error}</p>}
      </div>}
    </dialog>
  </section>;
}
