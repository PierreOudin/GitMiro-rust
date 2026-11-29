import assert from "node:assert/strict";
import test from "node:test";
import {
  diffGroupAfterChange,
  hunkRange,
  keepsShownDiff,
  lineKey,
  numberLines,
  selectedKeys,
  selectionBlocker,
  toggleLine,
  toSelection,
  unstagesAllOfNewFile,
  wholeHunk,
} from "../src/diff-selection.ts";

const line = (kind, text = "x", no_newline = false) => ({ kind, text, no_newline });
// @@ -3,4 +3,4 @@: context, removed, added, added, context, removed (no newline at end of file).
const hunk = {
  old_start: 3,
  new_start: 3,
  lines: [line("context"), line("removed"), line("added"), line("added"), line("context"), line("removed", "end", true)],
};

test("line numbers follow the hunk offsets, each line only on its own side", () => {
  assert.deepEqual(numberLines(hunk), [
    { old: 3, new: 3 },
    { old: 4, new: null },
    { old: null, new: 4 },
    { old: null, new: 5 },
    { old: 5, new: 6 },
    { old: 6, new: null },
  ]);
  // A new file starts at old 0: only new numbers.
  assert.deepEqual(numberLines({ old_start: 0, new_start: 1, lines: [line("added"), line("added")] }), [
    { old: null, new: 1 },
    { old: null, new: 2 },
  ]);
  assert.equal(hunkRange(hunk), "@@ -3,4 +3,4 @@");
});

test("a whole hunk selects its added and removed lines, never a context line", () => {
  assert.deepEqual(wholeHunk([hunk, hunk], 1), [{ hunk: 1, lines: [1, 2, 3, 5] }]);
});

test("the IPC selection is grouped by hunk and sorted numerically", () => {
  const keys = [lineKey(10, 3), lineKey(2, 7), lineKey(2, 1), lineKey(10, 0)];
  assert.deepEqual(toSelection(keys), [
    { hunk: 2, lines: [1, 7] },
    { hunk: 10, lines: [0, 3] },
  ]);
  assert.deepEqual(toSelection([]), []);
});

test("a selection belongs to its snapshot: a new diff drops it", () => {
  let selection = { snapshot: null, keys: new Set() };
  selection = toggleLine(selection, "header-a", lineKey(0, 1));
  selection = toggleLine(selection, "header-a", lineKey(0, 2));
  assert.deepEqual([...selectedKeys(selection, "header-a")], ["0:1", "0:2"]);
  selection = toggleLine(selection, "header-a", lineKey(0, 1)); // toggled off
  assert.deepEqual([...selectedKeys(selection, "header-a")], ["0:2"]);
  // After an action or a reload the diff has another header: nothing stays selected, and a new toggle starts afresh.
  assert.equal(selectedKeys(selection, "header-b").size, 0);
  assert.equal(selectedKeys(selection, null).size, 0);
  assert.deepEqual([...selectedKeys(toggleLine(selection, "header-b", lineKey(1, 0)), "header-b")], ["1:0"]);
});

test("lines are selectable only on a text diff with hunks that is not a deletion", () => {
  const header = "diff --git a/f b/f\nindex 1111..2222 100644\n--- a/f\n+++ b/f\n";
  assert.equal(selectionBlocker({ snapshot: header, hunks: [hunk] }), null);
  assert.match(selectionBlocker({ snapshot: header, hunks: [] }), /whole file/); // symlink, mode only, empty file
  assert.match(selectionBlocker({ snapshot: null, hunks: [] }), /whole file/); // binary, conflict
  const deleted = "diff --git a/f b/f\ndeleted file mode 100644\nindex 1111..0000\n--- a/f\n+++ /dev/null\n";
  assert.match(selectionBlocker({ snapshot: deleted, hunks: [hunk] }), /deleted file/);
});

test("after an action the diff stays on its group while it lists the file, else moves to the other one", () => {
  const entry = (bytes) => ({ path_bytes: bytes });
  const both = { staged: [entry([97])], unstaged: [entry([98]), entry([97])] };
  assert.equal(diffGroupAfterChange(both, [97], "unstaged"), "unstaged");
  assert.equal(diffGroupAfterChange(both, [97], "staged"), "staged");
  const stagedOnly = { staged: [entry([97])], unstaged: [entry([98])] };
  assert.equal(diffGroupAfterChange(stagedOnly, [97], "unstaged"), "staged");
  assert.equal(diffGroupAfterChange(stagedOnly, [99], "unstaged"), null);
  assert.equal(diffGroupAfterChange(stagedOnly, [97, 0], "staged"), null); // byte identity, not prefix
});

test("unstaging every line of a staged new file is recognised, so the page can point to the whole-file Unstage", () => {
  const created = {
    snapshot: ["diff --git a/n b/n", "new file mode 100644", "index 0000..1111", "--- /dev/null", "+++ b/n", ""].join("\n"),
    hunks: [{ old_start: 0, new_start: 1, lines: [line("added"), line("added"), line("added")] }],
  };
  assert.equal(unstagesAllOfNewFile(created, "staged", wholeHunk(created.hunks, 0)), true);
  assert.equal(unstagesAllOfNewFile(created, "staged", [{ hunk: 0, lines: [0, 2] }]), false);
  assert.equal(unstagesAllOfNewFile(created, "unstaged", wholeHunk(created.hunks, 0)), false); // staging is fine
  const modified = { snapshot: "diff --git a/f b/f\nindex 1111..2222 100644\n", hunks: [hunk] };
  assert.equal(unstagesAllOfNewFile(modified, "staged", wholeHunk([hunk], 0)), false);
});

test("a re-read diff keeps the shown one only with the same snapshot and hunk count", () => {
  const hunk = { old_start: 1, new_start: 1, lines: [] };
  const shown = { snapshot: "diff --git a/f b/f\n", hunks: [hunk] };
  assert.equal(keepsShownDiff(shown, { snapshot: shown.snapshot, hunks: [hunk] }), true);
  // A `filter` attribute added in .gitattributes: same blobs, no hunks any more.
  assert.equal(keepsShownDiff(shown, { snapshot: shown.snapshot, hunks: [] }), false);
  assert.equal(keepsShownDiff(shown, { snapshot: "diff --git a/f b/f\nindex 1..2\n", hunks: [hunk] }), false);
  assert.equal(keepsShownDiff(null, shown), false);
  assert.equal(keepsShownDiff({ snapshot: null, hunks: [] }, { snapshot: null, hunks: [] }), false);
});
