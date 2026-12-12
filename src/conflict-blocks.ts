// GM-80: block choices and the result preview of a conflicting file. Display only: Rust rebuilds the bytes it writes
// from the index stages and these choices (docs/gm80-conflict-resolution.md).

export type ConflictChunk =
  | { kind: "common"; lines: string[] }
  | { kind: "conflict"; current: string[]; incoming: string[] };
export type ConflictBlock = Extract<ConflictChunk, { kind: "conflict" }>;
export type ReadyBlocks = {
  status: "ready";
  token: string;
  /** Lines keep their line ending; the last line of a side may have none. */
  chunks: ConflictChunk[];
  newline: "\n" | "\r\n";
  edit_blocker: string | null;
};
export type ConflictBlocks = ReadyBlocks | { status: "unsupported"; reason: string };

/** Kept lines of each side, by index in file order. Both empty is "keep neither"; an undecided block is `null`. */
export type BlockChoice = { current: number[]; incoming: number[]; incoming_first: boolean };
export type Choices = Array<BlockChoice | null>;
export type Resolution = { kind: "blocks"; choices: Choices } | { kind: "text"; text: string };
export type WholeChoice = "current" | "incoming" | "current-incoming" | "incoming-current" | "neither";
export type Side = "current" | "incoming";

export const WHOLE_CHOICES: Array<[WholeChoice, string]> = [
  ["current", "Current"],
  ["incoming", "Incoming"],
  ["current-incoming", "Current then incoming"],
  ["incoming-current", "Incoming then current"],
  ["neither", "Neither"],
];

export function blocksOf(chunks: ConflictChunk[]): ConflictBlock[] {
  return chunks.filter((chunk): chunk is ConflictBlock => chunk.kind === "conflict");
}

const every = (lines: string[]) => lines.map((_, index) => index);

export function wholeChoice(block: ConflictBlock, which: WholeChoice): BlockChoice {
  const current = which === "incoming" || which === "neither" ? [] : every(block.current);
  const incoming = which === "current" || which === "neither" ? [] : every(block.incoming);
  return { current, incoming, incoming_first: which === "incoming-current" };
}

/** Whether two choices write the same lines in the same order. */
export function sameResult(left: BlockChoice | null, right: BlockChoice | null) {
  if (!left || !right) return left === right;
  const order = (choice: BlockChoice) => choice.incoming_first
    ? [...choice.incoming.map((line) => `i${line}`), ...choice.current.map((line) => `c${line}`)]
    : [...choice.current.map((line) => `c${line}`), ...choice.incoming.map((line) => `i${line}`)];
  return order(left).join() === order(right).join();
}

/** What a block's choice amounts to, for its label. */
export function choiceLabel(block: ConflictBlock, choice: BlockChoice | null) {
  if (!choice) return "Undecided";
  const whole = WHOLE_CHOICES.find(([which]) => sameResult(choice, wholeChoice(block, which)));
  if (whole?.[0] === "neither") return "Neither (both sides removed)";
  return whole?.[1] ?? "Selected lines";
}

/** Keeps or drops one line. A side that starts being kept goes after the other one, as in Kotlin; dropping the last
 * kept line makes the block undecided again, never "neither", which only its own button decides. */
export function toggleLine(choice: BlockChoice | null, side: Side, index: number): BlockChoice | null {
  const base = choice ?? { current: [], incoming: [], incoming_first: false };
  const lines = base[side];
  const next = lines.includes(index) ? lines.filter((line) => line !== index) : [...lines, index].sort((a, b) => a - b);
  const other = side === "current" ? base.incoming : base.current;
  if (!next.length && !other.length) return null;
  const incoming_first = lines.length ? base.incoming_first : (side === "current") === other.length > 0;
  return { ...base, [side]: next, incoming_first };
}

export type ResultLine = { text: string; block: number | null } | { undecided: number };

/** The lines of the result, in order: common lines (`block: null`), kept block lines, and a placeholder per
 * undecided block. */
export function resultLines(chunks: ConflictChunk[], choices: Choices): ResultLine[] {
  const lines: ResultLine[] = [];
  let block = 0;
  for (const chunk of chunks) {
    if (chunk.kind === "common") {
      lines.push(...chunk.lines.map((text) => ({ text, block: null })));
      continue;
    }
    const index = block++;
    const choice = choices[index];
    if (!choice) {
      lines.push({ undecided: index });
      continue;
    }
    const current = choice.current.map((line) => chunk.current[line]);
    const incoming = choice.incoming.map((line) => chunk.incoming[line]);
    const kept = choice.incoming_first ? [...incoming, ...current] : [...current, ...incoming];
    lines.push(...kept.map((text) => ({ text, block: index })));
  }
  return lines;
}

/** The result as text, `null` while a block is undecided. As in Rust, a line without a line ending (the end of a
 * side) gets `newline` when another line follows it. */
export function resultText(chunks: ConflictChunk[], choices: Choices, newline: string): string | null {
  const lines = resultLines(chunks, choices);
  if (lines.some((line) => "undecided" in line)) return null;
  return lines
    .map((line, index) => {
      const { text } = line as { text: string };
      return index < lines.length - 1 && !text.endsWith("\n") ? text + newline : text;
    })
    .join("");
}

/** Text for the edit box: a text area only holds `\n` line breaks; Rust puts the file's line ending back. */
export function editableText(text: string) {
  return text.replace(/\r\n/g, "\n");
}

/** The first line (1-based) that is a conflict marker as Git writes them (7 or more `<`, `|` or `>`, then a space or
 * the end of the line), as Rust checks it. A `=======` line alone is text. */
export function markerLine(text: string): number | null {
  const index = text.split("\n").findIndex((line) => /^(?:<{7,}|\|{7,}|>{7,})(?:[ \t]|\r?$)/.test(line));
  return index < 0 ? null : index + 1;
}

/** A line without its line ending, for display. */
export function lineBody(line: string) {
  return line.replace(/\r?\n$/, "");
}

/** Choices and edits kept per file while the user looks elsewhere; choices only apply to identical blocks. */
export type ConflictDraft = { chunks: string; choices: Choices; edited: string | null };

export function restoreDraft(draft: ConflictDraft | undefined, chunks: ConflictChunk[]) {
  const signature = JSON.stringify(chunks);
  return {
    choices: draft?.chunks === signature ? draft.choices : blocksOf(chunks).map(() => null),
    edited: draft?.edited ?? null,
  };
}
