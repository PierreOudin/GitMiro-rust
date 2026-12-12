import assert from "node:assert/strict";
import test from "node:test";
import { revealLabel, revealMessage } from "../src/reveal.ts";

test("the action name starts with its visible text and names the file", () => {
  assert.equal(revealLabel("src/main.rs"), "Show src/main.rs in file explorer");
  assert.ok(revealLabel("dossier à espaces/fi,chier.txt").startsWith("Show "));
});

test("each outcome gets its own status message", () => {
  assert.equal(revealMessage("a.txt", "selected"), "Showing a.txt in the file explorer");
  assert.equal(revealMessage("gone.txt", "missing"), "gone.txt is not on disk; opened its closest existing folder");
  assert.equal(
    revealMessage("a.txt", "folderOnly"),
    "Opened the folder of a.txt; the file explorer could not select it",
  );
});
