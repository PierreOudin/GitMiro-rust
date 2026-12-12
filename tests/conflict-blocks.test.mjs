import assert from "node:assert/strict";
import test from "node:test";
import {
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
} from "../src/conflict-blocks.ts";

// The Kotlin ConflictFileTest file: a, block 0, b, block 1 (its lines end the file without a line ending).
const chunks = [
  { kind: "common", lines: ["a\n"] },
  { kind: "conflict", current: ["current 1\n"], incoming: ["incoming 1\n"] },
  { kind: "common", lines: ["b\n"] },
  { kind: "conflict", current: ["current 2"], incoming: ["incoming 2"] },
];
const [first, second] = blocksOf(chunks);

test("whole choices keep the chosen sides in the chosen order", () => {
  const choices = [wholeChoice(first, "incoming"), wholeChoice(second, "current-incoming")];
  // "current 2" has no line ending (end of file): one is added because "incoming 2" follows.
  assert.equal(resultText(chunks, choices, "\n"), "a\nincoming 1\nb\ncurrent 2\nincoming 2");
  assert.equal(
    resultText(chunks, [wholeChoice(first, "incoming-current"), wholeChoice(second, "incoming")], "\r\n"),
    "a\nincoming 1\ncurrent 1\nb\nincoming 2",
  );
});

test("neither is a decision that removes both sides, unlike an undecided block", () => {
  const neither = wholeChoice(first, "neither");
  assert.deepEqual(neither, { current: [], incoming: [], incoming_first: false });
  assert.equal(choiceLabel(first, neither), "Neither (both sides removed)");
  assert.equal(choiceLabel(first, null), "Undecided");
  assert.equal(resultText(chunks, [neither, wholeChoice(second, "current")], "\n"), "a\nb\ncurrent 2");
  assert.equal(resultText(chunks, [neither, null], "\n"), null);
  assert.deepEqual(resultLines(chunks, [neither, null]), [
    { text: "a\n", block: null },
    { text: "b\n", block: null },
    { undecided: 1 },
  ]);
});

test("lines are picked one by one, the side kept last going after the other", () => {
  const block = { kind: "conflict", current: ["c1\n", "c2\n", "c3\n"], incoming: ["i1\n", "i2\n"] };
  const one = [block];
  let choice = toggleLine(null, "current", 1);
  assert.deepEqual(choice, { current: [1], incoming: [], incoming_first: false });
  choice = toggleLine(toggleLine(choice, "incoming", 1), "incoming", 0);
  assert.equal(resultText(one, [choice], "\n"), "c2\ni1\ni2\n");
  assert.equal(choiceLabel(block, choice), "Selected lines");
  choice = toggleLine(choice, "current", 2);
  assert.equal(resultText(one, [choice], "\n"), "c2\nc3\ni1\ni2\n");
  // Incoming first, then current lines go after it.
  assert.equal(resultText(one, [toggleLine(toggleLine(null, "incoming", 0), "current", 0)], "\n"), "i1\nc1\n");
  // Dropping the last kept line makes the block undecided again, never "neither".
  assert.equal(toggleLine(toggleLine(null, "current", 0), "current", 0), null);
  assert.equal(choiceLabel(block, wholeChoice(block, "current-incoming")), "Current then incoming");
});

test("an empty side makes some whole choices write the same result", () => {
  const block = { kind: "conflict", current: [], incoming: ["x\n"] };
  assert.ok(sameResult(wholeChoice(block, "current"), wholeChoice(block, "neither")));
  assert.ok(sameResult(wholeChoice(block, "incoming"), wholeChoice(block, "current-incoming")));
  assert.ok(!sameResult(null, wholeChoice(block, "neither")));
});

test("conflict markers are found by their shape, not by any = sign", () => {
  assert.equal(markerLine("a\n<<<<<<< HEAD\nb\n=======\nc\n>>>>>>> other\n"), 2);
  assert.equal(markerLine("a\n>>>>>>>\n"), 2);
  assert.equal(markerLine("||||||| base\r\n"), 1);
  assert.equal(markerLine("title\n=======\nb"), null);
  assert.equal(markerLine("<<<<<<<x\na <<<<<<< b\n<<<<<< six\n"), null);
});

test("edit text uses \\n and display drops the line ending", () => {
  assert.equal(editableText("a\r\nb\r\n"), "a\nb\n");
  assert.equal(lineBody("a\r\n"), "a");
  assert.equal(lineBody("last"), "last");
});

test("a draft keeps its choices only for identical blocks, and its edited text always", () => {
  const draft = { chunks: JSON.stringify(chunks), choices: [wholeChoice(first, "current"), null], edited: "typed\n" };
  assert.deepEqual(restoreDraft(draft, chunks), { choices: draft.choices, edited: "typed\n" });
  const changed = [chunks[0], chunks[1]];
  assert.deepEqual(restoreDraft(draft, changed), { choices: [null], edited: "typed\n" });
  assert.deepEqual(restoreDraft(undefined, chunks), { choices: [null, null], edited: null });
});
