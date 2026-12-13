// GM-94 real-app driver: the Remotes section, its dialogs and the fetch panel on the release GitMiro exe (WebView2),
// driven over the DevTools protocol. Targeted checks only (the Story E2E is GM-95). Every remote is a local bare
// repository, a closed port or an HTTP server on 127.0.0.1 that never answers: no Internet, no credential helper
// (empty global config, no system config). The repositories and the WebView2 profile live in a new temporary
// directory (docs/gm89/e2e-workdir.mjs), removed only after a fully passing run; screenshots are only written to.
// usage: node docs/gm94/e2e-remotes.mjs <exe> <shotsDir>
import { spawn, execFileSync } from "node:child_process";
import { existsSync, mkdirSync, readFileSync, statSync, writeFileSync } from "node:fs";
import { createServer } from "node:net";
import { join } from "node:path";
import { createWorkDir } from "../gm89/e2e-workdir.mjs";

const args = process.argv.slice(2);
if (args.length !== 2 || !existsSync(args[0]) || !statSync(args[0]).isFile()) {
  console.error("usage: node docs/gm94/e2e-remotes.mjs <exe> <shotsDir>  (the working directory is created in the temp folder)");
  process.exit(2);
}
const [exe, shots] = args;
mkdirSync(shots, { recursive: true });
const { work, gitConfig, webviewData, cleanup } = createWorkDir();
console.log(`work directory: ${work}`);
const env = { ...process.env, GIT_CONFIG_GLOBAL: gitConfig, GIT_CONFIG_NOSYSTEM: "1", GIT_TERMINAL_PROMPT: "0" };
delete env.GIT_ASKPASS;

const freePort = () => new Promise((resolve, reject) => {
  const server = createServer().once("error", reject).listen(0, "127.0.0.1", () => {
    const { port } = server.address();
    server.close(() => resolve(port));
  });
});
// An HTTP "server" that accepts and never answers: a fetch from it runs until cancelled.
const silent = createServer((socket) => socket.on("error", () => {})).listen(0, "127.0.0.1");
await new Promise((resolve) => silent.once("listening", resolve));
const silentPort = silent.address().port;
const closedPort = await freePort();

// Fixture: seed -> origin.git (main, feature, gone-later) and backup.git (main). The repository fetched both once;
// bk tracks backup/main; multi has two URLs; secret has a password, a query and a fragment in its URL.
const SECRET = "s3cr3t";
const run = (cwd, ...args) => execFileSync("git", ["-C", cwd, ...args], { encoding: "utf8", env, stdio: ["pipe", "pipe", "pipe"] });
const seed = join(work, "seed");
const origin = join(work, "origin.git");
const backup = join(work, "backup.git");
const repo = join(work, "remotes-repo");
mkdirSync(seed);
run(seed, "init", "-q", "-b", "main");
for (const dir of [seed]) for (const [key, value] of [["user.name", "GM-94 E2E"], ["user.email", "gm94@example.invalid"], ["commit.gpgsign", "false"]]) run(dir, "config", key, value);
writeFileSync(join(seed, "a.txt"), "a\n");
run(seed, "add", ".");
run(seed, "commit", "-q", "-m", "Base");
run(seed, "branch", "feature");
run(seed, "branch", "gone-later");
run(work, "clone", "-q", "--bare", seed, origin);
run(work, "clone", "-q", "--bare", seed, backup);
mkdirSync(repo);
const git = (...args) => run(repo, ...args);
git("init", "-q", "-b", "main");
for (const [key, value] of [["core.autocrlf", "false"], ["commit.gpgsign", "false"], ["user.name", "GM-94 E2E"], ["user.email", "gm94@example.invalid"]]) git("config", key, value);
git("remote", "add", "origin", origin);
git("fetch", "-q", "origin");
git("reset", "-q", "--hard", "origin/main");
git("branch", "-q", "-u", "origin/main", "main");
git("remote", "add", "backup", backup);
git("fetch", "-q", "backup");
git("branch", "-q", "--track", "bk", "backup/main");
git("config", "remote.multi.url", backup);
git("config", "--add", "remote.multi.url", origin);
git("config", "remote.multi.fetch", "+refs/heads/*:refs/remotes/multi/*");
const secretUrl = `https://user:${SECRET}@127.0.0.1:${closedPort}/x.git?token=${SECRET}#${SECRET}`;
git("remote", "add", "secret", secretUrl);
git("tag", "v1");
writeFileSync(join(repo, "a.txt"), "a\nlocal edit\n");
// Upstream moves on: main gets a commit, gone-later is deleted.
run(seed, "commit", "-q", "--allow-empty", "-m", "Upstream work");
run(seed, "push", "-q", origin, "main");
run(origin, "update-ref", "-d", "refs/heads/gone-later");

const id = (ref, dir = repo) => run(dir, "rev-parse", "--verify", "-q", ref).trim();
const exists = (ref) => { try { id(ref); return true; } catch { return false; } };
const config = () => readFileSync(join(repo, ".git", "config"), "utf8");
const remoteRefs = (name) => git("for-each-ref", "--format=%(refname) %(objectname)", `refs/remotes/${name}/`);
/** What a fetch or a remote action must never change: HEAD, local branches, tags, index, working tree, status. */
const local = () => JSON.stringify({
  head: readFileSync(join(repo, ".git", "HEAD"), "utf8"),
  refs: git("for-each-ref", "--format=%(refname) %(objectname)", "refs/heads", "refs/tags"),
  index: git("ls-files", "-s"),
  status: git("status", "--porcelain=v2", "--untracked-files=all"),
  file: readFileSync(join(repo, "a.txt"), "utf8"),
});

const PORT = await freePort();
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
  app.once("error", () => {});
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
const webviewProcesses = (stop = false) => execFileSync("powershell", ["-NoProfile", "-NonInteractive", "-Command",
  `Get-CimInstance Win32_Process -Filter "Name='msedgewebview2.exe'" | Where-Object { $_.CommandLine -and $_.CommandLine.Contains('${webviewData.replaceAll("'", "''")}') } | ForEach-Object { ${stop ? "Stop-Process -Force -Id $_.ProcessId; " : ""}$_.ProcessId }`],
  { encoding: "utf8" }).split(/\s+/).filter(Boolean);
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
const KEYS = { Enter: [13, "\r"], Escape: [27], Tab: [9], " ": [32, " "] };
const press = async (name, modifiers = 0) => {
  const [vk, text] = KEYS[name];
  await send("Input.dispatchKeyEvent", { type: "keyDown", key: name, code: name === " " ? "Space" : name, windowsVirtualKeyCode: vk, modifiers, text });
  await send("Input.dispatchKeyEvent", { type: "keyUp", key: name, code: name === " " ? "Space" : name, windowsVirtualKeyCode: vk, modifiers });
};
const shot = async (name) => {
  await sleep(300);
  const { result } = await send("Page.captureScreenshot", { format: "png" });
  writeFileSync(join(shots, `${name}.png`), Buffer.from(result.data, "base64"));
};
const active = () => ev("const a=document.activeElement; return a ? (a.id || a.getAttribute('aria-label') || a.textContent.trim()) : null");
const text = (selector) => ev(`return document.querySelector(${JSON.stringify(selector)})?.textContent ?? null`);
const activity = () => text(".titlebar [role=status]");
const remoteItem = (name) => `[...document.querySelectorAll('.remotes-group button[aria-expanded]')].find(b => b.querySelector('.remote-name')?.textContent === ${JSON.stringify(name)})`;
const button = (scope, label) => `[...document.querySelectorAll(${JSON.stringify(scope + " button")})].find(b => b.textContent.trim() === ${JSON.stringify(label)})`;
const remoteDialogReady = "document.querySelector('dialog[open][aria-labelledby=remote-title]') && !document.querySelector('#remote-body [role=status]')";
const fetchDialogReady = "document.querySelector('dialog[open][aria-labelledby=fetch-title]') && !document.querySelector('#fetch-body [role=status]')";
const submit = "document.querySelector('dialog[open] button[type=submit]')";
const dialogError = () => text("dialog[open] [role=alert]");
const closed = () => waitFor("!document.querySelector('dialog[open]')");
const fetchDone = (timeout = 30000) => waitFor("document.getElementById('fetch-summary') || document.querySelector('.fetch-panel [role=alert]')", timeout);
async function selectRemote(name) {
  await ev(`const b=${remoteItem(name)}; if (b.getAttribute('aria-expanded') !== 'true') b.click()`);
  return waitFor(`${remoteItem(name)}?.getAttribute('aria-expanded') === 'true' && document.querySelector('.remote-details')`);
}
async function type(id, value) {
  await ev(`const i=document.getElementById(${JSON.stringify(id)}); i.focus(); i.select()`);
  await send("Input.insertText", { text: value });
}
async function openRecent(path) {
  await ev(`localStorage.setItem('gitmiro.recentRepositories', JSON.stringify([${JSON.stringify(path)}]))`);
  await send("Page.reload");
  await waitFor("document.querySelector('.recent-repository')");
  await ev("document.querySelector('.recent-repository').click()");
  return waitFor("document.querySelector('.remotes-group button[aria-expanded]')");
}
/** Shows the page in a preset theme through the theme dialog's preview, then puts the saved one back (nothing saved). */
async function themedShot(mode, name) {
  await ev(`${button(".titlebar", "Theme")}.click()`);
  await waitFor("document.getElementById('theme-mode')");
  await ev(`const s=document.getElementById('theme-mode'); s.value=${JSON.stringify(mode)}; s.dispatchEvent(new Event('change', { bubbles: true }))`);
  await waitFor(`document.documentElement.dataset.theme === ${JSON.stringify(mode)}`);
  await ev("document.querySelector('dialog[open]').style.display = 'none'");
  await shot(name);
  await ev("document.querySelector('dialog[open]').style.display = ''");
  await press("Escape");
  await closed();
}

try {
  await launch();
  check("repository opens with its remotes", await openRecent(repo));
  const names = await ev("return [...document.querySelectorAll('.remotes-group .remote-name')].map(n => n.textContent)");
  check("remotes listed in config order", names.join(",") === "origin,backup,multi,secret", names.join(","));
  const nested = await ev(`return [...${remoteItem("origin")}.parentElement.querySelectorAll('.remote-branches .reference-name')].map(n => n.textContent).sort().join(',')`);
  check("remote-tracking branches nested under their remote", nested === "origin/HEAD,origin/feature,origin/gone-later,origin/main", nested);
  check("no secret anywhere in the page", !(await ev("return document.documentElement.outerHTML")).includes(SECRET));
  check("main before fetch: up to date (no mark)", !(await ev("return [...document.querySelectorAll('.reference-item')].find(b => b.querySelector('.reference-name')?.textContent === 'main').textContent")).includes("↓"));

  // Details: masked URL, several URLs, edit refused with its reason.
  check("secret details open", await selectRemote("secret"));
  const secretDetails = await text(".remote-details");
  check("secret URL masked: user-info and query", secretDetails.includes("https://***@127.0.0.1") && secretDetails.includes("?***") && !secretDetails.includes(SECRET), secretDetails);
  check("multi details: two URLs, edit refused with the reason", await selectRemote("multi")
    && (await ev("return document.querySelectorAll('.remote-details p code').length")) >= 2
    && await ev(`const b=${button(".remote-details", "Edit…")}; return b.disabled && b.title.includes('several URLs')`));
  check("multi badge says 2 URLs", (await ev(`return ${remoteItem("multi")}.textContent`)).includes("2 URLs"));
  await shot("1-remotes-dark");

  // Add: Escape cancels with the focus back; a duplicate name is refused by Rust; a valid add fetches nothing.
  let before = config();
  await ev("document.getElementById('remote-add').focus()");
  await press("Enter");
  check("Add opens on Cancel", await waitFor(remoteDialogReady) && (await active()) === "remote-cancel");
  await press("Escape");
  check("Escape cancels, focus back on Add remote, nothing changed", await closed() && (await active()) === "remote-add" && config() === before);
  await press("Enter");
  await waitFor(remoteDialogReady);
  await type("remote-name", "origin");
  await type("remote-url", backup);
  await ev(`${submit}.click()`);
  check("duplicate name refused in the dialog", await waitFor("document.querySelector('dialog[open] [role=alert]')") && (await dialogError()).includes("already exists"), await dialogError());
  check("refused add changed nothing", config() === before);
  check("no automatic retry: confirm disabled until Reload", await ev(`return ${submit}.disabled`));
  await ev("document.getElementById('remote-reload').click()");
  await waitFor(`${remoteDialogReady} && !document.querySelector('dialog[open] [role=alert]')`);
  await type("remote-name", "extra");
  await type("remote-url", backup);
  await shot("2-add-dialog");
  await ev(`${submit}.click()`);
  check("extra added", await closed() && git("config", "remote.extra.url").trim() === backup && (await activity()) === "Added the remote extra");
  check("add wrote no push URL and fetched nothing", !config().includes("pushurl") && remoteRefs("extra") === "");
  check("new remote listed and selected", await waitFor(`${remoteItem("extra")}?.getAttribute('aria-expanded') === 'true'`));

  // Edit a masked URL: the untouched field keeps the stored secret; only the push URL changes.
  check("edit secret opens", await selectRemote("secret") && await ev(`${button(".remote-details", "Edit…")}.click(); return true`) && await waitFor(remoteDialogReady));
  const shownUrl = await ev("return document.getElementById('remote-url').value");
  check("edit shows the masked URL, never the secret", shownUrl.includes("***") && !shownUrl.includes(SECRET), shownUrl);
  await type("remote-push-url", "ssh://git@127.0.0.1/x.git");
  await ev(`${submit}.click()`);
  check("edit saved: URL kept byte for byte, push URL set", await closed() && git("config", "remote.secret.url").trim() === secretUrl
    && git("config", "remote.secret.pushurl").trim() === "ssh://git@127.0.0.1/x.git");
  check("still no secret in the page", !(await ev("return document.documentElement.outerHTML")).includes(SECRET));
  await selectRemote("secret");
  await ev(`${button(".remote-details", "Edit…")}.click()`);
  await waitFor(remoteDialogReady);
  await type("remote-url", "https://***@127.0.0.1/other.git");
  before = config();
  await ev(`${submit}.click()`);
  check("a masked value typed as a URL is refused", await waitFor("document.querySelector('dialog[open] [role=alert]')") && (await dialogError()).includes("masked"), await dialogError());
  check("refused edit changed nothing", config() === before);
  await press("Escape");
  await closed();

  // Stale: the config changes after the dialog opened.
  await selectRemote("extra");
  await ev(`${button(".remote-details", "Edit…")}.click()`);
  await waitFor(remoteDialogReady);
  git("config", "remote.extra.url", origin);
  before = config();
  await type("remote-url", seed);
  await ev(`${submit}.click()`);
  check("stale edit refused", await waitFor("document.querySelector('dialog[open] [role=alert]')?.textContent.includes('changed since they were shown')"), await dialogError());
  check("stale refusal changed nothing", config() === before);
  await ev("document.getElementById('remote-reload').click()");
  check("Reload reads again: the field shows the new URL", await waitFor(`${remoteDialogReady} && document.getElementById('remote-url').value === ${JSON.stringify(origin)}`));
  await press("Escape");
  await closed();

  // Remove backup: the dialog lists the refs and settings; bk stays, its upstream settings go.
  const backupMain = id("refs/remotes/backup/main");
  check("remove backup opens", await selectRemote("backup") && await ev(`${button(".remote-details", "Remove…")}.click(); return true`) && await waitFor(remoteDialogReady));
  const removeBody = await text("#remote-body");
  check("remove lists the ref with its id, the settings, and keeps local branches",
    removeBody.includes(`refs/remotes/backup/main (${backupMain.slice(0, 7)})`) && removeBody.includes("branch.bk.remote = backup")
    && removeBody.includes("branch.bk.merge = refs/heads/main") && removeBody.includes("No local branch is deleted"), removeBody);
  check("remove dialog: Cancel focused", (await active()) === "remote-cancel");
  await shot("3-remove-dialog");
  before = local();
  await ev(`${submit}.click()`);
  check("backup removed", await closed() && !config().includes('[remote "backup"]') && remoteRefs("backup") === "");
  check("bk kept, its upstream settings gone", exists("refs/heads/bk") && !config().includes("[branch \"bk\"]"));
  check("remove summary announced with the deleted ref", (await activity()).includes("refs/remotes/backup/main"), await activity());
  check("remove left HEAD, branches, tags, index and files alone", local() === before);
  check("backup branches gone from the sidebar", await waitFor("![...document.querySelectorAll('.reference-name')].some(n => n.textContent.startsWith('backup/'))"));

  // Fetch origin: prune off by default; refs updated, gone-later kept; main now behind.
  before = local();
  const oldMain = id("refs/remotes/origin/main");
  check("fetch origin opens with Prune unticked", await selectRemote("origin") && await ev(`${button(".remote-details", "Fetch…")}.click(); return true`)
    && await waitFor(fetchDialogReady) && !(await ev("return document.getElementById('fetch-prune').checked")));
  check("fetch dialog: Cancel focused", (await active()) === "fetch-dialog-cancel");
  await ev(`${submit}.click()`);
  check("fetch origin done", await closed() && await fetchDone(), await text(".fetch-panel"));
  check("fetch result: origin/main moved, nothing pruned", (await text(".fetch-panel")).includes(`origin/main: ${oldMain.slice(0, 7)} → ${id("refs/remotes/origin/main").slice(0, 7)}`)
    && exists("refs/remotes/origin/gone-later"), await text(".fetch-panel"));
  check("summary announced", (await activity()) === "Fetched origin.", await activity());
  check("fetch changed no local branch, tag, index or file", local() === before);
  check("main now shows 1 behind after the refresh", await waitFor("[...document.querySelectorAll('.reference-item')].find(b => b.querySelector('.reference-name')?.textContent === 'main')?.textContent.includes('↓1')"));
  await shot("4-fetch-result-dark");

  // Fetch all with prune: prune is off again, then ticked; a partial success with a failing remote, retry offered.
  await ev(`${button(".remotes-group > .branch-actions", "Fetch all…")}.click()`);
  check("fetch all opens with Prune unticked again (never remembered)", await waitFor(fetchDialogReady) && !(await ev("return document.getElementById('fetch-prune').checked")));
  const fetchBody = await text("#fetch-body");
  check("fetch all lists every remote", ["origin", "multi", "secret", "extra"].every((name) => fetchBody.includes(name)), fetchBody);
  await ev("document.getElementById('fetch-prune').focus()");
  await press(" ");
  check("Prune ticked: its effect is explained, the button says so", await waitFor("document.getElementById('fetch-prune').checked")
    && (await text("dialog[open]")).includes("Local branches and tags are never deleted") && (await ev(`return ${submit}.textContent`)) === "Fetch and prune");
  await shot("5-fetch-all-prune");
  before = local();
  await ev(`${submit}.click()`);
  check("fetch all done", await closed() && await fetchDone(60000), await text(".fetch-panel"));
  const panel = await text(".fetch-panel");
  check("partial success summary", panel.includes("Fetched 3 of 4 remotes with prune; the others failed or were refused."), panel);
  check("origin pruned gone-later, reported with its old id", panel.includes("origin/gone-later: deleted") && !exists("refs/remotes/origin/gone-later"));
  check("secret failed without showing its secret", panel.includes("secret failed") && !panel.includes(SECRET) && !(await ev("return document.documentElement.outerHTML")).includes(SECRET));
  check("multi (two URLs) fetched from its first URL", panel.includes("multi fetched") && exists("refs/remotes/multi/main"));
  check("retry offered for the remotes that did not fetch", await ev(`return !!${button(".fetch-panel", "Fetch all again…")} && !!${button(".fetch-panel", "Fetch secret again…")}`));
  check("fetch all changed no local branch, tag, index or file", local() === before && exists("refs/tags/v1"));
  await ev(`${button(".fetch-panel", "Fetch secret again…")}.click()`);
  check("retry opens a new confirmation for secret, prune unticked", await waitFor(fetchDialogReady) && (await text("#fetch-title")) === "Fetch secret"
    && !(await ev("return document.getElementById('fetch-prune').checked")));
  await press("Escape");
  await closed();

  // Cancel: a remote that never answers; progress per remote, no percentage; Open another blocked meanwhile.
  git("remote", "add", "slow", `http://127.0.0.1:${silentPort}/x.git`);
  await ev(`${button(".remotes-group > .branch-actions", "Reload")}.click()`);
  check("slow listed after Reload", await waitFor(remoteItem("slow")));
  before = local();
  await selectRemote("slow");
  await ev(`${button(".remote-details", "Fetch…")}.click()`);
  await waitFor(fetchDialogReady);
  await ev(`${submit}.click()`);
  check("progress: remote and 1 of 1, indeterminate", await waitFor("document.querySelector('.fetch-panel [role=status]')?.textContent === 'Fetching slow (1 of 1)…'")
    && await ev("const p=document.querySelector('.fetch-panel progress'); return !!p && !p.hasAttribute('value')"));
  check("progress panel busy, no percentage", await ev("return document.querySelector('.fetch-panel').getAttribute('aria-busy') === 'true' && !document.querySelector('.fetch-panel').textContent.includes('%')"));
  check("focus on Cancel fetch", await waitFor("document.activeElement?.id === 'fetch-cancel'"));
  check("Open another, Add remote and remote actions blocked during the fetch", await ev(`return ${button(".repository-toolbar", "Open another")}.disabled
    && document.getElementById('remote-add').disabled && ${button(".remote-details", "Edit…")}.disabled`));
  check("staging and the commit box stay available", await ev("return !document.getElementById('commit-message').disabled"));
  await shot("6-fetch-running");
  await press("Enter");
  check("cancel requested: shown until Rust confirms", await waitFor("document.querySelector('.fetch-panel')?.textContent.includes('Cancel') && (document.getElementById('fetch-summary') || document.getElementById('fetch-cancel')?.getAttribute('aria-disabled') === 'true')"));
  check("cancelled", await fetchDone() && (await text(".fetch-panel")).includes("Fetch cancelled") && (await text(".fetch-panel")).includes("slow cancelled while running"), await text(".fetch-panel"));
  check("cancel changed no local state", local() === before && remoteRefs("slow") === "");
  check("focus moves to the result after a keyboard cancel", (await active()) === "fetch-summary", await active());
  check("Open another available again", await ev(`return !${button(".repository-toolbar", "Open another")}.disabled`));

  // Themes: the same sidebar in the light and dark presets (preview only, nothing saved).
  await selectRemote("secret");
  await themedShot("light", "7-light");
  await themedShot("dark", "8-dark");
  check("long URLs wrap inside the sidebar", await ev("const s=document.querySelector('.reference-sidebar'); return s.scrollWidth <= s.clientWidth + 1"));
  await ev(`${button(".fetch-panel", "Dismiss")}.focus()`);
  await press("Enter");
  check("Dismiss closes the result, focus on Add remote", await waitFor("!document.querySelector('.fetch-panel') && document.activeElement?.id === 'remote-add'"));
} catch (error) {
  check("driver ran to the end", false, String(error?.stack ?? error));
} finally {
  await quit();
  silent.close();
}
const failed = results.filter((result) => !result.ok);
console.log(`\n${results.length - failed.length}/${results.length} passed`);
if (failed.length) console.log(`kept for inspection: ${work}`);
else {
  try { cleanup(); } catch (error) { console.log(`could not remove ${work}: ${error.message}`); }
}
process.exit(failed.length ? 1 : 0);
