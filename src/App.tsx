import "./App.css";
import { open } from "@tauri-apps/plugin-dialog";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { type CSSProperties, Fragment, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { cloneDestination, cloneFolderName } from "./clone";
import type { ConflictBlocks, ConflictDraft, Resolution, Side } from "./conflict-blocks";
import { ConflictResolver } from "./ConflictResolver";
import { type BranchPrompt, BranchDetails, BranchDialog } from "./BranchActions";
import {
  type Branch,
  type BranchAction,
  type Branches,
  type Invoke,
  actionBlocker,
  branchBadges,
  branchMutation,
  createRequestGuard,
  defaultUpstream,
  headText,
  readSnapshot,
  runBranchMutation,
  trackingName,
} from "./branches";
import { type RemotePrompt, FETCH_RUNNING, FetchDialog, FetchPanel, RemoteDetails, RemoteDialog } from "./RemoteActions";
import { SyncActions } from "./SyncActions";
import { TagActions } from "./TagActions";
import type { CheckoutPreparation } from "./tag-actions";
import {
  type FetchPrompt,
  type FetchRun,
  type Listen,
  type RemoteAction,
  type Remotes,
  applyProgress,
  editFields,
  fetchSummary,
  isRunning,
  newFetchPrompt,
  newOperationId,
  ownsRef,
  readRemoteSnapshot,
  remoteBadges,
  remoteMutation,
  runFetch,
} from "./remotes";
import { type Revealed, revealMessage } from "./reveal";
import {
  type Hunk,
  type HunkSelection,
  type LineSelection,
  type StatusGroup,
  diffGroupAfterChange,
  hunkRange,
  keepsShownDiff,
  lineKey,
  numberLines,
  samePathBytes,
  selectedKeys,
  selectionBlocker,
  toggleLine,
  toSelection,
  unstagesAllOfNewFile,
  wholeHunk,
} from "./diff-selection";
import { reachableCommitIds } from "./history-filter";
import { isNearEnd } from "./scroll";
import { type LoadedSettings, type Settings, applyTheme, resolveTheme } from "./theme";
import { ThemeDialog, useSystemLight } from "./ThemeSettings";

type GraphState = Record<string, string>;

type RepositorySummary = {
  path: string;
  name: string;
  branch: string;
  history_head: string | null;
  history_refs: { tips: string[]; references: GitReference[] };
  commit: CommitMetadata;
  commits: Commit[];
  has_more_commits: boolean;
  graph_state: GraphState;
  status: RepositoryStatus;
};

type CommitIdentity = { name: string | null; email: string | null };
type CommitMetadata = {
  draft: string;
  previous_message: string | null;
  local_identity: CommitIdentity;
  global_identity: CommitIdentity;
};

type RepositoryStatus = { staged: StatusEntry[]; unstaged: StatusEntry[]; truncated: boolean; merging: boolean };
type StatusEntry = { path: string; path_bytes: number[]; kind: "added" | "modified" | "removed" | "conflicting" };
type ConflictVersion = { kind: "text" | "binary" | "submodule" | "deleted" | "tooLarge"; content: string | null };
/** A Keep current / Keep incoming waiting for its confirmation, with the token of the conflict as it was shown. */
type KeepSide = { path: string; pathBytes: number[]; side: Side; version: ConflictVersion; submodule: boolean; token: string };
type FileDiff = {
  kind: "text" | "binary" | "submodule" | "conflict";
  patch: string | null;
  current: ConflictVersion | null;
  incoming: ConflictVersion | null;
  /** The diff header (blob ids, modes) that `apply_diff_selection` checks; for a conflict, the snapshot token that
   * `resolve_conflict_file` checks (GM-81); `null` for binary diffs. */
  snapshot: string | null;
  hunks: Hunk[];
};

type Commit = {
  id: string;
  subject: string;
  author: string;
  date: string;
  parents: string[];
  lane: number;
  passing_lanes: number[];
  merging_lanes: number[];
  forking_off_lanes: number[];
  child_count: number;
  references: GitReference[];
};

type GitReference = { id: string; name: string; kind: "local" | "remote" | "tag" };

type CommitPage = Pick<RepositorySummary, "commits" | "has_more_commits" | "graph_state">;

const GRAPH_LANE_WIDTH = 18;
const COMMIT_ROW_HEIGHT = 50;
const REFERENCE_GROUPS: Array<{ kind: GitReference["kind"]; label: string }> = [
  { kind: "local", label: "Local branches" },
  { kind: "remote", label: "Remotes" },
];

function referenceKey(reference: GitReference) {
  return `${reference.kind}:${reference.name}`;
}

function CommitGraph({ commit, colors }: { commit: Commit; colors: string[] }) {
  const laneX = (lane: number) => GRAPH_LANE_WIDTH * (lane + 1);
  const centerY = COMMIT_ROW_HEIGHT / 2;
  const color = (lane: number) => colors[lane % colors.length];

  return (
    <svg className="commit-graph" aria-hidden="true">
      {commit.child_count > 0 && (
        <line x1={laneX(commit.lane)} y1="0" x2={laneX(commit.lane)} y2={centerY} stroke={color(commit.lane)} />
      )}
      {commit.passing_lanes.map((lane) => (
        <line key={`pass-${lane}`} x1={laneX(lane)} y1="0" x2={laneX(lane)} y2={COMMIT_ROW_HEIGHT} stroke={color(lane)} />
      ))}
      {commit.parents.length > 0 && (
        <line x1={laneX(commit.lane)} y1={centerY} x2={laneX(commit.lane)} y2={COMMIT_ROW_HEIGHT} stroke={color(commit.lane)} />
      )}
      {commit.forking_off_lanes.map((lane) => (
        <path
          key={`fork-${lane}`}
          d={`M ${laneX(commit.lane)} ${centerY} C ${laneX(commit.lane)} ${centerY - 14}, ${laneX(lane)} 14, ${laneX(lane)} 0`}
          stroke={color(lane)}
        />
      ))}
      {commit.merging_lanes.map((lane) => (
        <path
          key={`merge-${lane}`}
          d={`M ${laneX(commit.lane)} ${centerY} C ${laneX(commit.lane)} ${centerY + 14}, ${laneX(lane)} ${COMMIT_ROW_HEIGHT - 14}, ${laneX(lane)} ${COMMIT_ROW_HEIGHT}`}
          stroke={color(lane)}
        />
      ))}
      {commit.parents.length > 1 ? (
        <rect x={laneX(commit.lane) - 5} y={centerY - 5} width="10" height="10" rx="3" fill={color(commit.lane)} />
      ) : (
        <circle cx={laneX(commit.lane)} cy={centerY} r="5" fill={color(commit.lane)} />
      )}
    </svg>
  );
}

// A carriage return stays in the text (a CRLF blob keeps it in the index) and shows as a visible mark.
function LineText({ text }: { text: string }) {
  return (
    <span className="diff-text">
      {text.split("\r").map((part, index) => (
        <Fragment key={index}>
          {index > 0 && <span className="diff-cr" title="Carriage return">␍</span>}
          {part}
        </Fragment>
      ))}
    </span>
  );
}

// The hunks of a text diff. Added and removed lines carry a native checkbox (the whole row is its label); each hunk
// has its own action. With a `blocker` (a deletion) the lines are shown without any control. An action that would
// unstage all of a staged new file is disabled: Rust refuses it, only the whole-file Unstage removes the file.
function DiffHunks({ hunks, group, keys, busy, blocker, unstagesAll, onToggle, onClear, onApply }: {
  hunks: Hunk[];
  group: StatusGroup;
  keys: ReadonlySet<string>;
  busy: boolean;
  blocker: string | null;
  unstagesAll: (selection: HunkSelection[]) => boolean;
  onToggle: (key: string) => void;
  onClear: () => void;
  onApply: (selection: HunkSelection[], noun: string) => void;
}) {
  const verb = group === "unstaged" ? "Stage" : "Unstage";
  const selection = toSelection(keys);
  const allSelected = keys.size > 0 && unstagesAll(selection);
  // A staged new file is diffed against /dev/null: always one hunk.
  const wholeFileOnly = unstagesAll(wholeHunk(hunks, 0));
  return (
    <>
      {blocker ? <p className="muted diff-note" role="status">{blocker}</p> : (
        <div className="diff-toolbar">
          <button
            className="button button-primary"
            type="button"
            disabled={busy || !keys.size || allSelected}
            onClick={() => onApply(selection, keys.size === 1 ? "1 line" : `${keys.size} lines`)}
          >
            {verb} selected lines{keys.size ? ` (${keys.size})` : ""}
          </button>
          <button className="button button-secondary" type="button" disabled={busy || !keys.size} onClick={onClear}>
            Clear selection
          </button>
          {wholeFileOnly && <p className="muted" role="status">Use Unstage on the whole file to remove a new file from the index.</p>}
        </div>
      )}
      <div className="diff-hunks">
        <div className="diff-hunks-content">
          {hunks.map((hunk, hunkIndex) => {
            const numbers = numberLines(hunk);
            const range = hunkRange(hunk);
            const position = `${hunkIndex + 1} of ${hunks.length}`;
            return (
              <section className="diff-hunk" aria-label={`Hunk ${position}, ${range}`} key={hunkIndex}>
                <header className="diff-hunk-header">
                  <code>{range}</code>
                  {!blocker && (
                    <button
                      className="status-action diff-hunk-action"
                      type="button"
                      aria-label={`${verb} hunk ${position}`}
                      disabled={busy || unstagesAll(wholeHunk(hunks, hunkIndex))}
                      onClick={() => onApply(wholeHunk(hunks, hunkIndex), `hunk ${hunkIndex + 1}`)}
                    >
                      {verb} hunk
                    </button>
                  )}
                </header>
                {hunk.lines.map((line, lineIndex) => {
                  const { old, new: added } = numbers[lineIndex];
                  const cells = (
                    <>
                      <span className="diff-number">{old ?? ""}</span>
                      <span className="diff-number">{added ?? ""}</span>
                      <span className="diff-sign" aria-hidden="true">
                        {line.kind === "added" ? "+" : line.kind === "removed" ? "-" : " "}
                      </span>
                      <LineText text={line.text} />
                    </>
                  );
                  const key = lineKey(hunkIndex, lineIndex);
                  const checked = keys.has(key);
                  return (
                    <Fragment key={lineIndex}>
                      {blocker || line.kind === "context" ? (
                        <div className={`diff-line diff-${line.kind}`}><span />{cells}</div>
                      ) : (
                        <label className={`diff-line diff-${line.kind}${checked ? " diff-line-selected" : ""}`}>
                          <input
                            type="checkbox"
                            checked={checked}
                            disabled={busy}
                            aria-label={`${line.kind === "added" ? `Added line ${added}` : `Removed line ${old}`}: ${line.text.replace(/\r/g, "").slice(0, 80)}`}
                            onChange={() => onToggle(key)}
                            onKeyDown={(event) => {
                              if (event.key === "Enter") {
                                event.preventDefault();
                                onToggle(key);
                              }
                            }}
                          />
                          {cells}
                        </label>
                      )}
                      {line.no_newline && <div className="diff-no-newline">\ No newline at end of file</div>}
                    </Fragment>
                  );
                })}
              </section>
            );
          })}
        </div>
      </div>
    </>
  );
}

const RECENT_REPOSITORIES_KEY = "gitmiro.recentRepositories";

function readRecentRepositories(): string[] {
  try {
    const value: unknown = JSON.parse(localStorage.getItem(RECENT_REPOSITORIES_KEY) ?? "[]");
    return Array.isArray(value) && value.every((path) => typeof path === "string") ? value : [];
  } catch {
    return [];
  }
}

// Stable, so React calls it only when the dialog is mounted.
function showModal(dialog: HTMLDialogElement | null) {
  dialog?.showModal();
}

function App({ initialSettings }: { initialSettings: LoadedSettings }) {
  const [settings, setSettings] = useState(initialSettings.settings);
  // The theme the dialog shows before it is saved; null shows the saved one.
  const [themePreview, setThemePreview] = useState<Settings | null>(null);
  const [themeDialogOpen, setThemeDialogOpen] = useState(false);
  const systemLight = useSystemLight();
  const theme = useMemo(() => resolveTheme(themePreview ?? settings, systemLight), [themePreview, settings, systemLight]);
  const [repository, setRepository] = useState<RepositorySummary | null>(null);
  const [repositoryEpoch, setRepositoryEpoch] = useState(0);
  const [recentRepositories, setRecentRepositories] = useState(readRecentRepositories);
  const [recentFilter, setRecentFilter] = useState("");
  const [error, setError] = useState<string | null>(null);
  const [statusError, setStatusError] = useState<string | null>(null);
  const [revealError, setRevealError] = useState<string | null>(null);
  const [opening, setOpening] = useState(false);
  const [historyFilter, setHistoryFilter] = useState("");
  const [historyTargetCommit, setHistoryTargetCommit] = useState<string | null>(null);
  const [loadingMore, setLoadingMore] = useState(false);
  const [changingStatus, setChangingStatus] = useState(false);
  const [selectedDiff, setSelectedDiff] = useState<{ path: string; pathBytes: number[]; group: StatusGroup } | null>(null);
  const [fileDiff, setFileDiff] = useState<FileDiff | null>(null);
  const [diffLoading, setDiffLoading] = useState(false);
  const [diffError, setDiffError] = useState<string | null>(null);
  // GM-80: the open conflict read by blocks (or why it cannot be), and the last refused write of it.
  const [conflictBlocks, setConflictBlocks] = useState<ConflictBlocks | { status: "error"; reason: string } | null>(null);
  const [conflictError, setConflictError] = useState<string | null>(null);
  // Block choices and edits per file (path bytes), kept while the user looks elsewhere or the view reloads.
  const conflictDraftsRef = useRef(new Map<string, ConflictDraft>());
  // Tied to the diff it was made on: a new snapshot (any change to the file's index or worktree side) drops it.
  const [lineSelection, setLineSelection] = useState<LineSelection>({ snapshot: null, keys: new Set() });
  const [commitMessage, setCommitMessage] = useState("");
  const [isAmend, setIsAmend] = useState(false);
  // A merge in progress cannot be amended (Git refuses), whatever the box was ticked to before the merge began.
  const amending = isAmend && !repository?.status.merging;
  const [committing, setCommitting] = useState(false);
  const [commitError, setCommitError] = useState<string | null>(null);
  const [identityPrompt, setIdentityPrompt] = useState<{ name: string; email: string; save: boolean } | null>(null);
  const [identityError, setIdentityError] = useState<string | null>(null);
  const [clonePrompt, setClonePrompt] = useState<{ source: string; parent: string; folder: string } | null>(null);
  const [cloning, setCloning] = useState(false);
  const [cloneError, setCloneError] = useState<string | null>(null);
  const [openGeneration, setOpenGeneration] = useState(0);
  // What the last operation is doing or did, announced politely; errors use their own role="alert" messages.
  const [activity, setActivity] = useState(initialSettings.notice ?? "");
  const selectedDiffRef = useRef<typeof selectedDiff>(null);
  const openingRef = useRef(false);
  const loadingMoreRef = useRef(false);
  const loadMoreFailedRef = useRef(false);
  const repositoryPathRef = useRef<string | null>(null);
  const fileDiffRef = useRef<FileDiff | null>(null);
  const identityOpenerRef = useRef<HTMLElement | null>(null);
  const [keepSide, setKeepSide] = useState<KeepSide | null>(null);
  const keepSideOpenerRef = useRef<HTMLElement | null>(null);
  const themeOpenerRef = useRef<HTMLElement | null>(null);
  const cloneOpenerRef = useRef<HTMLElement | null>(null);
  const cloningRef = useRef(false);
  const focusTargetRef = useRef<(() => HTMLElement | null | undefined) | null>(null);
  const changingStatusRef = useRef(false);
  const committingRef = useRef(false);
  const commitPersistTimerRef = useRef<number | null>(null);
  const diffRequestRef = useRef(0);
  const historyRequestRef = useRef(0);
  const statusRefreshRef = useRef(0);
  const repositoryHeadingRef = useRef<HTMLHeadingElement>(null);
  const recentRepositoryRefs = useRef<Array<HTMLButtonElement | null>>([]);
  // GM-89: the branch list shown in the sidebar (each confirmation reads its own), and the open confirmation.
  const [branches, setBranches] = useState<Branches | null>(null);
  const [branchesError, setBranchesError] = useState<string | null>(null);
  const [branchPrompt, setBranchPrompt] = useState<BranchPrompt | null>(null);
  const branchOpenerRef = useRef<HTMLElement | null>(null);
  const [branchGuard] = useState(createRequestGuard);
  // GM-94: the remotes shown in the sidebar (each dialog reads its own), the remote whose details are open, the open
  // remote or fetch dialog, and the running or last fetch (one at a time, kept across views until dismissed).
  const [remotes, setRemotes] = useState<Remotes | null>(null);
  const [remotesError, setRemotesError] = useState<string | null>(null);
  const [selectedRemote, setSelectedRemote] = useState<string | null>(null);
  const [remotePrompt, setRemotePrompt] = useState<RemotePrompt | null>(null);
  const [fetchPrompt, setFetchPrompt] = useState<FetchPrompt | null>(null);
  const [fetchRun, setFetchRun] = useState<FetchRun | null>(null);
  const [syncNetworkBusy, setSyncNetworkBusy] = useState(false);
  const remoteOpenerRef = useRef<HTMLElement | null>(null);
  const fetchOpenerRef = useRef<HTMLElement | null>(null);
  const fetchingRef = useRef(false);
  const pendingFetchRefreshRef = useRef<string | null>(null);
  const [remoteGuard] = useState(createRequestGuard);
  const fetching = isRunning(fetchRun);

  repositoryPathRef.current = repository?.path ?? null;
  fileDiffRef.current = fileDiff;

  // Before paint, so a theme change never shows a frame of the old colors.
  useLayoutEffect(() => applyTheme(theme), [theme]);

  // Only when a repository is opened: status refreshes replace `repository` and must not move the focus.
  useEffect(() => {
    if (openGeneration > 0) repositoryHeadingRef.current?.focus();
  }, [openGeneration]);

  useEffect(() => {
    if (!repository) return;
    let active = true;
    let unlisten: (() => void) | undefined;
    void getCurrentWindow().onFocusChanged(({ payload: focused }) => {
      if (focused) void refreshStatusAndDiff(setStatusError);
    }).then((stop) => {
      if (active) unlisten = stop;
      else stop();
    });
    return () => {
      active = false;
      unlisten?.();
    };
  }, [repository?.path]);

  // A clone error takes the focus: that announces it (a live region as well would read it twice), and a held Enter
  // cannot resubmit the form from there.
  useEffect(() => {
    if (cloneError) document.getElementById("clone-error")?.focus();
  }, [cloneError]);

  // An action that disables or removes the focused control drops the focus to <body>. Once nothing is busy, move it
  // where that action asked (the message box if that control is gone), unless the user has moved it meanwhile.
  useEffect(() => {
    const target = focusTargetRef.current;
    // A diff reloading after an action has not rendered the controls the target may name yet.
    if (!target || opening || committing || changingStatus || cloning || diffLoading) return;
    focusTargetRef.current = null;
    // A control disabled in this very render still holds the focus until Chromium's next frame: it counts as lost.
    const active = document.activeElement;
    if (active && active !== document.body && !active.matches(":disabled")) return;
    [target(), document.getElementById("commit-message")]
      .find((element) => element?.isConnected && !element.matches(":disabled"))
      ?.focus();
  });

  // Handled on the document so they work wherever the focus is, <body> included. Only refs and setters are used, so
  // the functions captured by the first render stay valid.
  useEffect(() => {
    function handleKey(event: globalThis.KeyboardEvent) {
      const dialog = document.querySelector("dialog[open]");
      if (event.key === "Escape" && dialog) {
        // Prevented here, Escape never closes the dialog natively: React state alone decides. It presses the dialog's
        // Cancel button, which a dialog disables or unmarks while Escape must not act (a commit or a clone running).
        event.preventDefault();
        dialog.querySelector<HTMLButtonElement>("button[data-cancel]:not(:disabled)")?.click();
      } else if (event.key === "Escape" && selectedDiffRef.current) {
        event.preventDefault();
        backToHistory();
      } else if (event.key === "F6") {
        // F6 / Shift+F6 move between the reference, history (or diff) and status panes, as in Windows applications.
        const panes = [...document.querySelectorAll<HTMLElement>(".reference-sidebar, .history-panel, .status-column")];
        if (!panes.length) return;
        event.preventDefault();
        const step = event.shiftKey ? -1 : 1;
        const current = panes.findIndex((pane) => pane.contains(document.activeElement));
        const start = current < 0 ? (event.shiftKey ? 0 : panes.length - 1) : current;
        for (let offset = 1; offset <= panes.length; offset++) {
          const pane = panes[(start + step * offset + panes.length * offset) % panes.length];
          const target = pane.querySelector<HTMLElement>(".reference-item-selected")
            ?? pane.querySelector<HTMLElement>("button:not(:disabled), textarea:not(:disabled)");
          if (target) return target.focus(); // skip a pane with nothing to focus (no references yet)
        }
      }
    }
    document.addEventListener("keydown", handleKey);
    return () => document.removeEventListener("keydown", handleKey);
  }, []);

  // Closes a dialog and gives the focus back to the control that opened it.
  function closeDialog(close: (prompt: null) => void, openerRef: { current: HTMLElement | null }) {
    close(null);
    const opener = openerRef.current;
    focusTargetRef.current = () => opener;
  }

  // A page still loading belongs to the history being replaced, and an earlier page failure no longer applies.
  function resetHistoryPaging() {
    historyRequestRef.current++;
    loadingMoreRef.current = false;
    loadMoreFailedRef.current = false;
    setLoadingMore(false);
  }

  function openClonePrompt() {
    cloneOpenerRef.current = document.activeElement instanceof HTMLElement ? document.activeElement : null;
    setCloneError(null);
    setClonePrompt({ source: "", parent: "", folder: "" });
  }

  async function chooseCloneParent() {
    try {
      const parent = await open({ directory: true, multiple: false });
      if (typeof parent === "string") setClonePrompt((current) => current && { ...current, parent });
    } catch (error) {
      setCloneError(String(error));
    }
  }

  async function cloneRepository() {
    if (!clonePrompt || cloningRef.current) return;
    const source = clonePrompt.source.trim();
    const destination = cloneDestination(clonePrompt.parent, clonePrompt.folder);
    if (!source || !destination) {
      setCloneError(!source ? "Enter a repository URL or path." : !clonePrompt.parent.trim()
        ? "Choose the folder to clone into." : "Enter a single folder name.");
      return;
    }
    cloningRef.current = true;
    setCloning(true);
    setCloneError(null);
    // The inputs are disabled while cloning: the focus waits on the progress message (a held Enter must not reach
    // Cancel), Tab leads to Cancel, and an error takes the focus (see the clone error effect).
    document.getElementById("clone-progress")?.focus();
    focusTargetRef.current = () => document.getElementById("clone-source");
    try {
      await invoke("clone_repository", { source, destination });
    } catch (error) {
      setCloneError(String(error));
      return;
    } finally {
      cloningRef.current = false;
      setCloning(false);
    }
    setClonePrompt(null);
    // The clone is kept even if opening it fails; that error shows like any other open error.
    await openRepository(destination, cloneOpenerRef.current);
  }

  async function openRepository(
    path?: string,
    opener = document.activeElement instanceof HTMLElement ? document.activeElement : null,
  ) {
    // A fetch keeps its repository until it ends, so it can still be followed and cancelled.
    if (openingRef.current || committingRef.current || changingStatusRef.current || fetchingRef.current) return;
    openingRef.current = true;
    setOpening(true);
    setError(null);
    focusTargetRef.current = () => opener; // on success the repository title takes the focus instead
    try {
      const chosen = path ?? await open({ directory: true, multiple: false });
      if (!chosen || Array.isArray(chosen)) return;
      setActivity(`Opening ${chosen}…`);
      const opened = await invoke<RepositorySummary>("open_repository", { path: chosen });
      setActivity(`Opened ${opened.name} on ${opened.branch}`);
      resetHistoryPaging();
      setHistoryFilter("");
      setHistoryTargetCommit(null);
      statusRefreshRef.current++;
      setStatusError(null);
      setRevealError(null);
      closeFileDiff(); // also ends a pending diff load, which would otherwise hold every focus move back
      clearPersistTimer();
      setCommitMessage(opened.commit.draft);
      setIsAmend(false);
      setCommitError(null);
      setIdentityPrompt(null);
      setRepositoryEpoch((epoch) => epoch + 1);
      setRepository(opened);
      // Branch answers still pending belong to the repository shown before, even when it is this one reopened.
      branchGuard.setRepository(opened.path);
      setBranches(null);
      setBranchesError(null);
      setBranchPrompt(null);
      void loadBranches(opened.path);
      remoteGuard.setRepository(opened.path);
      setRemotes(null);
      setRemotesError(null);
      setSelectedRemote(null);
      setRemotePrompt(null);
      setFetchPrompt(null);
      setFetchRun(null);
      void loadRemotes(opened.path);
      setOpenGeneration((generation) => generation + 1);
      setRecentRepositories((current) => [opened.path, ...current.filter((recent) => recent !== opened.path)]);
    } catch (error) {
      setError(String(error));
      setActivity("");
    } finally {
      openingRef.current = false;
      setOpening(false);
    }
  }

  function removeRecentRepository(path: string, index: number) {
    setRecentRepositories((current) => current.filter((recent) => recent !== path));
    focusTargetRef.current = () =>
      recentRepositoryRefs.current[index] ?? recentRepositoryRefs.current[index - 1] ?? document.getElementById("recent-filter");
  }

  function clearPersistTimer() {
    if (commitPersistTimerRef.current !== null) window.clearTimeout(commitPersistTimerRef.current);
    commitPersistTimerRef.current = null;
  }

  function changeCommitMessage(message: string) {
    setCommitMessage(message);
    setCommitError(null);
    const targetPath = repository?.path;
    if (!targetPath) return;
    clearPersistTimer();
    commitPersistTimerRef.current = window.setTimeout(() => {
      commitPersistTimerRef.current = null;
      void invoke("persist_commit_message", { path: targetPath, message }).catch((error) => {
        setCommitError(String(error));
      });
    }, 1000);
  }


  async function commitChanges(identity?: { name: string; email: string }, persistIdentity = false) {
    if (!repository || committingRef.current || changingStatusRef.current) return;
    // A merge can be concluded with nothing staged (its result may equal HEAD).
    if (!commitMessage.length || (!amending && repository.status.staged.length === 0 && !repository.status.merging)) return;
    if (amending && !repository.history_head) return;
    const { local_identity: local, global_identity: global } = repository.commit;
    if (!identity && !((local.name?.trim() || global.name?.trim()) && (local.email?.trim() || global.email?.trim()))) {
      identityOpenerRef.current = document.activeElement instanceof HTMLElement ? document.activeElement : null;
      setIdentityError(null);
      setIdentityPrompt({
        name: repository.commit.local_identity.name ?? repository.commit.global_identity.name ?? "",
        email: repository.commit.local_identity.email ?? repository.commit.global_identity.email ?? "",
        save: false,
      });
      return;
    }

    committingRef.current = true;
    setCommitting(true);
    setCommitError(null);
    setIdentityError(null);
    setActivity(amending ? "Amending the last commit…" : "Committing…");
    focusTargetRef.current = () => document.getElementById("commit-message"); // disabled while committing
    const targetPath = repository.path;
    statusRefreshRef.current++; // a status read that started before the commit would show the old index
    clearPersistTimer();
    try {
      await invoke("persist_commit_message", { path: targetPath, message: commitMessage });
      const updated = await invoke<RepositorySummary>("commit_repository", {
        path: targetPath,
        message: commitMessage,
        amend: amending,
        identity: identity ?? null,
        persistIdentity,
      });
      // Opening another repository is blocked while committing; still never let a late result replace the visible one.
      if (repositoryPathRef.current !== targetPath) return;
      showSummary(updated);
      setActivity(`${amending ? "Amended" : "Committed"} ${updated.history_head?.slice(0, 7) ?? ""} on ${updated.branch}`);
      setCommitMessage(updated.commit.draft);
      setIdentityPrompt(null);
      void loadBranches(targetPath); // the branch moved: its ahead/behind did too
    } catch (error) {
      const message = String(error);
      setCommitError(message);
      setActivity("");
      if (identity) {
        setIdentityError(message); // the dialog hides the composer where the error is otherwise shown
        document.getElementById("author-name")?.focus(); // Continue is about to be disabled; keep the focus in the dialog
      }
    } finally {
      committingRef.current = false;
      setCommitting(false);
    }
  }

  // Shows a summary read after a commit or a branch action, keeping what the user was doing: the commit draft, the
  // history filter while its reference still exists, and the open diff, which follows its file.
  function showSummary(updated: RepositorySummary, headMayHaveMoved = true) {
    setRepository(updated);
    // An amend targets the HEAD commit it was ticked on: a branch action may have moved HEAD to another one.
    if (headMayHaveMoved) setIsAmend(false);
    // The history and status were replaced: earlier errors no longer apply either.
    resetHistoryPaging();
    setError(null);
    setStatusError(null);
    setHistoryFilter((filter) => updated.history_refs.references.some((reference) => referenceKey(reference) === filter) ? filter : "");
    const selection = selectedDiffRef.current;
    if (selection) {
      const entry = updated.status[selection.group].find((candidate) => samePathBytes(candidate.path_bytes, selection.pathBytes));
      if (entry) void viewFileDiff(entry, selection.group);
      else closeFileDiff();
    }
  }

  // The sidebar's branch list; the last read wins, and none applies to another repository.
  async function loadBranches(path: string) {
    const current = branchGuard.begin(path, true);
    try {
      const list = await invoke<Branches>("list_branches", { path });
      if (!current()) return;
      setBranches(list);
      setBranchesError(null);
    } catch (error) {
      if (current()) setBranchesError(String(error));
    }
  }

  // Opens a confirmation and reads the branches again for it: the dialog shows, and sends back, that read only.
  function openBranchDialog(action: BranchAction, branch: Branch | null, opener: HTMLElement | null) {
    branchOpenerRef.current = opener;
    void readBranchPrompt({
      action,
      refname: branch?.refname ?? null,
      shownId: branch?.id ?? null,
      snapshot: null,
      readError: null,
      error: null,
      name: action === "rename" && branch ? branch.name : action === "track" && branch ? trackingName(branch) : "",
      target: "",
    });
  }

  async function readBranchPrompt(prompt: BranchPrompt) {
    if (!repository) return;
    const path = repository.path;
    const current = branchGuard.begin(path);
    setBranchPrompt(prompt);
    // Only while this very read is the dialog's: a dialog closed, reopened or reloaded meanwhile is left alone.
    const update = (change: Partial<BranchPrompt>) => {
      if (current()) setBranchPrompt((shown) => shown === prompt ? { ...prompt, ...change } : shown);
    };
    try {
      const snapshot = await readSnapshot(invoke as Invoke, path, prompt);
      update({
        snapshot,
        target: prompt.target || (snapshot.branch && prompt.action === "upstream" ? defaultUpstream(snapshot.branches, snapshot.branch) : ""),
      });
    } catch (error) {
      update({ readError: String(error) });
    }
  }

  // Runs the confirmed action once, with the snapshot the dialog showed. Success or error, the repository and the
  // branches are read again (an error may follow a change that partly happened); an error keeps the dialog open
  // with a Reload, never a retry.
  async function confirmBranchAction() {
    const prompt = branchPrompt;
    if (!repository || !prompt?.snapshot || changingStatusRef.current || committingRef.current || openingRef.current) return;
    let mutation;
    try {
      mutation = branchMutation(prompt.action, prompt.snapshot, prompt);
    } catch (error) {
      setBranchPrompt({ ...prompt, error: String(error) });
      return;
    }
    const path = repository.path;
    const current = branchGuard.begin(path);
    const latestList = branchGuard.begin(path, true);
    changingStatusRef.current = true;
    setChangingStatus(true);
    statusRefreshRef.current++; // a status read begun before the action would show the old status
    setActivity(mutation.running);
    focusTargetRef.current = () => document.getElementById("branch-reload") ?? document.getElementById("branch-cancel");
    const result = await runBranchMutation<RepositorySummary>(invoke as Invoke, path, mutation);
    changingStatusRef.current = false;
    setChangingStatus(false);
    if (!current()) return;
    const renamed = prompt.action === "rename" && prompt.snapshot.branch;
    if (renamed && !result.error) setHistoryFilter((filter) => filter === `local:${renamed.name}` ? `local:${prompt.name}` : filter);
    if (result.summary) showSummary(result.summary);
    else setError(`Could not read the repository again: ${result.reloadError}. Open it again to see its state.`);
    if (latestList()) {
      if (result.branches) setBranches(result.branches);
      setBranchesError(result.branchesError);
    }
    if (result.error) {
      setActivity("");
      setBranchPrompt({ ...prompt, snapshot: null, error: result.error });
      return;
    }
    setActivity(mutation.done);
    setBranchPrompt(null);
    const opener = branchOpenerRef.current;
    focusTargetRef.current = () => [opener, document.querySelector<HTMLElement>(".reference-item-selected"), document.querySelector<HTMLElement>(".reference-item")]
      .find((element) => element?.isConnected && !element.matches(":disabled"));
  }

  // GM-103: runs a confirmed detached tag checkout once, like a branch action: success or error, the repository (HEAD,
  // history, status) and the branches are read again; the history filter, draft and open diff stay when they still apply.
  async function checkoutTag(preparation: CheckoutPreparation): Promise<string | null> {
    if (!repository || changingStatusRef.current || committingRef.current || openingRef.current) return "Another action is running. Nothing was changed.";
    const path = repository.path;
    const current = branchGuard.begin(path);
    const latestList = branchGuard.begin(path, true);
    changingStatusRef.current = true;
    setChangingStatus(true);
    statusRefreshRef.current++; // a status read begun before the checkout would show the old status
    setActivity(`Checking out tag ${preparation.name}…`);
    const result = await runBranchMutation<RepositorySummary>(invoke as Invoke, path, {
      command: "checkout_tag_confirmed",
      args: { preparation, confirmation: { token: preparation.token } },
      running: "",
      done: "",
    });
    changingStatusRef.current = false;
    setChangingStatus(false);
    if (!current()) return result.error;
    if (result.summary) showSummary(result.summary);
    else setError(`Could not read the repository again: ${result.reloadError}. Open it again to see its state.`);
    if (latestList()) {
      if (result.branches) setBranches(result.branches);
      setBranchesError(result.branchesError);
    }
    setActivity(result.error ? "" : `HEAD is detached at tag ${preparation.name} (${preparation.commit_id})`);
    return result.error;
  }

  // GM-94: the sidebar's remote list; the last read wins, and none applies to another repository.
  async function loadRemotes(path: string) {
    const current = remoteGuard.begin(path, true);
    try {
      const list = await invoke<Remotes>("list_remotes", { path });
      if (!current()) return;
      setRemotes(list);
      setRemotesError(null);
    } catch (error) {
      if (current()) setRemotesError(String(error));
    }
  }

  // Reads the repository again after a fetch or a remote removal (remote-tracking refs changed), keeping the draft,
  // amend, filter and diff. Skipped while another action runs: that action reads it again itself.
  async function reloadRepository(path: string) {
    if (changingStatusRef.current || committingRef.current || openingRef.current) return;
    const refreshId = ++statusRefreshRef.current;
    try {
      const updated = await invoke<RepositorySummary>("open_repository", { path });
      if (refreshId === statusRefreshRef.current && repositoryPathRef.current === path) showSummary(updated, false);
    } catch (error) {
      if (refreshId === statusRefreshRef.current) setError(`Could not read the repository again: ${error}. Open it again to see its state.`);
    }
  }

  function openRemoteDialog(action: RemoteAction, name: string | null, opener: HTMLElement | null) {
    remoteOpenerRef.current = opener;
    void readRemotePrompt({ action, target: name, snapshot: null, readError: null, error: null, name: "", url: "", pushUrl: "" });
  }

  // The dialog shows, and sends back, this read only; an edit starts from its redacted URLs.
  async function readRemotePrompt(prompt: RemotePrompt) {
    if (!repository) return;
    const path = repository.path;
    const current = remoteGuard.begin(path);
    setRemotePrompt(prompt);
    const update = (change: Partial<RemotePrompt>) => {
      if (current()) setRemotePrompt((shown) => shown === prompt ? { ...prompt, ...change } : shown);
    };
    try {
      const snapshot = await readRemoteSnapshot(invoke as Invoke, path, prompt.action, prompt.target);
      update({ snapshot, ...(snapshot.remote && prompt.action === "edit" ? editFields(snapshot.remote) : {}) });
    } catch (error) {
      update({ readError: String(error) });
    }
  }

  // Runs the confirmed add, edit or remove once, never retried. Success or error, the remotes are read again; after a
  // remove (refs and branch settings changed) the repository and branches too. An error keeps the dialog with Reload.
  async function confirmRemoteAction() {
    const prompt = remotePrompt;
    if (!repository || !prompt?.snapshot || changingStatusRef.current || committingRef.current || openingRef.current || fetchingRef.current) return;
    let mutation;
    try {
      mutation = remoteMutation(prompt.action, prompt.snapshot, prompt);
    } catch (error) {
      setRemotePrompt({ ...prompt, error: String(error) });
      return;
    }
    const path = repository.path;
    const current = remoteGuard.begin(path);
    changingStatusRef.current = true;
    setChangingStatus(true);
    setActivity(mutation.running);
    focusTargetRef.current = () => document.getElementById("remote-reload") ?? document.getElementById("remote-cancel");
    let error: string | null = null;
    let done: unknown = null;
    try {
      done = await invoke(mutation.command, { path, ...mutation.args });
    } catch (failure) {
      error = String(failure);
    }
    changingStatusRef.current = false;
    setChangingStatus(false);
    if (!current()) return;
    void loadRemotes(path);
    if (prompt.action === "remove") {
      void loadBranches(path);
      void reloadRepository(path);
    }
    if (error) {
      setActivity("");
      setRemotePrompt({ ...prompt, snapshot: null, error });
      return;
    }
    setActivity(typeof done === "string" ? done : mutation.done);
    setRemotePrompt(null);
    if (prompt.action === "add") setSelectedRemote(String(mutation.args.name));
    if (prompt.action === "remove") setSelectedRemote(null);
    const opener = remoteOpenerRef.current;
    focusTargetRef.current = () => [opener, document.getElementById("remote-add")]
      .find((element) => element?.isConnected && !element.matches(":disabled"));
  }

  function openFetchDialog(remote: string | null, opener: HTMLElement | null) {
    fetchOpenerRef.current = opener;
    void readFetchPrompt(newFetchPrompt(remote));
  }

  // Every opening starts with Prune off: it is never remembered.
  async function readFetchPrompt(prompt: FetchPrompt) {
    if (!repository) return;
    const path = repository.path;
    const current = remoteGuard.begin(path);
    setFetchPrompt(prompt);
    const update = (change: Partial<FetchPrompt>) => {
      if (current()) setFetchPrompt((shown) => shown === prompt ? { ...prompt, ...change } : shown);
    };
    try {
      const snapshot = await invoke<Remotes>("list_remotes", { path });
      if (prompt.remote !== null && !snapshot.remotes.some((remote) => remote.name === prompt.remote)) {
        update({ readError: `The remote '${prompt.remote}' no longer exists. Nothing was fetched.` });
      } else update({ snapshot });
    } catch (error) {
      update({ readError: String(error) });
    }
  }

  // Starts the confirmed fetch with the read the dialog showed. Progress shows in the sidebar, where it can be
  // followed and cancelled from any view; afterwards remotes, branches and history are read again, whatever the end.
  async function startFetch() {
    const prompt = fetchPrompt;
    if (!repository || !prompt?.snapshot || fetchingRef.current || changingStatusRef.current || committingRef.current) return;
    const path = repository.path;
    const run: FetchRun = {
      operationId: newOperationId(),
      path,
      remote: prompt.remote,
      prune: prompt.prune,
      cancelling: false,
      progress: null,
      report: null,
      error: null,
    };
    fetchingRef.current = true;
    setFetchRun(run);
    setFetchPrompt(null);
    setActivity(prompt.remote === null ? "Fetching every remote…" : `Fetching ${prompt.remote}…`);
    focusTargetRef.current = () => document.getElementById("fetch-cancel");
    const update = (change: (shown: FetchRun) => FetchRun | null) =>
      setFetchRun((shown) => shown?.operationId === run.operationId ? change(shown) : shown);
    let summary = "";
    try {
      const report = await runFetch(invoke as Invoke, listen as Listen, run, prompt.snapshot.token,
        (event) => update((shown) => applyProgress(shown, event)));
      update((shown) => ({ ...shown, report }));
      summary = fetchSummary(report).text;
    } catch (error) {
      update((shown) => ({ ...shown, error: String(error) }));
    } finally {
      fetchingRef.current = false;
    }
    // An action still running (staging, commit, branch action) keeps its status line and focus, and the refresh waits
    // for it: a branch list read now could replace the newer one it reads, and staging reads no history refs.
    if (changingStatusRef.current || committingRef.current || openingRef.current) {
      pendingFetchRefreshRef.current = path;
      return;
    }
    setActivity(summary);
    focusTargetRef.current = () => document.getElementById("fetch-summary") ?? document.getElementById("fetch-retry");
    refreshAfterFetch(path);
  }

  // Pull, push and tag publication (GM-99/GM-103): the network slot blocks other writers, and the refs are read
  // again once the operation and any action it waited for are done.
  function syncNetwork(busy: boolean) {
    setSyncNetworkBusy(busy);
    changingStatusRef.current = busy;
    setChangingStatus(busy);
  }

  function syncFinished(path: string, message: string) {
    setActivity(message);
    pendingFetchRefreshRef.current = path;
    if (!changingStatusRef.current && !committingRef.current && !openingRef.current) {
      pendingFetchRefreshRef.current = null;
      refreshAfterFetch(path);
    }
  }

  function refreshAfterFetch(path: string) {
    void loadRemotes(path);
    void loadBranches(path);
    void reloadRepository(path);
  }

  // A fetch that ended while another action ran: read everything again once that action is done.
  useEffect(() => {
    const path = pendingFetchRefreshRef.current;
    if (!path || opening || committing || changingStatus) return;
    pendingFetchRefreshRef.current = null;
    if (repositoryPathRef.current === path) refreshAfterFetch(path);
  }, [opening, committing, changingStatus]);

  function cancelFetch() {
    const run = fetchRun;
    if (!run || !isRunning(run) || run.cancelling) return;
    setFetchRun({ ...run, cancelling: true });
    setActivity("Cancelling the fetch…");
    void invoke("cancel_fetch", { operationId: run.operationId }).catch(() => {
      // A cancel that cannot be sent leaves the fetch running: Cancel is offered again.
      setFetchRun((shown) => shown?.operationId === run.operationId ? { ...shown, cancelling: false } : shown);
    });
  }

  useEffect(() => {
    try {
      localStorage.setItem(RECENT_REPOSITORIES_KEY, JSON.stringify(recentRepositories));
    } catch {
      // Recent paths are a convenience; unavailable storage must not block opening a repository.
    }
  }, [recentRepositories]);

  const filteredRecentRepositories = recentRepositories.filter((path) =>
    path.toLocaleLowerCase().includes(recentFilter.toLocaleLowerCase()),
  );

  // The listed branch behind a sidebar reference, by the same `kind:name` key (tags have none).
  const branchByKey = useMemo(() => new Map<string, Branch>([
    ...(branches?.local ?? []).map((branch) => [`local:${branch.name}`, branch] as const),
    ...(branches?.remote ?? []).map((branch) => [`remote:${branch.name}`, branch] as const),
  ]), [branches]);
  const branchBusy = opening || changingStatus || committing || syncNetworkBusy;

  // Remote-tracking branches go under the remote whose refs Rust listed them in; the others (no remote listed yet,
  // leftovers of a removed remote) are shown after them.
  const remoteReferences = repository?.history_refs.references.filter((reference) => reference.kind === "remote") ?? [];
  const orphanReferences = remoteReferences.filter((reference) =>
    !remotes?.remotes.some((remote) => ownsRef(remote, `refs/remotes/${reference.name}`)));

  // A sidebar reference: a click filters the history, the selected branch shows its details and actions.
  function referenceItem(reference: GitReference) {
    const key = referenceKey(reference);
    const branch = branchByKey.get(key);
    // A double click opens the switch (or create-from-remote) confirmation; a click only filters.
    const quickAction = branch && (branch.refname.startsWith("refs/remotes/") ? "track" : "checkout");
    return (
      <li key={key}>
        <button
          className={key === historyFilter ? "reference-item reference-item-selected" : "reference-item"}
          aria-pressed={key === historyFilter}
          onClick={() => setHistoryFilter(historyFilter === key ? "" : key)}
          onDoubleClick={(event) => {
            setHistoryFilter(key);
            if (branches && quickAction && !branchBusy && !actionBlocker(quickAction, branch, branches.head)) {
              openBranchDialog(quickAction, branch, event.currentTarget);
            }
          }}
        >
          <span className="reference-dot" aria-hidden="true" />
          <span className="reference-name">{reference.name}</span>
          {branch && branchBadges(branch).map((badge) => <span className="branch-badge" key={badge}>{badge}</span>)}
        </button>
        {key === historyFilter && branch && branches && (
          <BranchDetails
            branch={branch}
            head={branches.head}
            busy={branchBusy}
            onAction={(action, event) => openBranchDialog(action, branch, event.currentTarget)}
          />
        )}
      </li>
    );
  }

  const branchReference = repository?.history_refs.references.find(
    (reference) => referenceKey(reference) === historyFilter,
  );
  const selectedHistoryCommit = repository?.commits.find((commit) => commit.id === historyTargetCommit) ?? null;
  const reachableCommits = useMemo(() => {
    if (!repository || !historyFilter || !branchReference) return null;
    return reachableCommitIds(repository.commits, branchReference.id);
  }, [repository?.commits, branchReference, historyFilter]);

  useEffect(() => {
    if (!historyTargetCommit) return;
    const row = document.getElementById(`history-commit-${historyTargetCommit}`);
    row?.scrollIntoView({ block: "nearest" });
  }, [historyTargetCommit, repository?.commits]);

  const diffKeys = selectedKeys(lineSelection, fileDiff?.snapshot);
  const diffBody = fileDiff?.patch?.slice(fileDiff.snapshot?.length ?? 0); // the patch without its header
  const otherDiffGroup = (["staged", "unstaged"] as const).find((group) => selectedDiff && group !== selectedDiff.group
    && repository?.status[group].some((entry) => samePathBytes(entry.path_bytes, selectedDiff.pathBytes)));

  async function loadMoreCommits() {
    if (!repository || !repository.has_more_commits || loadingMoreRef.current) return;
    const requestId = historyRequestRef.current;
    loadingMoreRef.current = true;
    setLoadingMore(true);
    setError(null);
    setActivity("Loading older commits…");
    try {
      const page = await invoke<CommitPage>("load_more_commits", {
        path: repository.path,
        historyRefs: repository.history_refs,
        skip: repository.commits.length,
        graphState: repository.graph_state,
      });
      if (requestId === historyRequestRef.current) {
        setActivity(`Loaded ${page.commits.length} older commits`);
        setRepository((current) => current?.path === repository.path && current.history_head === repository.history_head
          ? {
            ...current,
            commits: [...current.commits, ...page.commits],
            has_more_commits: page.has_more_commits,
            graph_state: page.graph_state,
          }
          : current);
      }
    } catch (error) {
      if (requestId === historyRequestRef.current) {
        loadMoreFailedRef.current = true; // scrolling must not hammer Git; the button retries
        setError(String(error));
        setActivity("");
      }
    } finally {
      if (requestId === historyRequestRef.current) {
        loadingMoreRef.current = false;
        setLoadingMore(false);
      }
    }
  }

  async function viewFileDiff(entry: Pick<StatusEntry, "path" | "path_bytes">, group: StatusGroup) {
    if (!repository) return;
    const targetPath = repository.path;
    const requestId = ++diffRequestRef.current;
    const selection = { path: entry.path, pathBytes: entry.path_bytes, group };
    selectedDiffRef.current = selection;
    setSelectedDiff(selection);
    setFileDiff(null);
    setDiffError(null);
    setConflictBlocks(null);
    setConflictError(null);
    setDiffLoading(true);
    try {
      const diff = await invoke<FileDiff>("get_file_diff", {
        path: targetPath,
        pathBytes: entry.path_bytes,
        group,
      });
      // A conflict is also read by blocks; failing that leaves the whole-side choice.
      const blocks = diff.kind === "conflict"
        ? await invoke<ConflictBlocks>("get_conflict_blocks", { path: targetPath, pathBytes: entry.path_bytes })
          .catch((error) => ({ status: "error" as const, reason: String(error) }))
        : null;
      if (requestId === diffRequestRef.current) {
        setFileDiff(diff);
        setConflictBlocks(blocks);
      }
    } catch (error) {
      if (requestId === diffRequestRef.current) setDiffError(String(error));
    } finally {
      if (requestId === diffRequestRef.current) setDiffLoading(false);
    }
  }

  function closeFileDiff() {
    diffRequestRef.current++;
    selectedDiffRef.current = null;
    setSelectedDiff(null);
    setFileDiff(null);
    setDiffError(null);
    setConflictBlocks(null);
    setConflictError(null);
    setDiffLoading(false);
  }

  function backToHistory() {
    const selection = selectedDiffRef.current;
    closeFileDiff();
    // Falls back to the message box when that Diff button is gone (see the focus effect).
    focusTargetRef.current = () =>
      selection && document.getElementById(`diff-${selection.group}-${selection.pathBytes.join("-")}`);
  }

  // After a line action or a reload: a file can be listed in both groups, so the diff stays on its group while that
  // group still lists the file, else moves to the other one (announced), else closes. Returns the group shown.
  function followFileDiff(status: RepositoryStatus, selection: NonNullable<typeof selectedDiff>) {
    const group = diffGroupAfterChange(status, selection.pathBytes, selection.group);
    if (group) void viewFileDiff({ path: selection.path, path_bytes: selection.pathBytes }, group);
    else closeFileDiff();
    return group;
  }

  // After a status refresh that the user did not ask for (window focus): an open diff follows its file without
  // flashing, and keeps its selection while its snapshot and hunks are unchanged. Only refs, setters and the
  // repository path are used, so the effect's copy of this function stays valid.
  function refreshOpenDiff(status: RepositoryStatus) {
    const current = selectedDiffRef.current;
    if (!current || !repository) return;
    if (diffGroupAfterChange(status, current.pathBytes, current.group) !== current.group) {
      focusHunkAction(0); // a control of the closed diff may have held the focus (else the message box takes it)
      followFileDiff(status, current);
      return;
    }
    const requestId = ++diffRequestRef.current;
    // ponytail: re-reads the open diff on every focus (get_file_diff runs its own status scan, about 4 Git processes
    // per focus with the status refresh); limit that scan to the file's path if focus refreshes get slow.
    invoke<FileDiff>("get_file_diff", { path: repository.path, pathBytes: current.pathBytes, group: current.group })
      .then((diff) => {
        if (requestId !== diffRequestRef.current) return;
        // An unchanged diff keeps its selection and its error (a refused line action stays explained); Reload diff
        // clears the error itself.
        if (!keepsShownDiff(fileDiffRef.current, diff)) {
          setFileDiff(diff);
          setDiffError(null);
        }
        setDiffLoading(false);
      })
      .catch((error) => {
        if (requestId !== diffRequestRef.current) return;
        setDiffError(String(error));
        setDiffLoading(false);
      });
  }

  // Focus after a line action or a reload: the same hunk's action (the next one if it went), else Back to history.
  function focusHunkAction(hunk: number) {
    focusTargetRef.current = () => {
      const actions = document.querySelectorAll<HTMLElement>(".diff-hunk-action");
      return actions[Math.min(hunk, actions.length - 1)] ?? document.getElementById("diff-back");
    };
  }

  // Stages (unstaged diff) or unstages (staged diff) lines of the displayed diff. Rust checks the snapshot and rebuilds
  // the patch; a stale diff is refused with an error and a Reload diff button, never re-applied nor turned into a
  // whole-file action.
  async function applyLineSelection(selection: HunkSelection[], noun: string) {
    const current = selectedDiffRef.current;
    const snapshot = fileDiff?.snapshot;
    if (!repository || !current || !snapshot || !selection.length || changingStatusRef.current || committingRef.current) return;
    const targetPath = repository.path;
    const [running, done] = current.group === "unstaged" ? ["Staging", "Staged"] : ["Unstaging", "Unstaged"];
    changingStatusRef.current = true;
    setChangingStatus(true);
    const requestId = ++statusRefreshRef.current;
    setStatusError(null);
    setDiffError(null);
    setActivity(`${running} ${noun} of ${current.path}…`);
    focusHunkAction(selection[0].hunk);
    // Opening another diff or going back to history stays possible meanwhile: the result must not reopen this one.
    // The same file's diff opened again (a new selection object, maybe read before the apply) still gets it.
    const shownDiff = () => {
      const shown = selectedDiffRef.current;
      return shown && samePathBytes(shown.pathBytes, current.pathBytes) ? shown : null;
    };
    try {
      const status = await invoke<RepositoryStatus>("apply_diff_selection", {
        path: targetPath,
        pathBytes: current.pathBytes,
        group: current.group,
        snapshot,
        selection,
      });
      if (requestId === statusRefreshRef.current) {
        setRepository((repo) => repo?.path === targetPath ? { ...repo, status } : repo);
        const shown = shownDiff();
        const group = shown && followFileDiff(status, shown);
        const moved = shown && group && group !== shown.group ? `. No ${shown.group} changes left; showing its ${group} changes` : "";
        setActivity(`${done} ${noun} of ${current.path}${moved}`);
      }
    } catch (error) {
      if (requestId === statusRefreshRef.current) {
        if (shownDiff()) {
          setDiffError(String(error));
          focusTargetRef.current = () => document.querySelector<HTMLElement>(".file-diff-error button");
        } else {
          setStatusError(String(error)); // the diff it belongs to is gone; the status pane shows it
        }
        setActivity("");
      }
    } finally {
      changingStatusRef.current = false;
      setChangingStatus(false);
    }
  }

  // Re-reads the status, then the open diff: on window focus, and from Reload diff after an error. Only refs, setters
  // and the repository path are used, so the focus effect's copy of this function stays valid.
  async function refreshStatusAndDiff(onError: (message: string) => void) {
    if (!repository || changingStatusRef.current || committingRef.current) return;
    const targetPath = repository.path;
    const refreshId = ++statusRefreshRef.current;
    try {
      const status = await invoke<RepositoryStatus>("refresh_repository_status", { path: targetPath });
      if (refreshId !== statusRefreshRef.current || repositoryPathRef.current !== targetPath) return;
      setStatusError(null);
      setRepository((repo) => repo?.path === targetPath ? { ...repo, status } : repo);
      refreshOpenDiff(status);
    } catch (error) {
      if (refreshId === statusRefreshRef.current) onError(String(error));
    }
  }

  // Runs a stage, unstage or resolve command on `pathBytes`, then shows the new status; a diff open on that file
  // follows it into `nextGroup`. `onError` replaces the status pane error.
  async function changeStatus(
    command: string,
    args: Record<string, unknown>,
    pathBytes: number[],
    nextGroup: StatusGroup,
    [running, done]: [string, string],
    focusTarget: () => HTMLElement | null | undefined,
    { onDone, onError }: { onDone?: () => void; onError?: (message: string) => void } = {},
  ) {
    if (!repository || changingStatusRef.current || committingRef.current) return;
    const targetPath = repository.path;
    changingStatusRef.current = true;
    setChangingStatus(true);
    const requestId = ++statusRefreshRef.current;
    setStatusError(null);
    setActivity(running);
    focusTargetRef.current = focusTarget;
    try {
      const status = await invoke<RepositoryStatus>(command, { path: targetPath, pathBytes, ...args });
      if (requestId === statusRefreshRef.current) {
        onDone?.();
        setActivity(done);
        setRepository((current) => current?.path === targetPath ? { ...current, status } : current);
        const currentSelection = selectedDiffRef.current;
        if (currentSelection && samePathBytes(currentSelection.pathBytes, pathBytes)) {
          const updatedEntry = status[nextGroup].find((candidate) => samePathBytes(candidate.path_bytes, pathBytes));
          if (updatedEntry) void viewFileDiff(updatedEntry, nextGroup);
          else closeFileDiff();
        }
      }
    } catch (error) {
      if (requestId === statusRefreshRef.current) {
        (onError ?? setStatusError)(String(error));
        setActivity("");
      }
    } finally {
      changingStatusRef.current = false;
      setChangingStatus(false);
    }
  }

  function changeStatusEntry(entry: StatusEntry, action: "stage" | "unstage") {
    // The entry leaves its list: keep the focus on the same row of that list, which now holds the next entry.
    const [group, nextGroup] = action === "stage" ? ["unstaged", "staged"] as const : ["staged", "unstaged"] as const;
    const index = repository?.status[group].indexOf(entry) ?? 0;
    const [running, done] = action === "stage" ? ["Staging", "Staged"] : ["Unstaging", "Unstaged"];
    void changeStatus(`${action}_status_entry`, {}, entry.path_bytes, nextGroup, [`${running} ${entry.path}…`, `${done} ${entry.path}`], () => {
      const buttons = document.querySelectorAll<HTMLElement>(`button[data-group="${group}"]`);
      return buttons[Math.min(index, buttons.length - 1)];
    });
  }

  // Read-only: no status reload, and the focus stays on the button. It has its own error, leaves the status line to a
  // stage or commit in progress, and drops a result for a repository closed since.
  async function revealInFileManager(path: string, pathBytes: number[]) {
    if (!repository) return;
    const targetPath = repository.path;
    const stillOpen = () => repositoryPathRef.current === targetPath;
    const statusLineFree = () => stillOpen() && !changingStatusRef.current && !committingRef.current;
    setRevealError(null);
    try {
      const revealed = await invoke<Revealed>("reveal_in_file_manager", { path: targetPath, pathBytes });
      if (statusLineFree()) setActivity(revealMessage(path, revealed));
    } catch (error) {
      if (!stillOpen()) return;
      setRevealError(`Could not show ${path} in the file explorer: ${error}`);
      if (statusLineFree()) setActivity("");
    }
  }

  // GM-81: keeps the confirmed side. Rust refuses it, changing nothing, when the conflict changed since the diff the
  // dialog was opened on; the error stays on the diff, with Reload diff.
  function resolveConflict({ path, pathBytes, side, token }: KeepSide) {
    setKeepSide(null);
    void changeStatus(
      "resolve_conflict_file",
      { side, token },
      pathBytes,
      "staged",
      [
        `Keeping the ${side} side of ${path}…`,
        `Conflict of ${path} resolved with the ${side} side and staged. Any previous content is backed up in gitmiro/conflict-backups in the Git folder`,
      ],
      () => document.getElementById("commit-message"), // the Keep buttons are replaced
      {
        onDone: () => conflictDraftsRef.current.delete(pathBytes.join(",")),
        onError: (message) => {
          setDiffError(message);
          focusTargetRef.current = () => document.querySelector<HTMLElement>(".file-diff-error button");
        },
      },
    );
  }

  // GM-80: writes the block or hand-edited resolution the page confirmed. Rust refuses it, writing nothing, when the
  // conflict changed since `token`; the error stays in the resolver, whose choices and edits are kept.
  function applyConflictResolution(resolution: Resolution, stage: boolean) {
    if (!selectedDiff || conflictBlocks?.status !== "ready") return;
    const { path, pathBytes } = selectedDiff;
    setConflictError(null);
    void changeStatus(
      "apply_conflict_blocks",
      { token: conflictBlocks.token, resolution, stage },
      pathBytes,
      stage ? "staged" : "unstaged",
      [
        `Writing the resolution of ${path}…`,
        `${stage ? `Resolution of ${path} written and staged` : `Resolution written to ${path}; it stays in conflict in the index until staged`}. Its previous content is backed up in gitmiro/conflict-backups in the Git folder`,
      ],
      () => document.getElementById(stage ? "commit-message" : "conflict-blocks-title"),
      {
        onDone: () => conflictDraftsRef.current.delete(pathBytes.join(",")),
        onError: (message) => {
          setConflictError(message);
          focusTargetRef.current = () => document.getElementById("conflict-reload");
        },
      },
    );
  }

  return (
    <main className="app-shell" aria-label="GitMiro">
      <header className="titlebar" data-tauri-drag-region>
        <span className="wordmark">GitMiro</span>
        <p className="activity" role="status">{activity}</p>
        <button
          className="button button-secondary titlebar-button"
          onClick={() => {
            themeOpenerRef.current = document.activeElement instanceof HTMLElement ? document.activeElement : null;
            setThemeDialogOpen(true);
          }}
        >
          Theme
        </button>
      </header>
      {repository ? (
        <section className="repository-view">
          <header className="repository-toolbar">
            <div className="repository-heading">
              <div>
                <h1 ref={repositoryHeadingRef} tabIndex={-1}>{repository.name}</h1>
                <p className="repository-path">{repository.path}</p>
              </div>
              <span className="branch-label">{repository.branch}</span>
            </div>
            <div className="actions">
              <button className="button button-secondary" onClick={openClonePrompt} disabled={opening || changingStatus || committing || fetching}
                title={fetching ? FETCH_RUNNING : undefined}>
                Clone
              </button>
              <button className="button button-secondary" onClick={() => void openRepository()} disabled={opening || changingStatus || committing || fetching}
                title={fetching ? FETCH_RUNNING : undefined}>
                {opening ? "Opening…" : "Open another"}
              </button>
            </div>
          </header>
          {error && <p className="error-message repository-error" role="alert">{error}</p>}
          <div className="repository-layout">
            <aside className="reference-sidebar" aria-label="Repository references">
              <section className="reference-group branch-head" aria-label="HEAD">
                <h2>HEAD</h2>
                {branches ? <p>{headText(branches.head)}</p> : !branchesError && <p className="muted">Reading the branches…</p>}
                {branchesError && <>
                  <p className="error-message" role="alert">Could not read the branches: {branchesError}</p>
                  <button className="status-action" type="button" onClick={() => void loadBranches(repository.path)}>Reload branches</button>
                </>}
                {branches && (
                  <button
                    className="status-action"
                    type="button"
                    title={actionBlocker("create", null, branches.head) ?? undefined}
                    disabled={branchBusy || actionBlocker("create", null, branches.head) !== null}
                    onClick={(event) => openBranchDialog("create", null, event.currentTarget)}
                  >
                    New branch…
                  </button>
                )}
              </section>
              <SyncActions
                path={repository.path}
                branches={branches}
                remotes={remotes}
                networkBusy={fetching || syncNetworkBusy}
                locked={opening || changingStatus || committing}
                onNetwork={syncNetwork}
                onFinished={syncFinished}
              />
              {REFERENCE_GROUPS.map(({ kind, label }) => kind === "remote" ? (
                <section className="reference-group remotes-group" aria-label={label} key={kind}>
                  <h2>{label}</h2>
                  <div className="branch-actions">
                    <button
                      id="remote-add"
                      className="status-action"
                      type="button"
                      title={fetching ? FETCH_RUNNING : undefined}
                      disabled={branchBusy || fetching || !remotes}
                      onClick={(event) => openRemoteDialog("add", null, event.currentTarget)}
                    >
                      Add remote…
                    </button>
                    <button
                      className="status-action"
                      type="button"
                      title={fetching ? FETCH_RUNNING : undefined}
                      disabled={branchBusy || fetching || !remotes?.remotes.length}
                      onClick={(event) => openFetchDialog(null, event.currentTarget)}
                    >
                      Fetch all…
                    </button>
                    <button
                      className="status-action"
                      type="button"
                      onClick={() => {
                        void loadRemotes(repository.path);
                        void loadBranches(repository.path);
                      }}
                    >
                      Reload
                    </button>
                  </div>
                  {fetchRun?.path === repository.path && (
                    <FetchPanel
                      run={fetchRun}
                      onCancel={cancelFetch}
                      onRetry={(remote) => openFetchDialog(remote, document.getElementById("remote-add"))}
                      onClose={() => {
                        setFetchRun(null);
                        focusTargetRef.current = () => document.getElementById("remote-add");
                      }}
                    />
                  )}
                  {remotesError && <>
                    <p className="error-message" role="alert">Could not read the remotes: {remotesError}</p>
                    <button className="status-action" type="button" onClick={() => void loadRemotes(repository.path)}>Reload remotes</button>
                  </>}
                  {!remotes && !remotesError && <p className="muted">Reading the remotes…</p>}
                  {remotes && !remotes.remotes.length && <p className="muted">No remote. Add one to fetch from it.</p>}
                  <ul>
                    {remotes?.remotes.map((remote) => (
                      <li key={remote.name}>
                        <button
                          className={remote.name === selectedRemote ? "reference-item reference-item-selected" : "reference-item"}
                          aria-expanded={remote.name === selectedRemote}
                          onClick={() => setSelectedRemote(selectedRemote === remote.name ? null : remote.name)}
                        >
                          <span className="reference-name remote-name">{remote.name}</span>
                          {remoteBadges(remote).map((badge) => <span className="branch-badge" key={badge}>{badge}</span>)}
                        </button>
                        {remote.name === selectedRemote && (
                          <RemoteDetails
                            remote={remote}
                            busy={branchBusy}
                            fetching={fetching}
                            onAction={(action, event) => openRemoteDialog(action, remote.name, event.currentTarget)}
                            onFetch={(event) => openFetchDialog(remote.name, event.currentTarget)}
                          />
                        )}
                        <ul className="remote-branches">
                          {remoteReferences.filter((reference) => ownsRef(remote, `refs/remotes/${reference.name}`)).map(referenceItem)}
                        </ul>
                      </li>
                    ))}
                  </ul>
                  {orphanReferences.length > 0 && <>
                    {remotes && <p className="muted">Remote-tracking branches of no listed remote:</p>}
                    <ul>{orphanReferences.map(referenceItem)}</ul>
                  </>}
                </section>
              ) : (
                <section className="reference-group" aria-label={label} key={kind}>
                  <h2>{label}</h2>
                  <ul>
                    {repository.history_refs.references.filter((reference) => reference.kind === kind).map(referenceItem)}
                  </ul>
                </section>
              ))}
              <TagActions
                path={repository.path}
                head={repository.history_head}
                refreshKey={`${repositoryEpoch}|${repository.history_refs.references.filter((reference) => reference.kind === "tag").map((reference) => `${reference.name}:${reference.id}`).join("\n")}`}
                selectedCommit={selectedHistoryCommit}
                busy={branchBusy || fetching}
                onNavigate={(_refname, commitId) => {
                  setHistoryFilter("");
                  setHistoryTargetCommit(commitId);
                  if (repository.commits.some((commit) => commit.id === commitId)) {
                    setActivity(`Showing tag target commit ${commitId}`);
                  } else {
                    setActivity(`Tag target ${commitId} is outside the loaded history; load older commits to find it`);
                  }
                }}
                onChanged={() => { void reloadRepository(repository.path); }}
                onCheckout={checkoutTag}
                remotes={remotes?.remotes.map((remote) => remote.name) ?? []}
                remotesToken={remotes?.token ?? ""}
                onNetwork={syncNetwork}
                onFinished={syncFinished}
              />
            </aside>
            <section className="history-panel" aria-label="Commit history">
              {selectedDiff ? (
                <div className="file-diff-view" aria-label="File diff">
                  <header className="file-diff-heading">
                    <button id="diff-back" className="button button-secondary" onClick={backToHistory}>Back to history</button>
                    <div>
                      <h2 title={selectedDiff.path}>{selectedDiff.path}</h2>
                      <span>{selectedDiff.group === "staged" ? "Staged changes" : "Unstaged changes"}</span>
                    </div>
                    {otherDiffGroup && (
                      // The file is listed in both groups: its other side is one click away.
                      <button
                        className="button button-secondary"
                        type="button"
                        disabled={changingStatus || committing}
                        onClick={() => void viewFileDiff({ path: selectedDiff.path, path_bytes: selectedDiff.pathBytes }, otherDiffGroup)}
                      >
                        {otherDiffGroup === "staged" ? "View staged changes" : "View unstaged changes"}
                      </button>
                    )}
                    <button
                      className="button button-secondary"
                      type="button"
                      aria-label={`Show ${selectedDiff.path} in file explorer`}
                      onClick={() => void revealInFileManager(selectedDiff.path, selectedDiff.pathBytes)}
                    >
                      Show in file explorer
                    </button>
                  </header>
                  {diffLoading && <p className="muted" role="status">Loading diff…</p>}
                  {diffError && (
                    <div className="file-diff-error">
                      <p className="error-message" role="alert">{diffError}</p>
                      <button className="button button-secondary" type="button" disabled={changingStatus || committing} onClick={() => {
                        // The button goes with the error; the focus moves to the hunk it is above.
                        focusHunkAction(0);
                        setDiffError(null);
                        void refreshStatusAndDiff(setDiffError);
                      }}>
                        Reload diff
                      </button>
                    </div>
                  )}
                  {fileDiff?.kind === "binary" && <p className="muted" role="status">Binary file preview is not available.</p>}
                  {fileDiff?.kind === "conflict" && (
                    <div className="conflict-view">
                      <p className="muted conflict-note" role="status">
                        {conflictBlocks?.status === "ready"
                          ? "Keep a complete side to resolve and stage this file, or resolve it block by block below."
                          : "Keep a complete side to resolve and stage this file."}
                        {!fileDiff.snapshot && " Keep current and Keep incoming are unavailable: the file in the working tree cannot be read."}
                      </p>
                      <div className="conflict-preview">
                        {(["current", "incoming"] as const).map((side) => {
                          const version = fileDiff[side];
                          if (!version) return null;
                          const label = side === "current" ? "Current" : "Incoming";
                          return (
                            <section className="conflict-version" aria-label={`${label} side`} key={side}>
                              <header>
                                <h3>{label}</h3>
                                <button
                                  className="button button-secondary"
                                  type="button"
                                  onClick={(event) => {
                                    keepSideOpenerRef.current = event.currentTarget;
                                    setKeepSide({
                                      path: selectedDiff.path,
                                      pathBytes: selectedDiff.pathBytes,
                                      side,
                                      version,
                                      submodule: fileDiff.current?.kind === "submodule" || fileDiff.incoming?.kind === "submodule",
                                      token: fileDiff.snapshot ?? "",
                                    });
                                  }}
                                  disabled={changingStatus || committing || !fileDiff.snapshot}
                                >
                                  {version.kind === "deleted" ? `Keep ${side} (delete)` : `Keep ${side}`}
                                </button>
                              </header>
                              {version.kind === "submodule" ? (
                                <p className="muted" role="status">Submodule commit: {version.content}</p>
                              ) : version.content !== null ? (
                                <pre>{version.content}</pre>
                              ) : (
                                <p className="muted" role="status">
                                  {version.kind === "deleted" ? "File is deleted on this side."
                                    : version.kind === "tooLarge" ? "Side exceeds the 512 KiB preview limit."
                                      : "Binary side preview is unavailable."}
                                </p>
                              )}
                            </section>
                          );
                        })}
                      </div>
                      {conflictBlocks?.status === "ready" ? (
                        <ConflictResolver
                          key={conflictBlocks.token}
                          path={selectedDiff.path}
                          blocks={conflictBlocks}
                          draft={conflictDraftsRef.current.get(selectedDiff.pathBytes.join(","))}
                          busy={changingStatus || committing}
                          error={conflictError}
                          onDraft={(draft) => conflictDraftsRef.current.set(selectedDiff.pathBytes.join(","), draft)}
                          onApply={applyConflictResolution}
                          onReload={() => {
                            focusTargetRef.current = () => document.getElementById("conflict-blocks-title");
                            void viewFileDiff({ path: selectedDiff.path, path_bytes: selectedDiff.pathBytes }, selectedDiff.group);
                          }}
                        />
                      ) : conflictBlocks && (
                        <p
                          className={`${conflictBlocks.status === "error" ? "error-message" : "muted"} conflict-note`}
                          role={conflictBlocks.status === "error" ? "alert" : "status"}
                        >
                          Block resolution is not available: {conflictBlocks.reason}
                        </p>
                      )}
                    </div>
                  )}
                  {fileDiff?.kind === "submodule" && <p className="muted" role="status">Submodule change</p>}
                  {(fileDiff?.kind === "text" || fileDiff?.kind === "submodule") && (
                    <>
                      {fileDiff.snapshot && (
                        <details className="file-diff-header">
                          <summary>Git diff header</summary>
                          <pre>{fileDiff.snapshot}</pre>
                        </details>
                      )}
                      {fileDiff.hunks.length ? (
                        <DiffHunks
                          hunks={fileDiff.hunks}
                          group={selectedDiff.group}
                          keys={diffKeys}
                          busy={changingStatus || committing}
                          blocker={selectionBlocker(fileDiff)}
                          unstagesAll={(selection) => unstagesAllOfNewFile(fileDiff, selectedDiff.group, selection)}
                          onToggle={(key) => setLineSelection((current) => toggleLine(current, fileDiff.snapshot ?? "", key))}
                          onClear={() => {
                            focusTargetRef.current = () => document.querySelector<HTMLElement>(".diff-line input");
                            setLineSelection({ snapshot: null, keys: new Set() });
                          }}
                          onApply={(selection, noun) => void applyLineSelection(selection, noun)}
                        />
                      ) : (
                        // A symlink, a mode-only change or an empty file: shown without the header, nothing to select.
                        <>
                          {fileDiff.kind === "text" && <p className="muted diff-note">{selectionBlocker(fileDiff)}</p>}
                          {diffBody ? <pre className="file-diff-patch">{diffBody}</pre>
                            : <p className="muted diff-note">No content change.</p>}
                        </>
                      )}
                    </>
                  )}
                </div>
              ) : (
                <>
                  <div className="commit-history-heading">
                    <h2>Commit history</h2>
                  </div>
                  {repository.commits.length ? (
                    <div className="commit-history" onScroll={(event) => {
                      // The list scrolls here, not the window. After a failed page the button retries.
                      if (!loadMoreFailedRef.current && isNearEnd(event.currentTarget)) void loadMoreCommits();
                    }} style={{ "--graph-width": `${Math.max(40, repository.commits.reduce((widest, { lane }) => Math.max(widest, lane), 0) * GRAPH_LANE_WIDTH + 36)}px` } as CSSProperties}>
                      <ol className="commit-list">
                        {repository.commits.map((commit) => (
                          <li id={`history-commit-${commit.id}`} aria-current={historyTargetCommit === commit.id ? "true" : undefined} className={[reachableCommits && !reachableCommits.has(commit.id) ? "commit-dimmed" : "", historyTargetCommit === commit.id ? "commit-selected" : ""].filter(Boolean).join(" ") || undefined} key={commit.id}>
                            <CommitGraph commit={commit} colors={theme.graphColors} />
                            <code>{commit.id.slice(0, 7)}</code>
                            <span className="commit-refs">
                              {commit.references.map((reference) => (
                                <span className={`ref-chip ref-${reference.kind}`} key={`${reference.kind}-${reference.name}`}>
                                  {reference.name}
                                </span>
                              ))}
                            </span>
                            <button type="button" className="commit-subject commit-target-button" aria-pressed={historyTargetCommit === commit.id} onClick={() => { setHistoryTargetCommit(commit.id); setActivity(`Selected ${commit.id} as the tag target`); }}>{commit.subject}</button>
                            <span className="commit-meta">{commit.author} · {new Date(commit.date).toLocaleString()}</span>
                          </li>
                        ))}
                      </ol>
                    </div>
                  ) : <p className="muted">No commits yet.</p>}
                  {repository.has_more_commits && (
                    <button
                      className="button button-secondary load-more"
                      onClick={() => {
                        loadMoreFailedRef.current = false;
                        void loadMoreCommits();
                      }}
                      disabled={loadingMore}
                    >
                      {loadingMore ? "Loading…" : "Load older commits"}
                    </button>
                  )}
                </>
              )}
            </section>
            <aside className="status-column" aria-label="Repository status">
              <section className="commit-composer" aria-label="Create commit">
                <label htmlFor="commit-message">Commit message</label>
                <textarea
                  id="commit-message"
                  value={commitMessage}
                  onChange={(event) => changeCommitMessage(event.target.value)}
                  onKeyDown={(event) => {
                    if ((event.ctrlKey || event.metaKey) && event.key === "Enter") {
                      event.preventDefault();
                      void commitChanges();
                    }
                  }}
                  rows={4}
                  disabled={committing}
                />
                {repository.history_head && (
                  <label className="amend-option">
                    <input
                      type="checkbox"
                      checked={amending}
                      onChange={(event) => {
                        const amend = event.target.checked;
                        setIsAmend(amend);
                        if (amend && !commitMessage && repository.commit.previous_message) {
                          changeCommitMessage(repository.commit.previous_message);
                        }
                      }}
                      disabled={committing || repository.status.merging}
                    />
                    Amend previous commit
                  </label>
                )}
                <button
                  className="button button-primary"
                  type="button"
                  onClick={() => void commitChanges()}
                  disabled={committing || changingStatus || !commitMessage.length || (!amending && !repository.status.staged.length && !repository.status.merging)}
                >
                  {committing ? "Committing…" : amending ? "Amend commit" : repository.status.merging ? "Commit merge" : "Commit staged changes"}
                </button>
                {commitError && <p className="error-message" role="alert">{commitError}</p>}
              </section>
              {repository.status.truncated && (
                <p className="status-truncated" role="status">Change list is truncated at 512 KiB.</p>
              )}
              {statusError && <p className="error-message" role="alert">{statusError}</p>}
              {revealError && <p className="error-message" role="alert">{revealError}</p>}
              <div className="status-panels">
                {(["staged", "unstaged"] as const).map((group) => {
                  const entries = repository.status[group];
                  const title = group === "staged" ? "Staged changes" : "Unstaged changes";
                  return (
                    <section className="status-pane" aria-label={title} key={group}>
                      <h2>{title} <span className="status-count">{entries.length}</span></h2>
                      {entries.length ? (
                        <ul>
                          {entries.map((entry) => (
                            <li key={`${entry.kind}-${entry.path_bytes.join(",")}`}>
                              <span className={`status-kind status-${entry.kind}`}>{entry.kind}</span>
                              <code title={entry.path}>{entry.path}</code>
                              <span className="status-actions">
                                <button
                                  id={`diff-${group}-${entry.path_bytes.join("-")}`}
                                  className="status-action"
                                  type="button"
                                  aria-label={`View diff for ${entry.path}`}
                                  onClick={() => void viewFileDiff(entry, group)}
                                >
                                  Diff
                                </button>
                                <button
                                  className="status-action"
                                  type="button"
                                  aria-label={`Show ${entry.path} in file explorer`}
                                  title="Show in file explorer"
                                  onClick={() => void revealInFileManager(entry.path, entry.path_bytes)}
                                >
                                  {/* A folder icon: a text label would leave the path almost no room in the column. */}
                                  <svg viewBox="0 0 16 16" width="12" height="12" aria-hidden="true">
                                    <path d="M1.5 3h4.5l1.5 1.5h7v8.5h-13z" fill="none" stroke="currentColor" strokeWidth="1.3" strokeLinejoin="round" />
                                  </svg>
                                </button>
                                {group === "staged" ? (
                                  <button
                                    data-group={group}
                                    className="status-action"
                                    type="button"
                                    aria-label={`Unstage ${entry.path}`}
                                    onClick={() => void changeStatusEntry(entry, "unstage")}
                                    disabled={changingStatus || committing}
                                  >
                                    Unstage
                                  </button>
                                ) : (
                                  <button
                                    data-group={group}
                                    className="status-action"
                                    type="button"
                                    aria-label={`${entry.kind === "conflicting" ? "Stage resolution for" : "Stage"} ${entry.path}`}
                                    onClick={() => void changeStatusEntry(entry, "stage")}
                                    disabled={changingStatus || committing}
                                  >
                                    {entry.kind === "conflicting" ? "Stage resolution" : "Stage"}
                                  </button>
                                )}
                              </span>
                            </li>
                          ))}
                        </ul>
                      ) : <p className="muted">No changes.</p>}
                    </section>
                  );
                })}
              </div>
            </aside>
          </div>
        </section>
      ) : (
        <section className="welcome-panel">
          <h1>Open a repository</h1>
          <p>Choose a local Git repository, or clone one, to view its branch and recent commits.</p>
          <div className="actions">
            <button className="button button-primary" onClick={() => void openRepository()} disabled={opening} autoFocus={recentRepositories.length === 0}>
              {opening ? "Opening…" : "Open repository"}
            </button>
            <button className="button button-secondary" onClick={openClonePrompt} disabled={opening}>
              Clone repository
            </button>
          </div>
          {error && <p className="error-message" role="alert">{error}</p>}
          <section className="recent-repositories" aria-label="Recent repositories">
            <label htmlFor="recent-filter">Recent</label>
            <input
              id="recent-filter"
              type="search"
              placeholder="Search recent repositories"
              value={recentFilter}
              onChange={(event) => setRecentFilter(event.target.value)}
              autoFocus={recentRepositories.length > 0}
              onKeyDown={(event) => {
                if (event.key === "ArrowDown" && filteredRecentRepositories.length > 0) {
                  event.preventDefault();
                  recentRepositoryRefs.current[0]?.focus();
                }
              }}
            />
            {/* shortcut: Keep all recent paths rendered; virtualize if measured list sizes slow the welcome screen. */}
            {recentRepositories.length === 0 ? (
              <p className="muted">No recent repositories.</p>
            ) : filteredRecentRepositories.length === 0 ? (
              <p className="muted">No matching repositories.</p>
            ) : (
              <ul>
                {filteredRecentRepositories.map((path, index) => (
                    <li key={path}>
                      <button
                        ref={(element) => { recentRepositoryRefs.current[index] = element; }}
                        className="recent-repository"
                        onClick={() => void openRepository(path)}
                        disabled={opening}
                        onKeyDown={(event) => {
                          if (event.key === "ArrowDown" && index < filteredRecentRepositories.length - 1) {
                            event.preventDefault();
                            recentRepositoryRefs.current[index + 1]?.focus();
                          } else if (event.key === "ArrowUp") {
                            event.preventDefault();
                            if (index === 0) document.getElementById("recent-filter")?.focus();
                            else recentRepositoryRefs.current[index - 1]?.focus();
                          }
                        }}
                      >
                        <strong>{path.split(/[\\/]/).filter(Boolean).slice(-1)[0] ?? path}</strong>
                        <span>{path}</span>
                      </button>
                      <button
                        className="recent-remove"
                        aria-label={`Remove ${path} from recent repositories`}
                        disabled={opening}
                        onClick={() => removeRecentRepository(path, index)}
                      >
                        ×
                      </button>
                    </li>
                ))}
              </ul>
            )}
          </section>
        </section>
      )}
      {keepSide && (
        // Modal, opened on Cancel; Escape presses Cancel (key handler above). Nothing is written before the confirmation.
        <dialog className="dialog" aria-labelledby="keep-side-title" aria-describedby="keep-side-body" ref={showModal}>
          <h2 id="keep-side-title">Keep the {keepSide.side} side?</h2>
          <div id="keep-side-body" className="conflict-confirm">
            <p>
              {keepSide.submodule && keepSide.version.kind === "deleted" ? <>The {keepSide.side} side deleted the submodule <code>{keepSide.path}</code>: GitMiro removes it from the index. The submodule's folder is not changed.</>
                : keepSide.version.kind === "deleted" ? <>The {keepSide.side} side deleted <code>{keepSide.path}</code>: GitMiro deletes it from the working tree.</>
                : keepSide.version.kind === "submodule" ? <>GitMiro keeps submodule commit <code>{keepSide.version.content}</code> for <code>{keepSide.path}</code>. The submodule's folder is not changed.</>
                  : <>GitMiro replaces <code>{keepSide.path}</code> in the working tree with its {keepSide.side} version.</>}
            </p>
            <p>The result is then staged: the conflict is resolved in the index, ready to commit.</p>
            <p className="muted">Nothing is changed if the file or its index entries changed since the conflict was loaded.
              {!keepSide.submodule && <> Whatever the working tree holds at this path now, including edits made by hand, is first moved to the Git folder (<code>gitmiro/conflict-backups</code>), where it can be restored.</>}</p>
          </div>
          <footer>
            <button className="button button-secondary" type="button" data-cancel autoFocus onClick={() => closeDialog(setKeepSide, keepSideOpenerRef)}>Cancel</button>
            <button className="button button-primary" type="button" disabled={changingStatus || committing} onClick={() => resolveConflict(keepSide)}>
              {keepSide.version.kind === "deleted" ? "Delete and stage" : `Keep ${keepSide.side} and stage`}
            </button>
          </footer>
        </dialog>
      )}
      {branchPrompt && (
        <BranchDialog
          prompt={branchPrompt}
          busy={changingStatus || committing}
          progress={activity}
          onChange={(change) => setBranchPrompt({ ...branchPrompt, ...change })}
          onCancel={() => closeDialog(setBranchPrompt, branchOpenerRef)}
          onConfirm={() => void confirmBranchAction()}
          onReload={() => {
            focusTargetRef.current = () => document.getElementById("branch-cancel");
            void readBranchPrompt({ ...branchPrompt, snapshot: null, readError: null, error: null });
          }}
        />
      )}
      {remotePrompt && (
        <RemoteDialog
          prompt={remotePrompt}
          busy={changingStatus || committing}
          progress={activity}
          onChange={(change) => setRemotePrompt({ ...remotePrompt, ...change })}
          onCancel={() => closeDialog(setRemotePrompt, remoteOpenerRef)}
          onConfirm={() => void confirmRemoteAction()}
          onReload={() => {
            focusTargetRef.current = () => document.getElementById("remote-cancel");
            void readRemotePrompt({ ...remotePrompt, snapshot: null, readError: null, error: null });
          }}
        />
      )}
      {fetchPrompt && (
        <FetchDialog
          prompt={fetchPrompt}
          busy={fetching || syncNetworkBusy}
          onPrune={(prune) => setFetchPrompt({ ...fetchPrompt, prune })}
          onCancel={() => closeDialog(setFetchPrompt, fetchOpenerRef)}
          onConfirm={() => void startFetch()}
          onReload={() => {
            focusTargetRef.current = () => document.getElementById("fetch-dialog-cancel");
            void readFetchPrompt(newFetchPrompt(fetchPrompt.remote));
          }}
        />
      )}
      {identityPrompt && (
        // A modal <dialog>: the page behind is inert and Tab never reaches it. Escape is handled with the other keys.
        <dialog className="dialog" aria-labelledby="identity-title" ref={showModal}>
          <form
            onSubmit={(event) => {
              event.preventDefault();
              if (!identityPrompt.name.trim() || !identityPrompt.email.trim()) {
                setIdentityError("Name and email are required.");
                return;
              }
              void commitChanges(
                { name: identityPrompt.name, email: identityPrompt.email },
                identityPrompt.save,
              );
            }}
          >
            <h2 id="identity-title">Commit author</h2>
            <label htmlFor="author-name">Name</label>
            <input id="author-name" value={identityPrompt.name} onChange={(event) => setIdentityPrompt({ ...identityPrompt, name: event.target.value })} />
            <label htmlFor="author-email">Email</label>
            <input id="author-email" type="email" value={identityPrompt.email} onChange={(event) => setIdentityPrompt({ ...identityPrompt, email: event.target.value })} />
            <label className="amend-option">
              <input type="checkbox" checked={identityPrompt.save} onChange={(event) => setIdentityPrompt({ ...identityPrompt, save: event.target.checked })} />
              Save identity globally
            </label>
            {identityError && <p className="error-message" role="alert">{identityError}</p>}
            <footer>
              <button className="button button-secondary" type="button" data-cancel disabled={committing} onClick={() => closeDialog(setIdentityPrompt, identityOpenerRef)}>Cancel</button>
              <button className="button button-primary" type="submit" disabled={committing}>Continue</button>
            </footer>
          </form>
        </dialog>
      )}
      {themeDialogOpen && (
        <ThemeDialog
          saved={settings}
          notice={initialSettings.notice}
          onPreview={setThemePreview}
          onSaved={(saved) => {
            setSettings(saved);
            setThemePreview(null);
            setActivity("Theme saved");
            closeDialog(() => setThemeDialogOpen(false), themeOpenerRef);
          }}
          onClose={() => closeDialog(() => setThemeDialogOpen(false), themeOpenerRef)}
        />
      )}
      {clonePrompt && (
        <dialog id="clone-dialog" className="dialog" aria-labelledby="clone-title" ref={showModal}>
          <form
            onSubmit={(event) => {
              event.preventDefault();
              void cloneRepository();
            }}
          >
            <h2 id="clone-title">Clone a repository</h2>
            <label htmlFor="clone-source">Repository URL or path</label>
            <input
              id="clone-source"
              value={clonePrompt.source}
              placeholder="https://host/owner/repository.git"
              disabled={cloning}
              spellCheck={false}
              onChange={(event) => {
                const source = event.target.value;
                setCloneError(null);
                // The folder follows the source until the user types a name of their own.
                const following = !clonePrompt.folder || clonePrompt.folder === cloneFolderName(clonePrompt.source);
                const folder = following ? cloneFolderName(source) : clonePrompt.folder;
                setClonePrompt({ ...clonePrompt, source, folder });
              }}
            />
            <label htmlFor="clone-parent">Clone into</label>
            <div className="clone-parent">
              <input
                id="clone-parent"
                value={clonePrompt.parent}
                disabled={cloning}
                spellCheck={false}
                onChange={(event) => {
                  setCloneError(null);
                  setClonePrompt({ ...clonePrompt, parent: event.target.value });
                }}
              />
              <button className="button button-secondary" type="button" disabled={cloning} onClick={() => void chooseCloneParent()}>
                Browse…
              </button>
            </div>
            <label htmlFor="clone-folder">Folder name</label>
            <input
              id="clone-folder"
              value={clonePrompt.folder}
              disabled={cloning}
              spellCheck={false}
              onChange={(event) => {
                setCloneError(null);
                setClonePrompt({ ...clonePrompt, folder: event.target.value });
              }}
            />
            {cloneError && <p id="clone-error" className="error-message" tabIndex={-1}>{cloneError}</p>}
            <footer>
              {/* Inside the dialog, since the titlebar status is inert behind it; always rendered so the change is announced. */}
              <p id="clone-progress" className="clone-progress" role="status" tabIndex={-1}>
                {cloning ? "Cloning, this can take a while…" : ""}
              </p>
              {/* While cloning it stops Git, which removes the partial clone; only a click does that, never Escape. */}
              <button
                className="button button-secondary"
                type="button"
                data-cancel={cloning ? undefined : ""}
                onClick={() => (cloningRef.current ? void invoke("cancel_clone") : closeDialog(setClonePrompt, cloneOpenerRef))}
              >
                Cancel
              </button>
              <button className="button button-primary" type="submit" disabled={cloning}>{cloning ? "Cloning…" : "Clone"}</button>
            </footer>
          </form>
        </dialog>
      )}
    </main>
  );
}

export default App;
