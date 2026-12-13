import assert from "node:assert/strict";
import test from "node:test";
import { createRequestGuard } from "../src/branches.ts";
import {
  applyProgress,
  changeLines,
  changesText,
  editFields,
  fetchSummary,
  isRunning,
  newFetchPrompt,
  newOperationId,
  outcomeText,
  ownsRef,
  progressText,
  readRemoteSnapshot,
  remoteBadges,
  remoteMutation,
  retryable,
  runFetch,
  scopeText,
} from "../src/remotes.ts";

const A = "a".repeat(40);
const B = "b".repeat(40);
const TOKEN = "gm92-v1 /repo 0123";

function remote(name, extra = {}) {
  return {
    name,
    urls: [`https://***@host/${name}.git`],
    push_urls: [],
    effective_urls: null,
    refspecs: [`+refs/heads/*:refs/remotes/${name}/*`],
    scopes: ["local"],
    prune_configured: false,
    refs: [{ refname: `refs/remotes/${name}/main`, id: A, symbolic_target: null }],
    collides_with: [],
    fetch_blocked: null,
    edit_blocked: null,
    remove_blocked: null,
    removal: { refs: [], settings: [], kept_settings: [] },
    ...extra,
  };
}
const origin = remote("origin");
const mirror = remote("mirror", {
  urls: ["https://host/a.git?***", "https://host/b.git"],
  push_urls: ["ssh://***@host/a.git"],
  effective_urls: ["https://proxy/a.git?***"],
  collides_with: ["origin"],
  fetch_blocked: "its remote-tracking refs overlap those of 'origin'",
  edit_blocked: "it has several URLs or push URLs",
  remove_blocked: "it is set outside this repository's own config (global)",
  scopes: ["global", "local"],
});
const listing = { remotes: [origin, mirror], token: TOKEN };

/** A fake `invoke` that records every call and answers from `answers` (a value, an Error to throw, or a function). */
function fakeInvoke(answers) {
  const calls = [];
  const invoke = async (command, args) => {
    calls.push([command, args]);
    const answer = answers[command];
    if (answer instanceof Error) throw answer.message;
    return typeof answer === "function" ? answer(args) : answer;
  };
  return { invoke, calls };
}

const run = (extra = {}) => ({
  operationId: "fetch-1",
  path: "/repo",
  remote: null,
  prune: false,
  cancelling: false,
  progress: null,
  report: null,
  error: null,
  ...extra,
});
const result = (name, outcome, extra = {}) => ({ remote: name, outcome, changes: [], other_changes: [], message: null, ...extra });
const report = (remotes, prune = false) => ({ operation_id: "fetch-1", prune, remotes });

test("shows several URLs, a push URL, a rewrite, an overlap and a refused fetch as marks", () => {
  assert.deepEqual(remoteBadges(origin), []);
  assert.deepEqual(remoteBadges(mirror), ["2 URLs", "push URL", "rewritten", "overlaps", "no fetch"]);
  assert.equal(scopeText(["local", "included", "global", "elsewhere"]),
    "this repository's config, a file the repository's config includes, your global Git config, elsewhere");
  assert.ok(ownsRef(origin, "refs/remotes/origin/main"));
  assert.ok(!ownsRef(origin, "refs/remotes/origin-old/main"), "by the refs Rust listed, never by a name prefix");
});

test("a dialog reads the remotes again and refuses a remote gone or no longer accepting the action", async () => {
  const { invoke, calls } = fakeInvoke({ list_remotes: listing });
  assert.deepEqual(await readRemoteSnapshot(invoke, "/repo", "add", null), { remotes: listing, remote: null });
  assert.deepEqual(calls[0], ["list_remotes", { path: "/repo" }]);
  assert.equal((await readRemoteSnapshot(invoke, "/repo", "remove", "origin")).remote, origin);
  await assert.rejects(readRemoteSnapshot(invoke, "/repo", "edit", "gone"), (error) => error.includes("'gone' no longer exists"));
  await assert.rejects(readRemoteSnapshot(invoke, "/repo", "edit", "mirror"), (error) => error.includes("cannot be edited here: it has several URLs"));
  await assert.rejects(readRemoteSnapshot(invoke, "/repo", "remove", "mirror"), (error) => error.includes("cannot be removed here"));
  const failing = fakeInvoke({ list_remotes: new Error("Could not read the remotes: boom") });
  await assert.rejects(readRemoteSnapshot(failing.invoke, "/repo", "add", null), /boom/);
});

test("builds add, edit and remove from the snapshot's token; an untouched masked URL is sent back as shown", () => {
  const snapshot = { remotes: listing, remote: null };
  const add = remoteMutation("add", snapshot, { name: " up ", url: " https://host/up.git ", pushUrl: "  " });
  assert.equal(add.command, "add_remote");
  assert.deepEqual(add.args, { token: TOKEN, name: "up", url: "https://host/up.git", pushUrl: null });

  const fields = editFields(origin);
  assert.deepEqual(fields, { name: "origin", url: "https://***@host/origin.git", pushUrl: "" });
  const edit = remoteMutation("edit", { remotes: listing, remote: origin }, fields);
  // Rust reads the redacted value back as "keep the stored URL": the page never holds, nor sends, the secret.
  assert.deepEqual(edit.args, { token: TOKEN, name: "origin", url: "https://***@host/origin.git", pushUrl: null });
  const push = remoteMutation("edit", { remotes: listing, remote: origin }, { ...fields, pushUrl: "ssh://git@host/o.git" });
  assert.equal(push.args.pushUrl, "ssh://git@host/o.git");

  const remove = remoteMutation("remove", { remotes: listing, remote: origin }, fields);
  assert.deepEqual([remove.command, remove.args], ["remove_remote", { token: TOKEN, name: "origin" }]);
  assert.throws(() => remoteMutation("remove", snapshot, fields), /No remote was chosen/);
});

test("prune is off at every opening, reload and retry", () => {
  assert.deepEqual(newFetchPrompt(null), { remote: null, snapshot: null, readError: null, prune: false });
  assert.equal(newFetchPrompt("origin").prune, false);
});

test("draws a new operation id the backend accepts for every fetch", () => {
  const ids = new Set(Array.from({ length: 50 }, newOperationId));
  assert.equal(ids.size, 50);
  for (const id of ids) assert.match(id, /^[A-Za-z0-9_-]{1,64}$/);
});

test("installs the progress listener before the fetch starts and removes it however the fetch ends", async () => {
  const order = [];
  let handler = null;
  const listen = async (event, callback) => {
    order.push(`listen ${event}`);
    handler = callback;
    return () => order.push("unlisten");
  };
  const done = report([result("origin", "fetched")]);
  const { invoke, calls } = fakeInvoke({
    fetch_remotes: () => {
      order.push("fetch");
      handler({ payload: { operation_id: "fetch-1", remote: "origin", index: 1, total: 1, outcome: "running" } });
      return done;
    },
  });
  const events = [];
  assert.equal(await runFetch(invoke, listen, run({ remote: "origin", prune: true }), TOKEN, (event) => events.push(event)), done);
  assert.deepEqual(order, ["listen fetch-progress", "fetch", "unlisten"]);
  assert.deepEqual(calls[0], ["fetch_remotes", { path: "/repo", token: TOKEN, operationId: "fetch-1", remote: "origin", prune: true }]);
  assert.equal(events.length, 1);

  order.length = 0;
  const failing = fakeInvoke({ fetch_remotes: new Error("A fetch is already running") });
  await assert.rejects(runFetch(failing.invoke, listen, run(), TOKEN, () => {}), /already running/);
  assert.deepEqual(order, ["listen fetch-progress", "unlisten"], "an IPC error still removes the listener");
  assert.equal(failing.calls[0][1].remote, null, "null: every remote");
});

test("applies progress only to the running fetch it belongs to", () => {
  const event = (extra = {}) => ({ operation_id: "fetch-1", remote: "b", index: 2, total: 3, outcome: "running", ...extra });
  const running = applyProgress(run(), event());
  assert.equal(progressText(running), "Fetching b (2 of 3)…");
  assert.ok(!/%/.test(progressText(running)), "never a made-up percentage");
  assert.equal(progressText(run()), "Starting to fetch every remote…");
  assert.equal(progressText(applyProgress(running, event({ outcome: "failed" }))), "b failed (2 of 3)");
  assert.equal(progressText({ ...running, cancelling: true }), "Cancelling the fetch…");

  assert.equal(applyProgress(running, event({ operation_id: "fetch-0", remote: "old" })), running, "an earlier fetch's late event");
  const ended = { ...running, report: report([]) };
  assert.equal(applyProgress(ended, event({ index: 3 })), ended, "a late event after the report");
  assert.equal(applyProgress(null, event()), null);
  assert.ok(isRunning(running) && !isRunning(ended) && !isRunning({ ...running, error: "x" }) && !isRunning(null));
});

test("tells a full success, a partial success, a failure, a cancel and an empty fetch apart", () => {
  assert.deepEqual(fetchSummary(report([result("a", "fetched"), result("b", "fetched")], true)),
    { kind: "success", text: "Fetched all 2 remotes with prune." });
  assert.equal(fetchSummary(report([result("a", "fetched")])).text, "Fetched a.");
  assert.equal(fetchSummary(report([result("a", "fetched"), result("b", "refused"), result("c", "timed_out")])).kind, "partial");
  assert.equal(fetchSummary(report([result("a", "failed")])).text, "Could not fetch a.");
  assert.equal(fetchSummary(report([result("a", "failed"), result("b", "refused")])).kind, "failed");
  assert.deepEqual(fetchSummary(report([result("a", "fetched"), result("b", "cancelled"), result("c", "not_started")])),
    { kind: "cancelled", text: "Fetch cancelled: 1 of 3 fetched, 2 stopped or not started." });
  assert.equal(fetchSummary(report([])).kind, "nothing");
  // An outcome this page does not know is never counted as fetched.
  assert.equal(fetchSummary(report([result("a", "fetched"), result("b", "mystery")])).kind, "partial");
  assert.equal(outcomeText("mystery"), "ended with an unknown outcome (mystery)");
  assert.equal(outcomeText("timed_out"), "timed out");
  assert.deepEqual(retryable(report([result("a", "fetched"), result("b", "failed"), result("c", "not_started")])), ["b", "c"]);
});

test("lists created, moved and pruned refs, and never shows unknown changes as none", () => {
  assert.deepEqual(changeLines([
    { refname: "refs/remotes/origin/new", old_id: null, new_id: A },
    { refname: "refs/remotes/origin/main", old_id: A, new_id: B },
    { refname: "refs/remotes/origin/gone", old_id: B, new_id: null },
  ]), ["origin/new: created at aaaaaaa", "origin/main: aaaaaaa → bbbbbbb", "origin/gone: deleted (was bbbbbbb)"]);
  assert.equal(changesText(result("a", "fetched")), "No remote-tracking branch changed.");
  assert.equal(changesText(result("a", "fetched", { changes: [{ refname: "refs/remotes/a/x", old_id: null, new_id: A }] })), "");
  assert.match(changesText(result("a", "failed", { changes: null })), /unknown: the refs could not be read again/);
  assert.match(changesText(result("a", "cancelled", { changes: null })), /unknown/);
  assert.match(changesText(result("a", "refused", { changes: null })), /Git did not run for it/);
  assert.match(changesText(result("a", "not_started", { changes: null })), /Git did not run for it/);
});

test("drops remote answers for a repository switched or reopened meanwhile, and all but the last list", () => {
  const guard = createRequestGuard();
  guard.setRepository("/a");
  const first = guard.begin("/a", true);
  const second = guard.begin("/a", true);
  const dialog = guard.begin("/a");
  assert.ok(!first() && second() && dialog());
  guard.setRepository("/b");
  assert.ok(!second() && !dialog(), "a fetch or dialog answer never reaches another repository");
});
