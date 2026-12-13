// GM-95 real-app driver: the US5.4 scenarios the GM-94 driver (docs/gm94/e2e-remotes.mjs) does not cover, on the
// release GitMiro exe (WebView2) over the DevTools protocol. Run both on the final build. Every remote is a local
// bare repository, an HTTP server on 127.0.0.1 (401, or silent) or a URL rewritten to a local path: no Internet, no
// credential helper (empty global config, no system config). Repositories and the WebView2 profile live in a new
// temporary directory (docs/gm89/e2e-workdir.mjs), removed only after a fully passing run.
// usage: node docs/gm95/e2e-story.mjs <exe> <shotsDir>
import { spawn, execFileSync } from "node:child_process";
import { existsSync, mkdirSync, readFileSync, rmSync, statSync, writeFileSync } from "node:fs";
import { createServer as createHttpServer } from "node:http";
import { createServer } from "node:net";
import { join } from "node:path";
import { createWorkDir } from "../gm89/e2e-workdir.mjs";

const args = process.argv.slice(2);
if (args.length !== 2 || !existsSync(args[0]) || !statSync(args[0]).isFile()) {
  console.error("usage: node docs/gm95/e2e-story.mjs <exe> <shotsDir>  (the working directory is created in the temp folder)");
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
// Accepts and never answers: a fetch from it runs until cancelled.
const silent = createServer((socket) => socket.on("error", () => {})).listen(0, "127.0.0.1");
await new Promise((resolve) => silent.once("listening", resolve));
// Asks for credentials: with no credential helper and prompts off, Git fails to authenticate.
const auth = createHttpServer((_, response) => {
  response.writeHead(401, { "WWW-Authenticate": 'Basic realm="GitMiro"', "Content-Length": "0", Connection: "close" });
  response.end();
}).listen(0, "127.0.0.1");
await new Promise((resolve) => auth.once("listening", resolve));

const SECRET = "s3cr3t-gm95";
const run = (cwd, ...args) => execFileSync("git", ["-C", cwd, ...args], { encoding: "utf8", env, stdio: ["pipe", "pipe", "pipe"] });
const slash = (path) => path.replaceAll("\\", "/");
const seed = join(work, "seed");
const origin = join(work, "origin.git");
const empty = join(work, "no-remote");
const repo = join(work, "story-repo");
const identity = [["core.autocrlf", "false"], ["commit.gpgsign", "false"], ["user.name", "GM-95 E2E"], ["user.email", "gm95@example.invalid"]];
for (const dir of [seed, empty, repo]) {
  mkdirSync(dir);
  run(dir, "init", "-q", "-b", "main");
  for (const [key, value] of identity) run(dir, "config", key, value);
}
writeFileSync(join(seed, "a.txt"), "a\n");
run(seed, "add", ".");
run(seed, "commit", "-q", "-m", "Base");
run(seed, "branch", "feature");
run(seed, "branch", "gone-later");
run(seed, "tag", "t1");
run(work, "clone", "-q", "--bare", seed, origin);
writeFileSync(join(empty, "e.txt"), "e\n");
run(empty, "add", ".");
run(empty, "commit", "-q", "-m", "Alone");

const git = (...args) => run(repo, ...args);
git("remote", "add", "origin", origin);
git("fetch", "-q", "origin");
git("reset", "-q", "--hard", "origin/main");
git("branch", "-q", "-u", "origin/main", "main");
git("branch", "victim");
git("tag", "v1");
// Git config that would prune and fetch every tag on a plain `git fetch`: GitMiro overrides both.
git("config", "fetch.prune", "true");
git("config", "remote.origin.prune", "true");
git("config", "remote.origin.tagOpt", "--tags");
// A URL rewritten by insteadOf to the local bare repository.
git("config", `url.${slash(work)}/.insteadOf`, "gm95:");
git("config", "remote.rewritten.url", "gm95:origin.git");
git("config", "remote.rewritten.fetch", "+refs/heads/*:refs/remotes/rewritten/*");
// A refspec writing into a local branch: refused before Git runs.
git("config", "remote.hostile.url", origin);
git("config", "remote.hostile.fetch", "+refs/heads/main:refs/heads/victim");
// Custom and negative refspecs.
git("config", "remote.neg.url", origin);
git("config", "remote.neg.fetch", "+refs/heads/*:refs/remotes/neg/*");
git("config", "--add", "remote.neg.fetch", "^refs/heads/feature");
// A remote defined in an included file.
const included = join(work, "included.config");
writeFileSync(included, `[remote "inc"]\n\turl = ${slash(origin)}\n\tfetch = +refs/heads/*:refs/remotes/inc/*\n`);
git("config", "include.path", slash(included));
// Nested namespaces (created with git config: Git 2.51 refuses `git remote add a/b` next to `a`).
for (const name of ["a", "a/b"]) {
  git("config", `remote.${name}.url`, origin);
  git("config", `remote.${name}.fetch`, `+refs/heads/*:refs/remotes/${name}/*`);
}
git("config", "remote.auth.url", `http://127.0.0.1:${auth.address().port}/x.git?token=${SECRET}`);
git("config", "remote.auth.fetch", "+refs/heads/*:refs/remotes/auth/*");
// Upstream moves on: a commit on main, gone-later deleted, tag t1 moved, tag t2 created.
run(seed, "commit", "-q", "--allow-empty", "-m", "Upstream work");
run(seed, "push", "-q", origin, "main");
run(origin, "update-ref", "-d", "refs/heads/gone-later");
run(origin, "tag", "-f", "t1", "main");
run(origin, "tag", "t2", "main");
writeFileSync(join(repo, "a.txt"), "a\nlocal edit\n");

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
const t1 = id("refs/tags/t1");
const victim = id("refs/heads/victim");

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
const KEYS = { Enter: [13, "\r"], Escape: [27], Tab: [9], " ": [32, " "], a: [65, "a"] };
const press = async (name, modifiers = 0) => {
  const [vk, text] = KEYS[name];
  const code = name === " " ? "Space" : name === "a" ? "KeyA" : name;
  await send("Input.dispatchKeyEvent", { type: "keyDown", key: name, code, windowsVirtualKeyCode: vk, modifiers, text: modifiers ? undefined : text });
  await send("Input.dispatchKeyEvent", { type: "keyUp", key: name, code, windowsVirtualKeyCode: vk, modifiers });
};
/** A real mouse click at the element's centre (focus moves as with a user's click). */
async function mouseClick(expression) {
  const box = await ev(`const r=(${expression}).getBoundingClientRect(); return { x: r.x + r.width / 2, y: r.y + r.height / 2 }`);
  for (const type of ["mousePressed", "mouseReleased"]) await send("Input.dispatchMouseEvent", { type, ...box, button: "left", clickCount: 1 });
}
const shot = async (name) => {
  await sleep(300);
  const { result } = await send("Page.captureScreenshot", { format: "png" });
  writeFileSync(join(shots, `${name}.png`), Buffer.from(result.data, "base64"));
};
const active = () => ev("const a=document.activeElement; return a ? (a.id || a.getAttribute('aria-label') || a.textContent.trim()) : null");
const text = (selector) => ev(`return document.querySelector(${JSON.stringify(selector)})?.textContent ?? null`);
const page = () => ev("return document.documentElement.outerHTML");
const activity = () => text(".titlebar [role=status]");
const remoteItem = (name) => `[...document.querySelectorAll('.remotes-group button[aria-expanded]')].find(b => b.querySelector('.remote-name')?.textContent === ${JSON.stringify(name)})`;
const refItem = (name) => `[...document.querySelectorAll('.reference-item')].find(b => b.querySelector('.reference-name')?.textContent === ${JSON.stringify(name)})`;
const button = (scope, label) => `[...document.querySelectorAll(${JSON.stringify(scope + " button")})].find(b => b.textContent.trim() === ${JSON.stringify(label)})`;
const remoteDialogReady = "document.querySelector('dialog[open][aria-labelledby=remote-title]') && !document.querySelector('#remote-body [role=status]')";
const fetchDialogReady = "document.querySelector('dialog[open][aria-labelledby=fetch-title]') && !document.querySelector('#fetch-body [role=status]')";
const submit = "document.querySelector('dialog[open] button[type=submit]')";
const dialogError = () => text("dialog[open] [role=alert]");
const closed = () => waitFor("!document.querySelector('dialog[open]')");
const fetchDone = (timeout = 30000) => waitFor("document.getElementById('fetch-summary') || document.querySelector('.fetch-panel [role=alert]')", timeout);
const details = () => text(".remote-details");
async function selectRemote(name) {
  await ev(`const b=${remoteItem(name)}; if (b.getAttribute('aria-expanded') !== 'true') b.click()`);
  return waitFor(`${remoteItem(name)}?.getAttribute('aria-expanded') === 'true' && document.querySelector('.remote-details')`);
}
async function type(id, value) {
  await ev(`const i=document.getElementById(${JSON.stringify(id)}); i.focus(); i.select()`);
  await send("Input.insertText", { text: value });
}
async function openRecent(path, ready = "document.querySelector('.remotes-group button[aria-expanded]')") {
  await ev(`localStorage.setItem('gitmiro.recentRepositories', JSON.stringify([${JSON.stringify(path)}]))`);
  await send("Page.reload");
  await waitFor("document.querySelector('.recent-repository')");
  await ev("document.querySelector('.recent-repository').click()");
  return waitFor(ready);
}
async function fetchRemote(name, prune = false) {
  await selectRemote(name);
  await ev(`${button(".remote-details", "Fetch…")}.click()`);
  await waitFor(fetchDialogReady);
  if (prune) await ev("document.getElementById('fetch-prune').click()");
  await ev(`${submit}.click()`);
  return await closed() && await fetchDone();
}
/** Shows the page in a theme through the theme dialog's preview, then cancels (nothing saved). */
async function themedShot(mode, name, json = null) {
  await ev(`${button(".titlebar", "Theme")}.click()`);
  await waitFor("document.getElementById('theme-mode')");
  await ev(`const s=document.getElementById('theme-mode'); s.value=${JSON.stringify(mode)}; s.dispatchEvent(new Event('change', { bubbles: true }))`);
  if (json) {
    await waitFor("document.getElementById('theme-json')");
    await ev("document.getElementById('theme-json').focus()");
    await press("a", 2); // Ctrl+A
    await send("Input.insertText", { text: json });
    await ev(`[...document.querySelectorAll('.theme-dialog button')].find(b => b.textContent.trim() === 'Preview').click()`);
  }
  const applied = await waitFor(json
    ? "getComputedStyle(document.documentElement).getPropertyValue('--surface-window').trim() === '#e7f2d3'"
    : `document.documentElement.dataset.theme === ${JSON.stringify(mode)}`);
  await ev("document.querySelector('dialog[open]').style.display = 'none'");
  await shot(name);
  await ev("document.querySelector('dialog[open]').style.display = ''");
  await press("Escape");
  await closed();
  return applied;
}

try {
  await launch();

  // 1. A repository without remotes; dangerous entries refused before any change.
  check("repository without remote opens", await openRecent(empty, "document.getElementById('remote-add') && !document.getElementById('remote-add').disabled"));
  check("no remote: says so, Fetch all disabled", (await text(".remotes-group")).includes("No remote. Add one to fetch from it.")
    && await ev(`return ${button(".remotes-group > .branch-actions", "Fetch all…")}.disabled`));
  const emptyConfig = readFileSync(join(empty, ".git", "config"), "utf8");
  for (const [name, url, why] of [
    ["x", "ext::sh -c touch% pwned", "remote helper"],
    ["-x", slash(origin), "option name"],
    ["a/b", slash(origin), "name with /"],
    ["x", `https://user:${SECRET}@127.0.0.1/x.git`, "password in URL"],
    ["x", "relative/path", "relative path"],
  ]) {
    await ev("document.getElementById('remote-add').click()");
    await waitFor(remoteDialogReady);
    await type("remote-name", name);
    await type("remote-url", url);
    await ev(`${submit}.click()`);
    const error = await waitFor("document.querySelector('dialog[open] [role=alert]')") ? await dialogError() : null;
    check(`add refused: ${why}`, !!error && !error.includes(SECRET) && readFileSync(join(empty, ".git", "config"), "utf8") === emptyConfig, error);
    await press("Escape");
    await closed();
  }
  check("no marker file from ext::", !existsSync(join(empty, "pwned")));

  // 2. The Story repository: every kind of remote is listed with its marks and reasons.
  check("story repository opens", await openRecent(repo));
  const names = await ev("return [...document.querySelectorAll('.remotes-group .remote-name')].map(n => n.textContent).join(',')");
  check("remotes in config order (the included file where include.path is)", names === "origin,rewritten,hostile,neg,inc,a,a/b,auth", names);
  const badges = async (name) => ev(`return ${remoteItem(name)}.textContent`);
  check("rewritten marked, effective URL shown", (await badges("rewritten")).includes("rewritten") && await selectRemote("rewritten")
    && (await details()).includes(`Git contacts ${slash(work)}/origin.git`), await details());
  check("hostile: no fetch, reason names the refspec", (await badges("hostile")).includes("no fetch") && await selectRemote("hostile")
    && (await details()).includes("refs/heads/victim") && await ev(`return ${button(".remote-details", "Fetch…")}.disabled`), await details());
  check("a and a/b overlap, fetch refused", (await badges("a")).includes("overlaps") && (await badges("a/b")).includes("overlaps")
    && await selectRemote("a/b") && await ev(`return ${button(".remote-details", "Fetch…")}.disabled`));
  check("inc: defined in an included file, edit and remove refused", await selectRemote("inc")
    && (await details()).includes("a file the repository's config includes")
    && await ev(`return ${button(".remote-details", "Edit…")}.disabled && ${button(".remote-details", "Remove…")}.disabled && !${button(".remote-details", "Fetch…")}.disabled`), await details());
  check("neg: negative refspec shown", await selectRemote("neg") && (await details()).includes("^refs/heads/feature"));
  check("origin: configured prune shown, not applied", await selectRemote("origin") && (await details()).includes("GitMiro prunes only when you tick Prune"));
  check("no secret anywhere in the page", !(await page()).includes(SECRET));

  // 3. Fetch origin with fetch.prune=true and tagOpt=--tags in the config, while a draft, amend, filter and diff are open.
  await type("commit-message", "Draft kept across fetches");
  await ev("document.querySelector('.amend-option input').click()");
  await ev(`${refItem("main")}.click()`);
  await ev(`document.querySelector('[aria-label="View diff for a.txt"]').click()`);
  check("draft, amend, filter and diff set", await waitFor(`document.getElementById('diff-back') && ${refItem("main")}.getAttribute('aria-pressed') === 'true'`)
    && await ev("return document.querySelector('.amend-option input').checked"));
  let before = local();
  check("fetch origin (prune unticked) done", await fetchRemote("origin"), await text(".fetch-panel"));
  check("prune not applied despite fetch.prune and remote.origin.prune", exists("refs/remotes/origin/gone-later"));
  check("tags untouched despite tagOpt=--tags: t1 not moved, t2 not created", id("refs/tags/t1") === t1 && !exists("refs/tags/t2"));
  check("fetch changed no local branch, tag, index or file", local() === before);
  check("draft, amend, filter and diff kept after the refresh", await waitFor(`${refItem("main")}?.textContent.includes('↓1')`)
    && await ev(`return document.getElementById('commit-message').value === 'Draft kept across fetches'
      && document.querySelector('.amend-option input').checked && !!document.getElementById('diff-back')
      && ${refItem("main")}.getAttribute('aria-pressed') === 'true'`));
  await ev("document.querySelector('.amend-option input').click()");
  await ev(`${refItem("main")}.click()`);
  await ev("document.getElementById('diff-back').click()");

  // 4. Keyboard and cancel before anything runs.
  const fetchAll = button(".remotes-group > .branch-actions", "Fetch all…");
  await ev(`${fetchAll}.focus()`);
  await press("Enter");
  check("Fetch all by keyboard opens on Cancel", await waitFor(fetchDialogReady) && (await active()) === "fetch-dialog-cancel");
  await press("Tab");
  check("Tab reaches the confirm button", await ev(`return document.activeElement === ${submit}`));
  await press("Tab", 8); // Shift+Tab
  await press("Tab", 8);
  check("Shift+Tab reaches Prune", (await active()) === "fetch-prune");
  const refsBefore = git("for-each-ref");
  await press("Escape");
  check("cancel before launch: closed, focus back, nothing fetched", await closed() && (await active()) === "Fetch all…" && git("for-each-ref") === refsBefore);

  // 5. Fetch all with prune: rewritten, custom and negative refspecs, refused remotes, an authentication failure.
  before = local();
  await ev(`${fetchAll}.click()`);
  await waitFor(fetchDialogReady);
  const fetchBody = await text("#fetch-body");
  check("confirmation names the remotes Rust will refuse", ["hostile will be refused", "a will be refused", "a/b will be refused"].every((t) => fetchBody.includes(t)), fetchBody);
  await ev("document.getElementById('fetch-prune').click()");
  await ev(`${submit}.click()`);
  check("fetch all done", await closed() && await fetchDone(60000), await text(".fetch-panel"));
  const panel = await text(".fetch-panel");
  check("partial summary: 4 of 8 with prune", panel.includes("Fetched 4 of 8 remotes with prune; the others failed or were refused."), panel);
  check("origin pruned gone-later", panel.includes("origin/gone-later: deleted") && !exists("refs/remotes/origin/gone-later"));
  check("rewritten fetched through insteadOf", panel.includes("rewritten fetched") && exists("refs/remotes/rewritten/main"));
  check("neg: negative refspec excluded feature", panel.includes("neg fetched") && exists("refs/remotes/neg/main") && !exists("refs/remotes/neg/feature"));
  check("inc (included file) fetched", panel.includes("inc fetched") && exists("refs/remotes/inc/main"));
  check("hostile refused, victim untouched", panel.includes("hostile refused") && id("refs/heads/victim") === victim);
  check("a and a/b refused, nothing written", panel.includes("a refused") && panel.includes("a/b refused") && remoteRefs("a") === "" && remoteRefs("a/b") === "");
  check("refused remotes: Git did not run", panel.includes("Git did not run for it: nothing was written."));
  check("auth failed with an actionable message, no secret", panel.includes("auth failed") && panel.includes("Authentication failed") && !(await page()).includes(SECRET), panel);
  check("tags still untouched, local state unchanged", local() === before && id("refs/tags/t1") === t1 && !exists("refs/tags/t2"));
  await shot("1-fetch-all-partial");

  // 6. Remove refused when the config changed after the dialog opened; then removed for real.
  check("remove neg opens", await selectRemote("neg") && await ev(`${button(".remote-details", "Remove…")}.click(); return true`) && await waitFor(remoteDialogReady));
  git("config", "remote.neg.url", seed);
  let configBefore = config();
  await ev(`${submit}.click()`);
  check("stale remove refused, nothing removed", await waitFor("document.querySelector('dialog[open] [role=alert]')?.textContent.includes('changed since they were shown')")
    && config() === configBefore && exists("refs/remotes/neg/main"), await dialogError());
  await ev("document.getElementById('remote-reload').click()");
  await waitFor(`${remoteDialogReady} && !document.querySelector('dialog[open] [role=alert]')`);
  before = local();
  await ev(`${submit}.click()`);
  check("neg removed after Reload, local state unchanged", await closed() && !config().includes('[remote "neg"]') && remoteRefs("neg") === "" && local() === before);

  // 7. fetch.bundleURI blocks every fetch, without showing the address.
  git("config", "fetch.bundleURI", `https://127.0.0.1:1/bundle-${SECRET}`);
  await ev(`${button(".remotes-group > .branch-actions", "Reload")}.click()`);
  check("bundleURI: fetch refused with the setting named", await waitFor(`${remoteItem("origin")}?.textContent.includes('no fetch')`)
    && await selectRemote("origin") && (await details()).includes("fetch.bundleURI") && !(await page()).includes(SECRET), await details());
  git("config", "--unset", "fetch.bundleURI");
  await ev(`${button(".remotes-group > .branch-actions", "Reload")}.click()`);
  check("bundleURI unset: fetch allowed again", await waitFor(`!${remoteItem("origin")}?.textContent.includes('no fetch')`));

  // 8. A local commit while a fetch runs: staging and commit stay available, the result names the moved branch, and
  // everything is read again once both are done.
  git("remote", "add", "slow", `http://127.0.0.1:${silent.address().port}/x.git`);
  await ev(`${button(".remotes-group > .branch-actions", "Reload")}.click()`);
  await waitFor(remoteItem("slow"));
  await selectRemote("slow");
  await ev(`${button(".remote-details", "Fetch…")}.click()`);
  await waitFor(fetchDialogReady);
  await ev(`${submit}.click()`);
  check("slow fetch running", await waitFor("document.querySelector('.fetch-panel [role=status]')?.textContent === 'Fetching slow (1 of 1)…'"));
  await ev(`document.querySelector('[aria-label="Stage a.txt"]').click()`);
  check("staged during the fetch", await waitFor("document.querySelector('[aria-label=\"Unstage a.txt\"]')"));
  await ev(`${button(".commit-composer", "Commit staged changes")}.click()`);
  check("committed during the fetch", await waitFor("document.querySelector('.titlebar [role=status]')?.textContent.startsWith('Committed')") && git("log", "-1", "--format=%s").trim() === "Draft kept across fetches");
  check("fetch still running after the commit", await ev("return !!document.getElementById('fetch-cancel')"));
  await mouseClick("document.getElementById('fetch-cancel')");
  check("cancelled; the commit listed as another ref changed while Git ran", await fetchDone()
    && (await text(".fetch-panel")).includes("slow cancelled while running")
    && (await text(".fetch-panel")).includes("Other refs changed while Git ran") && (await text(".fetch-panel")).includes("main: "), await text(".fetch-panel"));
  check("history and branches read again: new commit shown, main ahead 1 behind 1", await waitFor(`document.querySelector('.history-panel')?.textContent.includes('Draft kept across fetches')
    && ${refItem("main")}?.textContent.includes('↑1') && ${refItem("main")}?.textContent.includes('↓1')`));
  check("draft cleared by the commit only", await ev("return document.getElementById('commit-message').value === ''"));
  check("focus on the result after a mouse cancel", (await active()) === "fetch-summary", await active());

  // 8b. The fetch ends while a commit runs (a slow pre-commit hook): the commit keeps its status line and focus, and
  // the fetch's refresh waits for it (Code Review findings 2, 3, 5).
  const hook = join(repo, ".git", "hooks", "pre-commit");
  writeFileSync(hook, "#!/bin/sh\nsleep 4\n");
  writeFileSync(join(repo, "b.txt"), "b\n");
  await ev(`${button(".remotes-group > .branch-actions", "Reload")}.click()`);
  await selectRemote("slow");
  await ev(`${button(".remote-details", "Fetch…")}.click()`);
  await waitFor(fetchDialogReady);
  await ev(`${submit}.click()`);
  await waitFor("document.getElementById('fetch-cancel')");
  await ev(`document.querySelector('[aria-label="Stage b.txt"]').click()`);
  await waitFor("document.querySelector('[aria-label=\"Unstage b.txt\"]')");
  await type("commit-message", "Committed while a fetch ended");
  await press("Enter", 2); // Ctrl+Enter
  check("commit running (hook)", await waitFor("document.querySelector('.titlebar [role=status]')?.textContent === 'Committing…'"));
  await ev("document.getElementById('fetch-cancel').click()");
  check("fetch ended during the commit", await fetchDone() && git("log", "-1", "--format=%s").trim() !== "Committed while a fetch ended");
  check("commit status line not replaced by the fetch summary", !(await activity()).startsWith("Fetch cancelled"), await activity());
  check("commit done, its status and focus kept", await waitFor("document.querySelector('.titlebar [role=status]')?.textContent.startsWith('Committed')", 20000)
    && await waitFor("document.activeElement?.id === 'commit-message'"), `${await activity()} / ${await active()}`);
  check("deferred refresh: history and branches read again", await waitFor(`document.querySelector('.history-panel')?.textContent.includes('Committed while a fetch ended')
    && ${refItem("main")}?.textContent.includes('↑2')`));
  rmSync(hook);
  await mouseClick(button(".fetch-panel", "Dismiss"));
  check("Dismiss by mouse: focus on Add remote", await waitFor("!document.querySelector('.fetch-panel') && document.activeElement?.id === 'remote-add'"));

  // 9. Themes: light, dark and a custom theme (preview only, nothing saved).
  await selectRemote("auth");
  check("light theme preview", await themedShot("light", "2-light"));
  check("dark theme preview", await themedShot("dark", "3-dark"));
  const customTheme = readFileSync(new URL("../../tests/fixtures/kotlin-readme-v1.0.8-theme.json", import.meta.url), "utf8").replace('"FFFFFFFFF"', '"FFFFFFFF"');
  check("custom theme preview", await themedShot("custom", "4-custom", customTheme));
  check("sidebar does not overflow", await ev("const s=document.querySelector('.reference-sidebar'); return s.scrollWidth <= s.clientWidth + 1"));
} catch (error) {
  check("driver ran to the end", false, String(error?.stack ?? error));
} finally {
  await quit();
  silent.close();
  auth.close();
}
const failed = results.filter((result) => !result.ok);
console.log(`\n${results.length - failed.length}/${results.length} passed`);
if (failed.length) console.log(`kept for inspection: ${work}`);
else {
  try { cleanup(); } catch (error) { console.log(`could not remove ${work}: ${error.message}`); }
}
process.exit(failed.length ? 1 : 0);
