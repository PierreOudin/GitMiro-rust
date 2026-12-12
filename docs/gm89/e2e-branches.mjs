// GM-89 real-app driver: the branch panel and its confirmations on the release GitMiro exe (WebView2), driven over the
// DevTools protocol with real key events. Every Git state is read with Git after each step; the repositories and the
// WebView2 profile live in a new temporary directory created by this run (e2e-workdir.mjs), removed only after a
// fully passing run. The screenshots directory is only written to, never emptied.
// usage: node docs/gm89/e2e-branches.mjs <exe> <shotsDir>
import { spawn, execFileSync } from "node:child_process";
import { existsSync, mkdirSync, readFileSync, rmSync, statSync, writeFileSync } from "node:fs";
import { createServer } from "node:net";
import { join } from "node:path";
import { createWorkDir } from "./e2e-workdir.mjs";

const args = process.argv.slice(2);
if (args.length !== 2 || !existsSync(args[0]) || !statSync(args[0]).isFile()) {
  console.error("usage: node docs/gm89/e2e-branches.mjs <exe> <shotsDir>  (the working directory is created in the temp folder)");
  process.exit(2);
}
const [exe, shots] = args;
mkdirSync(shots, { recursive: true });
const { work, gitConfig, webviewData, cleanup } = createWorkDir();
console.log(`work directory: ${work}`);
const env = { ...process.env, GIT_CONFIG_GLOBAL: gitConfig, GIT_CONFIG_NOSYSTEM: "1" };

// Fixture: a bare origin; main one commit ahead of origin/main; merged (on base), unique (own commit), topic,
// conflict (shared.txt differs), gone (its upstream deleted on the remote), unmapped (settings of no remote), wtbranch
// (checked out in a linked worktree), origin/feature/x to track, symbolic origin/HEAD, and an unstaged change.
const repo = join(work, "branches-repo");
const origin = join(work, "origin.git");
const worktree = join(work, "linked-worktree");
const run = (cwd, ...args) => execFileSync("git", ["-C", cwd, ...args], { encoding: "utf8", env, stdio: ["pipe", "pipe", "pipe"] });
const git = (...args) => run(repo, ...args);
const write = (name, data) => writeFileSync(join(repo, name), data);
const read = (name) => readFileSync(join(repo, name), "utf8");
mkdirSync(repo);
git("init", "-q", "-b", "main");
for (const [key, value] of [["core.autocrlf", "false"], ["commit.gpgsign", "false"], ["user.name", "GM-89 E2E"], ["user.email", "gm89@example.invalid"]]) git("config", key, value);
write("notes.txt", "notes\n");
write("shared.txt", "shared\n");
git("add", ".");
git("commit", "-q", "-m", "Base");
for (const name of ["merged", "topic", "unmapped", "feature/x", "gone-later"]) git("branch", name);
git("checkout", "-q", "-b", "conflict");
write("shared.txt", "shared on conflict\n");
git("commit", "-q", "-am", "Conflict side");
git("checkout", "-q", "-b", "unique", "main");
write("unique.txt", "only here\n");
git("add", ".");
git("commit", "-q", "-m", "Unique work");
git("checkout", "-q", "main");
run(work, "init", "-q", "--bare", origin);
git("remote", "add", "origin", origin);
git("push", "-q", "origin", "main", "feature/x", "gone-later");
git("remote", "set-head", "origin", "main");
git("branch", "-q", "-u", "origin/main", "main");
git("branch", "-q", "--track", "gone", "origin/gone-later");
git("push", "-q", "origin", "--delete", "gone-later");
git("branch", "-q", "-D", "feature/x", "gone-later");
git("config", "branch.unmapped.remote", "nowhere");
git("config", "branch.unmapped.merge", "refs/heads/unmapped");
write("ahead.txt", "ahead\n");
git("add", ".");
git("commit", "-q", "-m", "Ahead of origin");
git("worktree", "add", "-q", "-b", "wtbranch", worktree);
write("notes.txt", "notes\nlocal edit, not staged\n");
const empty = join(work, "empty-repo");
mkdirSync(empty);
run(empty, "init", "-q", "-b", "main");

const id = (ref) => git("rev-parse", "--verify", "-q", ref).trim();
const exists = (ref) => { try { id(ref); return true; } catch { return false; } };
const head = () => { try { return git("symbolic-ref", "-q", "--short", "HEAD").trim(); } catch { return `detached ${id("HEAD")}`; } };
const configOf = (name) => { try { return git("config", "--get-regexp", `^branch\\.${name.replace(/[/.]/g, "\\$&")}\\.`).trim(); } catch { return ""; } };
/** Everything a refused action must leave alone: HEAD, refs, config, index entries, working tree and status. */
const state = () => JSON.stringify({
  head: readFileSync(join(repo, ".git", "HEAD"), "utf8"),
  refs: git("for-each-ref", "--format=%(refname) %(objectname) %(symref)"),
  config: readFileSync(join(repo, ".git", "config"), "utf8"),
  index: git("ls-files", "-s"),
  status: git("status", "--porcelain=v2", "--untracked-files=all"),
  files: ["notes.txt", "shared.txt", "ahead.txt", "unique.txt"].map((name) => existsSync(join(repo, name)) ? read(name) : null),
  worktree: run(worktree, "status", "--porcelain=v2") + readFileSync(join(worktree, "notes.txt"), "utf8"),
});

// A port the system just gave as free, not a fixed one: never attach to another app's DevTools (another run, another
// WebView2 app). ponytail: freed before WebView2 binds it, a tiny race; the run then fails with "no DevTools page".
const PORT = await new Promise((resolve, reject) => {
  const server = createServer().once("error", reject).listen(0, "127.0.0.1", () => {
    const { port } = server.address();
    server.close(() => resolve(port));
  });
});
console.log(`DevTools port: ${PORT}`);
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const results = [];
const check = (name, ok, detail = "") => {
  results.push({ name, ok });
  console.log(`${ok ? "PASS" : "FAIL"}  ${name}${detail ? "  -> " + detail : ""}`);
};

let app, ws, send;
async function launch() {
  app = spawn(exe, [], {
    env: { ...env, WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: `--remote-debugging-port=${PORT}`, WEBVIEW2_USER_DATA_FOLDER: webviewData },
    stdio: "ignore",
  });
  const exit = new Promise((r) => app.once("exit", r));
  app.once("error", () => {}); // a spawn failure is reported below as "no DevTools page"
  let url;
  for (let i = 0; i < 100 && !url; i++) {
    try { url = (await (await fetch(`http://127.0.0.1:${PORT}/json`)).json()).find((t) => t.type === "page")?.webSocketDebuggerUrl; } catch {}
    if (!url) await sleep(200);
  }
  if (!url) throw new Error("no DevTools page on port " + PORT);
  ws = new WebSocket(url);
  await new Promise((resolve, reject) => {
    ws.onopen = resolve;
    ws.onerror = () => reject(new Error("DevTools connection failed"));
    exit.then(() => reject(new Error("the app exited before DevTools connected")));
  });
  let nextId = 1;
  const pending = new Map();
  ws.onmessage = (m) => {
    const msg = JSON.parse(m.data);
    if (msg.id && pending.has(msg.id)) { pending.get(msg.id)(msg); pending.delete(msg.id); }
    if (msg.method === "Runtime.exceptionThrown") console.log("PAGE EXCEPTION", msg.params.exceptionDetails.exception?.description);
  };
  send = (method, params = {}) => new Promise((resolve) => {
    const id = nextId++;
    pending.set(id, resolve);
    ws.send(JSON.stringify({ id, method, params }));
  });
  await send("Runtime.enable");
  await waitFor("document.querySelector('.titlebar') !== null");
}
/** WebView2 processes running on this run's profile (it is in their command line); `stop` ends them by force. */
const webviewProcesses = (stop = false) => execFileSync("powershell", ["-NoProfile", "-NonInteractive", "-Command",
  `Get-CimInstance Win32_Process -Filter "Name='msedgewebview2.exe'" | Where-Object { $_.CommandLine -and $_.CommandLine.Contains('${webviewData.replaceAll("'", "''")}') } | ForEach-Object { ${stop ? "Stop-Process -Force -Id $_.ProcessId; " : ""}$_.ProcessId }`],
  { encoding: "utf8" }).split(/\s+/).filter(Boolean);
/** Closes the app whatever stage launch() reached: WM_CLOSE first, then the whole process tree by force; then waits
 * for the WebView2 processes of this run's profile to end, and ends the ones still running after 15 s. */
async function quit() {
  ws?.close();
  if (!app?.pid) return;
  if (app.exitCode === null && app.signalCode === null) {
    const exited = new Promise((r) => app.once("exit", r));
    try { execFileSync("taskkill", ["/PID", String(app.pid)], { stdio: "ignore" }); } catch {}
    if (await Promise.race([exited.then(() => true), sleep(10000)]) !== true) {
      try { execFileSync("taskkill", ["/T", "/F", "/PID", String(app.pid)], { stdio: "ignore" }); } catch { app.kill(); }
      await exited;
    }
  }
  for (const end = Date.now() + 15000; webviewProcesses().length && Date.now() < end; await sleep(500));
  const stopped = webviewProcesses(true);
  if (stopped.length) console.log(`stopped WebView2 processes still running: ${stopped.join(" ")}`);
  if (webviewProcesses().length) console.log("WebView2 processes of this run are still running");
}
const ev = async (expression) => {
  const r = await send("Runtime.evaluate", { expression: `(async()=>{${expression}})()`, awaitPromise: true, returnByValue: true });
  if (r.result.exceptionDetails) throw new Error(JSON.stringify(r.result.exceptionDetails.exception?.description ?? r.result.exceptionDetails));
  return r.result.result.value;
};
async function waitFor(condition, timeout = 15000) {
  for (const end = Date.now() + timeout; Date.now() < end; await sleep(100)) {
    try { if (await ev(`return !!(${condition})`)) return true; } catch {}
  }
  return false;
}
const KEYS = { Enter: [13, "\r"], Escape: [27], Tab: [9], F6: [117] };
const press = async (name, modifiers = 0) => {
  const [vk, text] = KEYS[name];
  await send("Input.dispatchKeyEvent", { type: "keyDown", key: name, code: name, windowsVirtualKeyCode: vk, modifiers, text });
  await send("Input.dispatchKeyEvent", { type: "keyUp", key: name, code: name, windowsVirtualKeyCode: vk, modifiers });
};
const shot = async (name) => {
  await sleep(300);
  const { result } = await send("Page.captureScreenshot", { format: "png" });
  writeFileSync(join(shots, `${name}.png`), Buffer.from(result.data, "base64"));
};
const active = () => ev("const a=document.activeElement; return a ? (a.id || a.getAttribute('aria-label') || a.textContent.trim()) : null");
const text = (selector) => ev(`return document.querySelector(${JSON.stringify(selector)})?.textContent ?? null`);
const activity = () => text(".titlebar [role=status]");
const item = (name) => `[...document.querySelectorAll('.reference-item')].find(b => b.querySelector('.reference-name')?.textContent === ${JSON.stringify(name)})`;
const actionButton = (label) => `[...document.querySelectorAll('.branch-details button')].find(b => b.textContent.trim() === ${JSON.stringify(label + "…")})`;
const dialogReady = "document.querySelector('.branch-dialog[open]') && !document.querySelector('#branch-body [role=status]')";
const confirmButton = "document.querySelector('.branch-dialog button[type=submit]')";
const dialogError = () => text(".branch-dialog [role=alert]");
const badges = (name) => ev(`return [...${item(name)}.querySelectorAll('.branch-badge')].map(b => b.textContent).join(',')`);
async function select(name) {
  await ev(`const b=${item(name)}; if (b.getAttribute('aria-pressed') !== 'true') b.click()`);
  return waitFor(`${item(name)}?.getAttribute('aria-pressed') === 'true' && document.querySelector('.branch-details')`);
}
async function openAction(name, label) {
  await select(name);
  await ev(`${actionButton(label)}.click()`);
  return waitFor(dialogReady);
}
/** Real typing: the field's text selected, then replaced by inserted text. */
async function typeName(value) {
  await ev("const i=document.getElementById('branch-name'); i.focus(); i.select()");
  await send("Input.insertText", { text: value });
}
const closed = () => waitFor("!document.querySelector('dialog[open]')");
async function openRecent(path) {
  await ev(`localStorage.setItem('gitmiro.recentRepositories', JSON.stringify([${JSON.stringify(path)}]))`);
  await send("Page.reload");
  await waitFor("document.querySelector('.recent-repository')");
  await ev("document.querySelector('.recent-repository').click()");
  return waitFor("document.querySelector('.branch-head p') && !document.querySelector('.branch-head p').textContent.startsWith('Reading')");
}

try {
  await launch();
  check("repository opens and the HEAD of the branch list is shown", await openRecent(repo));
  const mainId = id("main");
  check("HEAD attached: branch and commit", (await text(".branch-head p")) === `On main at ${mainId.slice(0, 7)}`, await text(".branch-head p"));
  check("main: current, 1 ahead 0 behind", (await badges("main")) === "current,↑1 ↓0", await badges("main"));
  check("gone upstream marked gone", (await badges("gone")) === "gone", await badges("gone"));
  check("unmappable upstream settings marked", (await badges("unmapped")) === "unmapped");
  check("branch of the linked worktree marked", (await badges("wtbranch")) === "worktree");
  check("origin/HEAD shows its symbolic target", (await badges("origin/HEAD")) === "→ origin/main");
  check("no upstream: no in-sync mark", (await badges("topic")) === "");
  await shot("1-branch-list");

  // Selecting a reference filters the history; it never changes the repository.
  let before = state();
  check("click on topic selects it and shows its details", await select("topic"));
  check("details: commit and no upstream", (await text(".branch-details")).includes("No upstream."));
  check("selection changed nothing", state() === before);
  await select("gone");
  check("gone details: no longer exists, ahead/behind unknown", (await text(".branch-details")).includes("Tracks origin/gone-later, which no longer exists: ahead/behind unknown."));
  await select("unmapped");
  check("unmapped details show the raw settings", (await text(".branch-details")).includes("branch.unmapped.remote = nowhere, branch.unmapped.merge = refs/heads/unmapped"));
  await select("wtbranch");
  check("worktree branch: Switch, Rename and Delete disabled with the reason",
    await ev(`return ['Switch to','Rename','Delete'].every(l => { const b=${actionButton("X").replace('"X…"', "l + '…'")}; return b.disabled && b.title.includes('another worktree'); })`));
  await select("origin/HEAD");
  check("origin/HEAD: no action at all", await ev("return document.querySelectorAll('.branch-details button').length === 0")
    && (await text(".branch-details")).includes("Points to refs/remotes/origin/main"));
  check("selections changed nothing", state() === before);
  await shot("2-details-symbolic");

  // Checkout by keyboard: Cancel first, Escape cancels with focus restored, Tab + Enter confirms.
  await select("topic");
  await ev(`${actionButton("Switch to")}.focus()`);
  await press("Enter");
  check("Enter opens the confirmation on Cancel", await waitFor(dialogReady) && (await active()) === "branch-cancel");
  check("dialog explains the switch and the carried changes", (await text("#branch-title")) === "Switch to topic?"
    && (await text("#branch-body")).includes("do not collide are carried"));
  check("dialog is labelled and described", await ev("const d=document.querySelector('dialog[open]'); return d.getAttribute('aria-labelledby')==='branch-title' && d.getAttribute('aria-describedby')==='branch-body'"));
  check("opening the dialog changed nothing", state() === before);
  await shot("3-checkout-confirm");
  await press("Escape");
  check("Escape cancels, focus back on Switch to, nothing changed", await closed() && (await active()) === "Switch to…" && state() === before);
  await press("Enter");
  await waitFor(dialogReady);
  await press("Tab");
  check("Tab reaches Switch branch", (await active()) === "Switch branch");
  await press("Enter");
  check("switched to topic", await waitFor("document.querySelector('.titlebar [role=status]').textContent === 'Switched to topic'") && head() === "topic");
  check("unstaged change carried", read("notes.txt") === "notes\nlocal edit, not staged\n");
  check("page reloaded: label, HEAD line, current badge", await waitFor(`document.querySelector('.branch-label').textContent === 'topic' && document.querySelector('.branch-head p').textContent.startsWith('On topic') && ${item("topic")}.textContent.includes('current')`));
  check("focus returns to the selected branch (its Switch to is now disabled)", await waitFor(`document.activeElement === ${item("topic")}`), await active());

  // Conflicting switch: Git refuses, nothing changes, the dialog shows it with Reload.
  write("shared.txt", "my own shared edit\n");
  before = state();
  check("conflict confirmation opens", await openAction("conflict", "Switch to"));
  await ev(`${confirmButton}.click()`);
  check("conflicting switch refused in the dialog", await waitFor("document.querySelector('.branch-dialog [role=alert]')"), await dialogError());
  check("refusal: HEAD, refs, index and files unchanged", head() === "topic" && state() === before);
  check("focus on Reload after the refusal", await waitFor("document.activeElement?.id === 'branch-reload'"));
  await shot("4-conflict-refused");
  await press("Escape");
  await closed();
  git("checkout", "--", "shared.txt");

  // Stale confirmation: a file changes after the dialog opened; refused, then Reload and a new confirmation.
  check("switch to main opens", await openAction("main", "Switch to"));
  write("notes.txt", "notes\nlocal edit, not staged\nedited after the dialog opened\n");
  before = state();
  await ev(`${confirmButton}.click()`);
  check("stale confirmation refused", await waitFor("document.querySelector('.branch-dialog [role=alert]')?.textContent.includes('changed since the branches were shown')"), await dialogError());
  check("stale refusal changed nothing", head() === "topic" && state() === before);
  check("no automatic retry: confirm disabled until Reload", await ev(`return ${confirmButton}.disabled`));
  await ev("document.getElementById('branch-reload').click()");
  check("Reload reads the branches again", await waitFor(`${dialogReady} && !${confirmButton}.disabled`));
  await ev(`${confirmButton}.click()`);
  check("new confirmation switches to main with the latest bytes carried", await closed() && head() === "main"
    && read("notes.txt").endsWith("edited after the dialog opened\n"));

  // Busy and partial failure: a slow post-checkout hook that fails after HEAD moved.
  const hook = join(repo, ".git", "hooks", "post-checkout");
  writeFileSync(hook, "#!/bin/sh\nsleep 3\necho hook failed >&2\nexit 1\n");
  check("switch to topic opens", await openAction("topic", "Switch to"));
  await ev(`${confirmButton}.click()`);
  check("busy: progress shown in the dialog", await waitFor("document.querySelector('.branch-dialog .clone-progress').textContent === 'Switching to topic…'"));
  check("busy: Cancel and confirm disabled", await ev(`return document.getElementById('branch-cancel').disabled && ${confirmButton}.disabled`));
  await press("Escape");
  check("busy: Escape does not close the dialog", await ev("return !!document.querySelector('.branch-dialog[open]')"));
  check("busy: second confirm click ignored", await ev(`${confirmButton}.click(); return true`));
  await shot("5-busy");
  check("partial failure reported in the dialog", await waitFor("document.querySelector('.branch-dialog [role=alert]')", 20000), await dialogError());
  check("message says the switch happened", (await dialogError()).includes("Switched to 'topic'"), await dialogError());
  check("HEAD did move to topic", head() === "topic");
  check("page reloaded after the error: label and current badge on topic", await waitFor(`document.querySelector('.branch-label').textContent === 'topic' && ${item("topic")}.textContent.includes('current')`));
  rmSync(hook);
  await ev("document.getElementById('branch-reload').click()");
  check("Reload after the partial switch: topic is now current, nothing to confirm",
    await waitFor("document.querySelector('.branch-dialog [role=alert]')?.textContent.includes('already the current branch')"));
  await ev("document.getElementById('branch-cancel').click()");
  await closed();

  // Create from HEAD; a double click on confirm sends one action. Amend, ticked on the old HEAD, does not carry over.
  await ev("document.querySelector('.amend-option input').click()");
  check("amend ticked before the branch action", await waitFor("document.querySelector('.amend-option input').checked"));
  await ev("document.querySelector('.branch-head button').click()");
  check("New branch opens from HEAD", await waitFor(dialogReady) && (await text("#branch-body")).includes(`starts at HEAD (topic) at ${id("topic").slice(0, 7)}`) && (await text("#branch-body")).includes("becomes the current branch"));
  await typeName("created");
  await ev(`const b=${confirmButton}; b.click(); b.click();`);
  check("created and switched, once", await waitFor("document.querySelector('.titlebar [role=status]').textContent === 'Created created and switched to it'") && head() === "created");
  check("no error from the second click", await closed() && (await ev("return document.querySelectorAll('[role=alert]').length")) === 0);
  check("amend unticked after the branch action", await waitFor("!document.querySelector('.amend-option input').checked"));

  // Track by double click on the remote branch.
  await ev(`${item("origin/feature/x")}.dispatchEvent(new MouseEvent('dblclick', { bubbles: true }))`);
  check("double click opens the create-from-remote confirmation", await waitFor(dialogReady) && (await text("#branch-title")) === "Create a local branch from origin/feature/x");
  check("local name proposed", (await ev("return document.getElementById('branch-name').value")) === "feature/x");
  await ev("document.getElementById('branch-name').focus()");
  await press("Enter"); // Enter in the name field confirms
  check("feature/x created, current, tracking origin/feature/x", await closed() && await waitFor("document.querySelector('.branch-label').textContent === 'feature/x'")
    && head() === "feature/x" && git("rev-parse", "--abbrev-ref", "feature/x@{upstream}").trim() === "origin/feature/x");

  // Rename: old name shown, the selection follows the new name.
  check("rename opens on created", await openAction("created", "Rename") && (await ev("return document.getElementById('branch-name').value")) === "created");
  await typeName("renamed");
  await press("Enter");
  check("renamed", await closed() && exists("refs/heads/renamed") && !exists("refs/heads/created"));
  check("selection follows the new name", await waitFor(`${item("renamed")}?.getAttribute('aria-pressed') === 'true'`));

  // Safe delete: merged deleted; unique refused with nothing changed.
  const mergedId = id("merged");
  check("delete merged opens", await openAction("merged", "Delete"));
  const deleteBody = await text("#branch-body");
  check("delete dialog: name, commit, upstream, local only, safety rules", deleteBody.includes(`Branch merged at ${mergedId.slice(0, 7)}`)
    && deleteBody.includes("Upstream: none") && deleteBody.includes("no remote branch is changed") && deleteBody.includes("no forced delete"), deleteBody);
  await shot("6-delete-confirm");
  await ev(`${confirmButton}.click()`);
  check("merged deleted", await closed() && !exists("refs/heads/merged") && (await activity()) === "Deleted merged");
  before = state();
  check("delete unique opens", await openAction("unique", "Delete"));
  await ev(`${confirmButton}.click()`);
  check("unique refused: its commit would be lost", await waitFor("document.querySelector('.branch-dialog [role=alert]')"), await dialogError());
  check("refused delete changed nothing", state() === before && exists("refs/heads/unique"));
  await ev("document.getElementById('branch-cancel').click()");
  await closed();

  // A branch gone before the dialog opens, and one moved after it opened.
  await select("topic");
  git("branch", "-q", "-D", "topic");
  await ev(`${actionButton("Delete")}.click()`);
  check("branch deleted outside: the dialog says it no longer exists, nothing to confirm",
    await waitFor("document.querySelector('.branch-dialog [role=alert]')?.textContent === 'topic no longer exists. Nothing was changed.'") && await ev(`return ${confirmButton}.disabled`));
  await press("Escape");
  await closed();
  check("rename unique opens", await openAction("unique", "Rename"));
  git("update-ref", "refs/heads/unique", id("main"));
  before = state();
  await typeName("unique-2");
  await ev(`${confirmButton}.click()`);
  check("branch moved after the dialog opened: refused", await waitFor("document.querySelector('.branch-dialog [role=alert]')"), await dialogError());
  check("moved refusal changed nothing", state() === before && exists("refs/heads/unique") && !exists("refs/heads/unique-2"));
  await press("Escape");
  await closed();

  // Upstream: set, remove; origin/HEAD and the branch itself are never offered.
  check("set upstream opens on renamed", await openAction("renamed", "Set upstream"));
  const options = await ev("return [...document.querySelectorAll('#branch-upstream option')].map(o => o.textContent)");
  check("targets exclude origin/HEAD and itself", !options.includes("origin/HEAD") && !options.includes("renamed") && options.includes("origin/main"), options.join(","));
  await ev("const s=document.getElementById('branch-upstream'); s.value='refs/remotes/origin/main'; s.dispatchEvent(new Event('change', { bubbles: true }))");
  await ev(`${confirmButton}.click()`);
  check("upstream set", await closed() && configOf("renamed") === "branch.renamed.remote origin\nbranch.renamed.merge refs/heads/main", configOf("renamed"));
  check("remove upstream opens", await openAction("renamed", "Remove upstream") && (await text("#branch-body")).includes("origin/main"));
  await ev(`${confirmButton}.click()`);
  check("upstream removed", await closed() && configOf("renamed") === "");
  check("remove unmappable settings opens with the raw settings", await openAction("unmapped", "Remove upstream") && (await text("#branch-body")).includes("branch.unmapped.remote = nowhere"));
  await ev(`${confirmButton}.click()`);
  check("unmappable settings removed", await closed() && configOf("unmapped") === "");

  // Keyboard: F6 still moves between the panes.
  await select("renamed");
  await ev(`${item("renamed")}.focus()`);
  await press("F6");
  const afterF6 = await ev("return document.activeElement.closest('.history-panel, .status-column, .reference-sidebar')?.className");
  await press("F6", 8);
  check("F6 leaves the sidebar and Shift+F6 returns to the selected branch", afterF6 !== "reference-sidebar" && (await active()).startsWith("renamed"), `${afterF6} / ${await active()}`);
  check("linked worktree untouched", run(worktree, "symbolic-ref", "--short", "HEAD").trim() === "wtbranch" && readFileSync(join(worktree, "notes.txt"), "utf8") === "notes\n");

  // Detached and unborn HEAD, each opened from the recent list (a new repository replaces the branch list).
  git("checkout", "-q", "--detach", "main");
  check("reopened detached repository", await openRecent(repo));
  check("HEAD detached shows the commit", (await text(".branch-head p")) === `Detached HEAD at ${id("HEAD").slice(0, 7)}`);
  check("no branch marked current", await ev("return ![...document.querySelectorAll('.branch-badge')].some(b => b.textContent === 'current')"));
  check("unborn repository opens", await openRecent(empty));
  check("HEAD unborn shows the name, no commit", (await text(".branch-head p")) === "On main, no commit yet");
  check("New branch disabled with its reason", await ev("const b=document.querySelector('.branch-head button'); return b.disabled && b.title.includes('no commit yet')"));
  check("the other repository's branches are gone", await ev("return document.querySelectorAll('.branch-badge').length === 0"));
  await shot("7-unborn");
} catch (error) {
  check("driver ran to the end", false, String(error?.stack ?? error));
} finally {
  await quit();
}
const failed = results.filter((result) => !result.ok);
console.log(`\n${results.length - failed.length}/${results.length} passed`);
if (failed.length) console.log(`kept for inspection: ${work}`);
else {
  try { cleanup(); } catch (error) { console.log(`could not remove ${work}: ${error.message}`); }
}
process.exit(failed.length ? 1 : 0);
