import assert from "node:assert/strict";
import test from "node:test";
import {
  actionBlocker,
  branchActions,
  branchBadges,
  branchMutation,
  createRequestGuard,
  defaultUpstream,
  headText,
  readSnapshot,
  runBranchMutation,
  trackingName,
  trackingState,
  trackingText,
  upstreamTargets,
} from "../src/branches.ts";

const A = "a".repeat(40);
const B = "b".repeat(40);
const C = "c".repeat(40);
const TOKEN = "gm87-v2 /repo attached refs/heads/main " + A + " 0123";
const noConfig = { remote: null, merge: null };

function local(name, extra = {}) {
  return { refname: `refs/heads/${name}`, name, id: A, symbolic_target: null, current: false, upstream: null, config: noConfig, worktree: null, ...extra };
}
function remote(name, extra = {}) {
  return { ...local(name, extra), refname: `refs/remotes/${name}`, ...extra };
}
const upstream = (name, extra = {}) => ({ refname: `refs/remotes/${name}`, name, gone: false, ahead: 0, behind: 0, ...extra });
const originConfig = (branch) => ({ remote: "origin", merge: `refs/heads/${branch}` });

const main = local("main", { current: true, upstream: upstream("origin/main", { ahead: 2, behind: 1 }), config: originConfig("main") });
const topic = local("topic", { id: B });
const gone = local("gone", { upstream: upstream("origin/gone", { gone: true, ahead: null, behind: null }), config: originConfig("gone") });
const unmapped = local("unmapped", { config: { remote: "nowhere", merge: "refs/heads/unmapped" } });
const elsewhere = local("elsewhere", { worktree: "/tmp/other" });
const originMain = remote("origin/main", { id: C });
const originFeature = remote("origin/feature/x", { id: C });
const originHead = remote("origin/HEAD", { id: C, symbolic_target: "refs/remotes/origin/main" });
const list = (head = { state: "attached", refname: "refs/heads/main", name: "main", id: A }) => ({
  head,
  local: [elsewhere, gone, main, topic, unmapped],
  remote: [originHead, originFeature, originMain],
  token: TOKEN,
});

// A fake `invoke` that records each call and answers from `handlers` (a value, or a function of the arguments).
function fakeInvoke(handlers) {
  const calls = [];
  const invoke = async (command, args) => {
    calls.push([command, args]);
    const handler = handlers[command];
    if (handler === undefined) throw new Error(`unexpected command ${command}`);
    return typeof handler === "function" ? handler(args) : handler;
  };
  return { invoke, calls };
}

test("HEAD states: attached shows the branch, detached the commit, unborn the name without an id", () => {
  assert.equal(headText({ state: "attached", refname: "refs/heads/main", name: "main", id: A }), "On main at aaaaaaa");
  assert.equal(headText({ state: "detached", id: B }), "Detached HEAD at bbbbbbb");
  assert.equal(headText({ state: "unborn", refname: "refs/heads/main", name: "main" }), "On main, no commit yet");
});

test("upstream states: none, present, gone and unmappable are told apart; unknown counts are never 0", () => {
  assert.equal(trackingState(topic), "none");
  assert.equal(trackingText(topic), "No upstream.");
  assert.equal(trackingState(main), "present");
  assert.equal(trackingText(main), "Tracks origin/main: 2 ahead, 1 behind.");
  assert.equal(trackingText(local("x", { upstream: upstream("origin/x"), config: originConfig("x") })), "Tracks origin/x: up to date with it.");
  assert.equal(trackingState(gone), "gone");
  assert.equal(trackingText(gone), "Tracks origin/gone, which no longer exists: ahead/behind unknown.");
  assert.equal(trackingState(unmapped), "unmapped");
  assert.match(trackingText(unmapped), /cannot map.*branch\.unmapped\.remote = nowhere, branch\.unmapped\.merge = refs\/heads\/unmapped/);
  const unknown = local("u", { upstream: upstream("origin/u", { ahead: null, behind: 3 }), config: originConfig("u") });
  assert.equal(trackingText(unknown), "Tracks origin/u: ahead/behind unknown.");
  for (const branch of [gone, unknown]) {
    assert.ok(!/\b0\b/.test(`${trackingText(branch)} ${branchBadges(branch).join(" ")}`), branch.name);
  }
  // No upstream is never "in sync", and a remote-tracking branch has no tracking line.
  assert.deepEqual(branchBadges(topic), []);
  assert.equal(trackingText(originMain), null);
});

test("sidebar badges: current, counts, gone, unmappable, worktree and symbolic target", () => {
  assert.deepEqual(branchBadges(main), ["current", "↑2 ↓1"]);
  assert.deepEqual(branchBadges(gone), ["gone"]);
  assert.deepEqual(branchBadges(unmapped), ["unmapped"]);
  assert.deepEqual(branchBadges(elsewhere), ["worktree"]);
  assert.deepEqual(branchBadges(originHead), ["→ origin/main"]);
  assert.deepEqual(branchBadges(local("u", { upstream: upstream("origin/u", { ahead: null, behind: null }), config: originConfig("u") })), ["↑? ↓?"]);
});

test("a symbolic reference and a branch of another worktree are no action targets", () => {
  const head = list().head;
  assert.deepEqual(branchActions(originHead), []);
  assert.match(actionBlocker("track", originHead, head), /symbolic reference/);
  assert.match(actionBlocker("checkout", elsewhere, head), /another worktree \(\/tmp\/other\)/);
  assert.match(actionBlocker("rename", elsewhere, head), /another worktree/);
  assert.match(actionBlocker("delete", elsewhere, head), /another worktree/);
  assert.equal(actionBlocker("upstream", elsewhere, head), null);
  assert.match(actionBlocker("checkout", main, head), /already the current branch/);
  assert.match(actionBlocker("delete", main, head), /current branch/);
  assert.equal(actionBlocker("checkout", topic, head), null);
  assert.equal(actionBlocker("delete", gone, head), null, "a gone branch follows the same rules");
  assert.match(actionBlocker("unupstream", topic, head), /has no upstream/);
  assert.equal(actionBlocker("unupstream", unmapped, head), null);
  assert.match(actionBlocker("checkout", originMain, head), /does not apply/);
  assert.match(actionBlocker("track", topic, head), /does not apply/);
  assert.deepEqual(branchActions(originMain), ["track"]);
});

test("upstream targets: remote-tracking and other local branches, never origin/HEAD nor the branch itself", () => {
  const targets = upstreamTargets(list(), topic).map((branch) => branch.name);
  assert.deepEqual(targets, ["origin/feature/x", "origin/main", "elsewhere", "gone", "main", "unmapped"]);
  assert.equal(defaultUpstream(list(), main), "refs/remotes/origin/main");
  assert.equal(defaultUpstream(list(), local("feature/x")), "refs/remotes/origin/feature/x");
  assert.equal(defaultUpstream(list(), topic), "");
  // The remote branch of the same name, not one that only ends like it (origin/feature/x sorts before origin/x).
  const withX = { ...list(), remote: [originFeature, remote("origin/x", { id: C })] };
  assert.equal(defaultUpstream(withX, local("x")), "refs/remotes/origin/x");
  assert.equal(defaultUpstream({ ...list(), remote: [originFeature] }, local("x")), "");
  assert.equal(trackingName(originFeature), "feature/x");
});

test("opening a confirmation only reads the branches, and shows the fresh read, not the id the graph showed", async () => {
  const fresh = list();
  fresh.local = fresh.local.map((branch) => branch.name === "topic" ? { ...branch, id: C } : branch);
  const { invoke, calls } = fakeInvoke({ list_branches: fresh });
  const snapshot = await readSnapshot(invoke, "/repo", { action: "checkout", refname: "refs/heads/topic", shownId: B });
  assert.deepEqual(calls, [["list_branches", { path: "/repo" }]]);
  assert.equal(snapshot.branch.id, C);
  const mutation = branchMutation("checkout", snapshot, { name: "", target: "" });
  assert.deepEqual(mutation.args, { refname: "refs/heads/topic", expectedId: C, token: TOKEN });
  assert.equal(mutation.command, "checkout_branch");
});

test("a branch gone, or no longer accepting the action, between selection and confirmation is refused", async () => {
  const { invoke } = fakeInvoke({ list_branches: list() });
  await assert.rejects(readSnapshot(invoke, "/repo", { action: "delete", refname: "refs/heads/vanished", shownId: A }), /vanished no longer exists\. Nothing was changed/);
  await assert.rejects(readSnapshot(invoke, "/repo", { action: "checkout", refname: "refs/heads/main", shownId: A }), /already the current branch/);
  await assert.rejects(readSnapshot(invoke, "/repo", { action: "track", refname: "refs/remotes/origin/HEAD", shownId: C }), /symbolic/);
});

test("create starts from HEAD's fresh commit, or a chosen branch, never from an unborn HEAD", async () => {
  const attached = await readSnapshot(fakeInvoke({ list_branches: list() }).invoke, "/repo", { action: "create", refname: null, shownId: null });
  assert.deepEqual(branchMutation("create", attached, { name: "new", target: "" }).args, { name: "new", startId: A, token: TOKEN });
  const detached = await readSnapshot(fakeInvoke({ list_branches: list({ state: "detached", id: B }) }).invoke, "/repo", { action: "create", refname: null, shownId: null });
  assert.equal(branchMutation("create", detached, { name: "new", target: "" }).args.startId, B);
  const fromTopic = await readSnapshot(fakeInvoke({ list_branches: list() }).invoke, "/repo", { action: "create", refname: "refs/heads/topic", shownId: B });
  assert.deepEqual(branchMutation("create", fromTopic, { name: "new", target: "" }).args, { name: "new", startId: B, token: TOKEN });
  const unborn = list({ state: "unborn", refname: "refs/heads/main", name: "main" });
  await assert.rejects(readSnapshot(fakeInvoke({ list_branches: unborn }).invoke, "/repo", { action: "create", refname: null, shownId: null }), /no commit yet/);
  assert.throws(() => branchMutation("create", { branches: unborn, branch: null }, { name: "new", target: "" }), /no commit yet/);
});

test("track, rename and delete send the shown branch, its id and the token", () => {
  const snapshot = (branch) => ({ branches: list(), branch });
  assert.deepEqual(branchMutation("track", snapshot(originFeature), { name: "feature/x", target: "" }), {
    command: "create_tracking_branch",
    args: { remoteRefname: "refs/remotes/origin/feature/x", expectedId: C, name: "feature/x", token: TOKEN },
    running: "Creating feature/x from origin/feature/x…",
    done: "Created feature/x, tracking origin/feature/x, and switched to it",
  });
  assert.deepEqual(branchMutation("rename", snapshot(main), { name: "trunk", target: "" }).args,
    { refname: "refs/heads/main", expectedId: A, newName: "trunk", token: TOKEN });
  const deletion = branchMutation("delete", snapshot(gone), { name: "", target: "" });
  assert.equal(deletion.command, "delete_branch");
  assert.deepEqual(deletion.args, { refname: "refs/heads/gone", expectedId: A, token: TOKEN });
});

test("set and remove upstream send the shown settings, upstream and target; removal sends null targets", () => {
  const set = branchMutation("upstream", { branches: list(), branch: main }, { name: "", target: "refs/heads/topic" });
  assert.equal(set.command, "set_branch_upstream");
  assert.deepEqual(set.args, {
    refname: "refs/heads/main",
    expectedId: A,
    expectedConfig: { remote: "origin", merge: "refs/heads/main" },
    expectedUpstream: "refs/remotes/origin/main",
    upstreamRefname: "refs/heads/topic",
    upstreamId: B,
    token: TOKEN,
  });
  const first = branchMutation("upstream", { branches: list(), branch: topic }, { name: "", target: "refs/remotes/origin/main" });
  assert.deepEqual([first.args.expectedConfig, first.args.expectedUpstream], [noConfig, null]);
  const removal = branchMutation("unupstream", { branches: list(), branch: unmapped }, { name: "", target: "refs/remotes/origin/main" });
  assert.deepEqual(removal.args, {
    refname: "refs/heads/unmapped",
    expectedId: A,
    expectedConfig: { remote: "nowhere", merge: "refs/heads/unmapped" },
    expectedUpstream: null,
    upstreamRefname: null,
    upstreamId: null,
    token: TOKEN,
  });
  assert.throws(() => branchMutation("upstream", { branches: list(), branch: topic }, { name: "", target: "refs/remotes/origin/HEAD" }), /Choose the upstream/);
  assert.throws(() => branchMutation("upstream", { branches: list(), branch: topic }, { name: "", target: "refs/heads/topic" }), /Choose the upstream/);
});

const checkout = () => branchMutation("checkout", { branches: list(), branch: topic }, { name: "", target: "" });

test("success: the action's own summary is shown and the branches are read again, nothing else", async () => {
  const { invoke, calls } = fakeInvoke({ checkout_branch: { branch: "topic" }, list_branches: list() });
  const result = await runBranchMutation(invoke, "/repo", checkout());
  assert.deepEqual(calls.map(([command]) => command), ["checkout_branch", "list_branches"]);
  assert.deepEqual(calls[0][1], { path: "/repo", refname: "refs/heads/topic", expectedId: B, token: TOKEN });
  assert.deepEqual(result.summary, { branch: "topic" });
  assert.equal(result.error, null);
  assert.equal(result.branches.token, TOKEN);
});

test("a stale token is refused once, not retried, and the repository and branches are read again", async () => {
  const stale = "The repository changed since the branches were shown (HEAD, index or working tree). Nothing was changed; reload the branches and try again";
  const { invoke, calls } = fakeInvoke({
    checkout_branch: () => Promise.reject(stale),
    open_repository: { branch: "main" },
    list_branches: list(),
  });
  const result = await runBranchMutation(invoke, "/repo", checkout());
  assert.deepEqual(calls.map(([command]) => command), ["checkout_branch", "open_repository", "list_branches"]);
  assert.deepEqual(calls[1][1], { path: "/repo" });
  assert.equal(result.error, stale);
  assert.deepEqual(result.summary, { branch: "main" });
});

test("an error after a partial change reloads the repository, and a failed reload is reported, not hidden", async () => {
  const partial = "Switched to 'topic', but Git reported an error afterwards: hook failed";
  const reloaded = await runBranchMutation(fakeInvoke({
    checkout_branch: () => Promise.reject(partial),
    open_repository: { branch: "topic" },
    list_branches: list(),
  }).invoke, "/repo", checkout());
  assert.deepEqual([reloaded.error, reloaded.summary], [partial, { branch: "topic" }]);
  const unreadable = await runBranchMutation(fakeInvoke({
    checkout_branch: () => Promise.reject(partial),
    open_repository: () => Promise.reject("Could not read repository"),
    list_branches: () => Promise.reject("Could not read the branches"),
  }).invoke, "/repo", checkout());
  assert.equal(unreadable.summary, null);
  assert.equal(unreadable.reloadError, "Could not read repository");
  assert.equal(unreadable.branches, null);
  assert.equal(unreadable.branchesError, "Could not read the branches");
});

test("an answer for a repository closed or reopened since, or overtaken by a later list, is dropped", () => {
  const guard = createRequestGuard();
  guard.setRepository("/one");
  const action = guard.begin("/one");
  const firstList = guard.begin("/one", true);
  const secondList = guard.begin("/one", true);
  assert.equal(action(), true);
  assert.equal(firstList(), false, "a later list wins");
  assert.equal(secondList(), true);
  guard.setRepository("/two");
  assert.equal(action(), false, "another repository was opened meanwhile");
  assert.equal(secondList(), false);
  const reopened = guard.begin("/two");
  guard.setRepository("/two");
  assert.equal(reopened(), false, "the same repository opened again starts afresh");
  assert.equal(guard.begin("/one")(), false, "a request for a repository that is not open never applies");
});
