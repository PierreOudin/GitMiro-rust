// Pure helpers of the interactive diff (GM-75): line numbers, selections sent to `apply_diff_selection`, and where the
// diff goes after the index changed. The page only sends a snapshot and line indices, never patch text (GM-60).

export type StatusGroup = "staged" | "unstaged";
export type DiffLine = { kind: "context" | "added" | "removed"; text: string; no_newline: boolean };
export type Hunk = { old_start: number; new_start: number; lines: DiffLine[] };
export type HunkSelection = { hunk: number; lines: number[] };
/** Selected `hunk:line` keys, valid only for the diff whose header is `snapshot`. */
export type LineSelection = { snapshot: string | null; keys: ReadonlySet<string> };

export function samePathBytes(left: number[], right: number[]) {
  return left.length === right.length && left.every((byte, index) => byte === right[index]);
}

export function lineKey(hunk: number, line: number) {
  return `${hunk}:${line}`;
}

/** Old and new line numbers of each line, counted from the hunk starts; `null` on the side a line is not on. */
export function numberLines(hunk: Hunk) {
  let oldLine = hunk.old_start;
  let newLine = hunk.new_start;
  return hunk.lines.map(({ kind }) => ({
    old: kind === "added" ? null : oldLine++,
    new: kind === "removed" ? null : newLine++,
  }));
}

/** The hunk range as Git prints it, `@@ -old,count +new,count @@`. */
export function hunkRange(hunk: Hunk) {
  const count = (skip: DiffLine["kind"]) => hunk.lines.filter(({ kind }) => kind !== skip).length;
  return `@@ -${hunk.old_start},${count("added")} +${hunk.new_start},${count("removed")} @@`;
}

/** A whole hunk: every added and removed line, never a context line. */
export function wholeHunk(hunks: Hunk[], hunk: number): HunkSelection[] {
  const lines = hunks[hunk].lines.flatMap(({ kind }, index) => (kind === "context" ? [] : [index]));
  return [{ hunk, lines }];
}

/** The keys selected on the diff whose header is `snapshot`; a selection made on another diff is dropped. */
export function selectedKeys(selection: LineSelection, snapshot: string | null | undefined): ReadonlySet<string> {
  return snapshot && selection.snapshot === snapshot ? selection.keys : new Set();
}

export function toggleLine(selection: LineSelection, snapshot: string, key: string): LineSelection {
  const keys = new Set(selectedKeys(selection, snapshot));
  if (!keys.delete(key)) keys.add(key);
  return { snapshot, keys };
}

/** Selected keys as the IPC selection, by hunk then line order. */
export function toSelection(keys: Iterable<string>): HunkSelection[] {
  const byHunk = new Map<number, number[]>();
  for (const key of keys) {
    const [hunk, line] = key.split(":").map(Number);
    byHunk.set(hunk, [...(byHunk.get(hunk) ?? []), line]);
  }
  return [...byHunk]
    .sort(([left], [right]) => left - right)
    .map(([hunk, lines]) => ({ hunk, lines: lines.sort((left, right) => left - right) }));
}

/** Why lines of this text diff cannot be selected, or `null` when they can. The backend refuses the rest. */
export function selectionBlocker(diff: { hunks: Hunk[]; snapshot: string | null }) {
  if (!diff.snapshot || !diff.hunks.length) return "Line selection is not available for this change; stage or unstage the whole file.";
  if (/^deleted file mode /m.test(diff.snapshot)) return "A deleted file can only be staged or unstaged as a whole file.";
  return null;
}

/** Whether `selection` would unstage every line of a staged new file, which Rust refuses (it would leave an empty
 * blob, not a removal): only the whole-file Unstage removes it. */
export function unstagesAllOfNewFile(diff: { hunks: Hunk[]; snapshot: string | null }, group: StatusGroup, selection: HunkSelection[]) {
  return group === "staged" && /^new file mode /m.test(diff.snapshot ?? "")
    && selection.reduce((count, { lines }) => count + lines.length, 0)
      === diff.hunks.reduce((count, { lines }) => count + lines.length, 0);
}

/** Whether a re-read diff can keep the shown one (and its line selection): same snapshot and same hunk count, since
 * the hunks also depend on the `filter` attribute, which can change while the blobs stay the same. */
export function keepsShownDiff(shown: { hunks: Hunk[]; snapshot: string | null } | null, next: { hunks: Hunk[]; snapshot: string | null }) {
  return !!shown?.snapshot && shown.snapshot === next.snapshot && shown.hunks.length === next.hunks.length;
}

/** The group whose diff to show after the index changed: the same one while it still lists the file, else the other. */
export function diffGroupAfterChange(
  status: Record<StatusGroup, Array<{ path_bytes: number[] }>>,
  pathBytes: number[],
  group: StatusGroup,
): StatusGroup | null {
  const other: StatusGroup = group === "staged" ? "unstaged" : "staged";
  return [group, other].find((candidate) =>
    status[candidate].some((entry) => samePathBytes(entry.path_bytes, pathBytes))) ?? null;
}
