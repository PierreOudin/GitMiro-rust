// GM-80: resolve a conflicting file block by block, preview the result, edit it by hand, then write it after an
// explicit confirmation. Nothing here writes: `onApply` asks Rust, which checks the snapshot token first.
import { Fragment, useEffect, useRef, useState } from "react";
import {
  type BlockChoice,
  type ConflictDraft,
  type ReadyBlocks,
  type Resolution,
  type Side,
  WHOLE_CHOICES,
  blocksOf,
  choiceLabel,
  editableText,
  lineBody,
  markerLine,
  restoreDraft,
  resultLines,
  resultText,
  sameResult,
  toggleLine,
  wholeChoice,
} from "./conflict-blocks";

// Stable, so React opens the dialog only when it mounts.
function openModal(dialog: HTMLDialogElement | null) {
  if (dialog && !dialog.open) dialog.showModal();
}

function Line({ line }: { line: string }) {
  const body = lineBody(line);
  return (
    <span className="diff-text">
      {body.split("\r").map((part, index) => (
        <Fragment key={index}>
          {index > 0 && <span className="diff-cr" title="Carriage return">␍</span>}
          {part}
        </Fragment>
      ))}
      {!line.endsWith("\n") && <span className="conflict-no-newline"> (no newline at end of file)</span>}
    </span>
  );
}

const SIDE_LABEL: Record<Side, string> = { current: "Current", incoming: "Incoming" };

export function ConflictResolver({ path, blocks, draft, busy, error, onDraft, onApply, onReload }: {
  path: string;
  blocks: ReadyBlocks;
  draft: ConflictDraft | undefined;
  busy: boolean;
  error: string | null;
  onDraft: (draft: ConflictDraft) => void;
  onApply: (resolution: Resolution, stage: boolean) => void;
  onReload: () => void;
}) {
  const list = blocksOf(blocks.chunks);
  const [initial] = useState(() => restoreDraft(draft, blocks.chunks));
  const [choices, setChoices] = useState(initial.choices);
  const [edited, setEdited] = useState(initial.edited);
  const [confirming, setConfirming] = useState(false);
  const applyRef = useRef<HTMLButtonElement>(null);
  const editRef = useRef<HTMLButtonElement>(null);
  // Set by an action that removes or disables the focused control: the control to focus once rendered.
  const focusAfterRef = useRef<"edit" | "apply" | null>(null);

  useEffect(() => {
    onDraft({ chunks: JSON.stringify(blocks.chunks), choices, edited });
  }, [choices, edited]);
  useEffect(() => {
    if (focusAfterRef.current) (focusAfterRef.current === "edit" ? editRef : applyRef).current?.focus();
    focusAfterRef.current = null;
  });

  const left = choices.filter((choice) => !choice).length;
  const preview = resultText(blocks.chunks, choices, blocks.newline);
  const text = edited ?? (preview === null ? null : editableText(preview));
  const marker = text === null ? null : markerLine(text);
  const locked = edited !== null;
  const lineCount = !text ? 0 : text.split("\n").length - (text.endsWith("\n") ? 1 : 0);

  function choose(index: number, choice: BlockChoice | null) {
    setChoices((current) => current.map((old, position) => (position === index ? choice : old)));
  }

  function apply(stage: boolean) {
    setConfirming(false);
    onApply(edited !== null ? { kind: "text", text: edited } : { kind: "blocks", choices }, stage);
  }

  let blockIndex = 0;
  return (
    <section className="conflict-blocks" aria-labelledby="conflict-blocks-title">
      <header className="conflict-blocks-header">
        <h3 id="conflict-blocks-title" tabIndex={-1}>Resolve by blocks</h3>
        <p role="status">
          {left ? `${left} of ${list.length} ${list.length === 1 ? "block" : "blocks"} left to resolve`
            : `All ${list.length} ${list.length === 1 ? "block" : "blocks"} resolved`}
        </p>
        <button id="conflict-reload" className="button button-secondary" type="button" disabled={busy} onClick={onReload}>
          Reload conflict
        </button>
      </header>
      {error && <p className="error-message conflict-note" role="alert">{error}</p>}
      {blocks.edit_blocker && <p className="muted conflict-note">{blocks.edit_blocker}.</p>}
      {locked && (
        <p className="muted conflict-note" role="status">
          Block choices are locked while the result is edited by hand. Discard the edits to use them again.
        </p>
      )}
      <div className="conflict-chunks">
        {blocks.chunks.map((chunk, chunkIndex) => {
          if (chunk.kind === "common") {
            return (
              <div className="conflict-common" key={chunkIndex}>
                {chunk.lines.map((line, index) => <div className="conflict-line" key={index}><Line line={line} /></div>)}
              </div>
            );
          }
          const index = blockIndex++;
          const choice = choices[index];
          const label = choiceLabel(chunk, choice);
          const name = `Block ${index + 1} of ${list.length}`;
          return (
            <section className={`conflict-block${choice ? "" : " conflict-block-undecided"}`} aria-label={`${name}: ${label}`} key={chunkIndex}>
              <header>
                <strong>{name}</strong>
                <span className="conflict-block-state">{label}</span>
                <div className="conflict-block-actions" role="group" aria-label={`${name}: keep`}>
                  {WHOLE_CHOICES.map(([which, text]) => (
                    <button
                      className="status-action"
                      type="button"
                      key={which}
                      aria-pressed={sameResult(choice, wholeChoice(chunk, which))}
                      disabled={busy || locked}
                      onClick={() => choose(index, wholeChoice(chunk, which))}
                    >
                      {text}
                    </button>
                  ))}
                </div>
              </header>
              <div className="conflict-block-sides">
                {(["current", "incoming"] as const).map((side) => (
                  <div className={`conflict-side conflict-side-${side}`} key={side}>
                    <h4>{SIDE_LABEL[side]}</h4>
                    {chunk[side].length ? chunk[side].map((line, lineIndex) => (
                      <label className="conflict-line conflict-pick" key={lineIndex}>
                        <input
                          type="checkbox"
                          checked={choice?.[side].includes(lineIndex) ?? false}
                          disabled={busy || locked}
                          aria-label={`Keep ${side} line ${lineIndex + 1} of block ${index + 1}: ${lineBody(line).slice(0, 80)}`}
                          onChange={() => choose(index, toggleLine(choice, side, lineIndex))}
                        />
                        <Line line={line} />
                      </label>
                    )) : <p className="muted conflict-empty-side">No lines on this side.</p>}
                  </div>
                ))}
              </div>
            </section>
          );
        })}
      </div>
      <section className="conflict-result" aria-labelledby="conflict-result-title">
        <header>
          <h3 id="conflict-result-title">Result</h3>
          <span className="muted">
            {locked ? "Edited by hand" : left ? "Undecided blocks are marked" : `${lineCount} lines, as they will be written`}
          </span>
          {locked ? (
            <button
              className="button button-secondary"
              type="button"
              disabled={busy}
              onClick={() => {
                setEdited(null);
                focusAfterRef.current = "edit";
              }}
            >
              Discard edits
            </button>
          ) : (
            <button
              ref={editRef}
              className="button button-secondary"
              type="button"
              disabled={busy || left > 0 || !!blocks.edit_blocker}
              title={left ? "Resolve every block to edit the result" : blocks.edit_blocker ?? undefined}
              onClick={() => setEdited(text)}
            >
              Edit result
            </button>
          )}
          <button
            ref={applyRef}
            className="button button-primary"
            type="button"
            disabled={busy || text === null || marker !== null}
            onClick={() => setConfirming(true)}
          >
            Apply resolution…
          </button>
        </header>
        {marker !== null && (
          <p className="error-message conflict-note" role="alert">
            Line {marker} is still a conflict marker (&lt;&lt;&lt;&lt;&lt;&lt;&lt;, ||||||| or &gt;&gt;&gt;&gt;&gt;&gt;&gt;): remove it to apply the resolution.
          </p>
        )}
        {locked ? (
          <textarea
            className="conflict-edit"
            aria-label="Result, edited by hand"
            value={edited}
            disabled={busy}
            spellCheck={false}
            wrap="off"
            autoFocus
            onChange={(event) => setEdited(event.target.value)}
          />
        ) : (
          <div className="conflict-preview-lines" role="region" aria-label="Result preview" tabIndex={0}>
            {resultLines(blocks.chunks, choices).map((line, index) => "undecided" in line ? (
              <div className="conflict-line conflict-undecided" key={index}>Block {line.undecided + 1} is undecided</div>
            ) : (
              <div className={`conflict-line${line.block === null ? "" : " conflict-kept"}`} key={index}><Line line={line.text} /></div>
            ))}
          </div>
        )}
      </section>
      {confirming && (
        // Modal: the page behind is inert. Escape presses Cancel (App's key handler), which writes nothing.
        <dialog className="dialog" aria-labelledby="conflict-confirm-title" aria-describedby="conflict-confirm-body" ref={openModal}>
          <h2 id="conflict-confirm-title">Write the resolution?</h2>
          <div id="conflict-confirm-body" className="conflict-confirm">
            <p>
              GitMiro replaces the content of <code>{path}</code> in the working tree with the result shown
              ({lineCount} {lineCount === 1 ? "line" : "lines"}{blocks.newline === "\r\n" ? ", CRLF line endings" : ""}).
            </p>
            <p><strong>Write and stage</strong> also stages it: the conflict is then resolved in the index, ready to commit.</p>
            <p><strong>Write file only</strong> leaves the conflict in the index; stage the file later.</p>
            <p className="muted">Nothing is written if the file, its index entries or its attributes changed since the conflict was loaded.
              The file's current content, including any edits made by hand, is first backed up in the Git folder (<code>gitmiro/conflict-backups</code>).</p>
          </div>
          <footer>
            <button
              className="button button-secondary"
              type="button"
              data-cancel
              autoFocus
              onClick={() => {
                setConfirming(false);
                focusAfterRef.current = "apply";
              }}
            >
              Cancel
            </button>
            <button className="button button-secondary" type="button" onClick={() => apply(false)}>Write file only</button>
            <button className="button button-primary" type="button" onClick={() => apply(true)}>Write and stage</button>
          </footer>
        </dialog>
      )}
    </section>
  );
}
