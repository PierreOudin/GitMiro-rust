import assert from "node:assert/strict";
import test from "node:test";
import { issueText, observationText, publicationMatches, runTagPublish, tagCheckText, tagPhaseText, tagPublishPreviewArgs, tagReportText } from "../src/tag-publish.ts";

const A = "a".repeat(40);
const B = "b".repeat(40);

test("tag publication IPC sends the remote, the tag ref and tokens only", async () => {
  assert.deepEqual(tagPublishPreviewArgs("/repo", "origin", "refs/tags/v1"), { path: "/repo", remote: "origin", refname: "refs/tags/v1" });
  const calls = []; const order = []; const phases = [];
  const invoke = async (command, args) => { calls.push([command, args]); return { outcome: "published", tag: { name: "v1" } }; };
  const listen = async (name, handler) => {
    order.push(`listen:${name}`);
    // A late event of an older operation and one of this operation.
    handler({ payload: { operation_id: "older", phase: "transferring", cancellable: true } });
    handler({ payload: { operation_id: "op-1", phase: "transferring", cancellable: true } });
    return () => order.push("unlisten");
  };
  const report = await runTagPublish(invoke, listen, "/repo", "confirmation-token", "op-1", p => phases.push(p.operation_id));
  assert.equal(report.outcome, "published");
  assert.deepEqual(calls, [["push_confirmed", { path: "/repo", confirmationToken: "confirmation-token", typedDestination: null, operationId: "op-1" }]]);
  assert.deepEqual(order, ["listen:push-progress", "unlisten"]);
  assert.deepEqual(phases, ["op-1"]);
  const failing = async () => { throw { kind: "snapshot_stale" }; };
  await assert.rejects(runTagPublish(failing, listen, "/repo", "t", "op-2", () => {}));
  assert.equal(order.at(-1), "unlisten");
});

test("a preparation only applies to the tag and object id still shown", () => {
  const prepared = { source_ref: "refs/tags/v1", source_id: A };
  assert.ok(publicationMatches(prepared, { refname: "refs/tags/v1", ref_object_id: A }));
  assert.ok(!publicationMatches(prepared, { refname: "refs/tags/v1", ref_object_id: B }));
  assert.ok(!publicationMatches(prepared, { refname: "refs/tags/v2", ref_object_id: A }));
  assert.ok(!publicationMatches(null, { refname: "refs/tags/v1", ref_object_id: A }));
});

test("observations distinguish absent, already published and a different remote tag", () => {
  assert.match(observationText({ remote_state: { state: "absent" }, preparation: { state: "confirmable", confirmation_token: "t", graph: null } }), /absent/);
  assert.match(observationText({ remote_state: { state: "present", id: A }, preparation: { state: "already_published" } }), /Already published.*Nothing will be pushed/);
  assert.match(observationText({ remote_state: { state: "present", id: B }, preparation: { state: "security_refusal", message: "different object", graph: null } }), /refused: different object/);
});

test("every publication result and verification has its own wording", () => {
  const outcomes = ["published", "already_up_to_date", "lease_stale", "hook_rejected", "server_rejected", "cancelled_before_launch", "remote_unknown"];
  const texts = outcomes.map(outcome => tagReportText({ outcome }));
  assert.equal(new Set(texts).size, outcomes.length);
  assert.match(tagReportText({ outcome: "already_up_to_date" }), /Nothing was written/);
  assert.match(tagReportText({ outcome: "lease_stale" }), /never replaces/);
  assert.match(tagReportText({ outcome: "remote_unknown" }), /never retries/);
  assert.match(tagReportText({ outcome: "future" }), /Unexpected publication result \(future\)/);
  assert.deepEqual(["matches_source", "matches_previous", "different"].map(comparison => tagCheckText({ comparison })),
    ["The remote tag now has the confirmed object id.", "The remote tag is still absent.", "The remote now has a different object under this tag name."]);
  assert.match(tagPhaseText({ phase: "transferring" }), /tag object/);
  assert.match(tagPhaseText({ phase: "preparing" }), /again/);
});

test("refusals never present an unreadable remote as absent", () => {
  assert.match(issueText({ kind: "snapshot_stale" }), /snapshot stale\). Nothing was pushed/);
  assert.match(issueText({ kind: "remote_unknown", reason: "invalid_response" }), /invalid response\): its state is unknown, not absent/);
  assert.equal(issueText({ kind: "security_refusal", message: "The remote must have exactly one push destination" }), "The remote must have exactly one push destination");
});
