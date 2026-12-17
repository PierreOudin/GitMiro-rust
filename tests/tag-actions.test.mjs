import test from "node:test";
import assert from "node:assert/strict";
import { checkoutConfirmable, checkoutHeadLabel, creationTarget, deleteSnapshotMatches } from "../src/tag-actions.ts";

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

const prepared = {
  repository: "D:/repo", repository_id: "D:/repo/.git", name: "v1", refname: "refs/tags/v1", ref_object_id: "a".repeat(40),
  mode: "annotated", commit_id: "c".repeat(40), commit_subject: "Release", head_branch: "main", head_id: "d".repeat(40),
  blocker: null, token: "t".repeat(40),
};
const shown = { refname: "refs/tags/v1", ref_object_id: "a".repeat(40), commit_id: "c".repeat(40) };

test("tag checkout confirms only the prepared snapshot of the tag still shown", () => {
  assert.equal(checkoutConfirmable(shown, prepared, false), true);
  assert.equal(checkoutConfirmable(shown, null, false), false, "no checkout without a preparation");
  assert.equal(checkoutConfirmable(shown, prepared, true), false, "busy");
  assert.equal(checkoutConfirmable(shown, { ...prepared, blocker: "dirty" }, false), false);
  assert.equal(checkoutConfirmable({ ...shown, ref_object_id: "b".repeat(40) }, prepared, false), false, "tag moved");
  assert.equal(checkoutConfirmable({ ...shown, commit_id: "e".repeat(40) }, prepared, false), false);
  assert.equal(checkoutConfirmable({ ...shown, refname: "refs/tags/v2" }, prepared, false), false);
  assert.equal(checkoutConfirmable({ ...shown, commit_id: null }, { ...prepared }, false), false, "no commit target");
});

test("tag checkout names the current HEAD", () => {
  assert.equal(checkoutHeadLabel(prepared), `branch main at ${"d".repeat(40)}`);
  assert.equal(checkoutHeadLabel({ head_branch: null, head_id: "d".repeat(40) }), `detached HEAD at ${"d".repeat(40)}`);
  assert.equal(checkoutHeadLabel({ head_branch: "main", head_id: null }), "unborn branch main");
});
