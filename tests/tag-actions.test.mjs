import test from "node:test";
import assert from "node:assert/strict";
import { creationTarget, deleteSnapshotMatches } from "../src/tag-actions.ts";

test("new tag uses the selected history commit before falling back to HEAD", () => {
  assert.equal(creationTarget("b".repeat(40), "a".repeat(40)), "b".repeat(40));
  assert.equal(creationTarget(null, "a".repeat(40)), "a".repeat(40));
  assert.equal(creationTarget(null, null), "");
});

test("delete confirmation accepts only exact tag ref and direct object snapshot", () => {
  const selected = { refname: "refs/tags/release", ref_object_id: "a".repeat(40) };
  assert.equal(deleteSnapshotMatches(selected, { ...selected }), true);
  assert.equal(deleteSnapshotMatches(selected, { ...selected, ref_object_id: "b".repeat(40) }), false);
  assert.equal(deleteSnapshotMatches(selected, { ...selected, refname: "refs/tags/other" }), false);
});

test("a tag replaced after its detail dialog opened cannot reach confirmed deletion", () => {
  const selectedWhenDialogOpened = { refname: "refs/tags/release", ref_object_id: "a".repeat(40) };
  const replacementAfterPreview = { refname: "refs/tags/release", ref_object_id: "b".repeat(40) };
  assert.equal(deleteSnapshotMatches(selectedWhenDialogOpened, replacementAfterPreview), false);
});
