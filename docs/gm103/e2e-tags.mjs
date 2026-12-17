// GM-103 Windows E2E for the local tag UI, the detached tag checkout and the tag publication. Run against a real Tauri
// Release executable. Repositories and WebView2 profile live in an isolated temporary folder. CDP and the Git HTTP
// server (git-http-backend) use loopback only; no credential helper, no public network.
// Usage: node docs/gm103/e2e-tags.mjs <release-exe> <shotsDir>
import { spawn, execFileSync, spawnSync } from "node:child_process";
import { existsSync, mkdirSync, readFileSync, rmdirSync, statSync, writeFileSync } from "node:fs";
import { createServer } from "node:http";
import { userInfo } from "node:os";
import { join, parse } from "node:path";
import { createWorkDir } from "../gm89/e2e-workdir.mjs";

const args = process.argv.slice(2);
if (args.length !== 2 || !existsSync(args[0]) || !statSync(args[0]).isFile()) {
  console.error("usage: node docs/gm103/e2e-tags.mjs <release-exe> <shotsDir>");
  process.exit(2);
}
const [exe, shots] = args;
mkdirSync(shots, { recursive: true });
// Fixture paths show in the UI and the screenshots: a neutral temp root keeps the Windows user name out of them.
const neutral = join(parse(process.cwd()).root, "gitmiro-e2e");
mkdirSync(neutral, { recursive: true });
process.env.TEMP = process.env.TMP = neutral;
const fixture = createWorkDir();
const { work, gitConfig, webviewData, cleanup } = fixture;
process.once("exit", () => { cleanup(); try { rmdirSync(neutral); } catch {} });
const env = { ...process.env, GIT_CONFIG_GLOBAL: gitConfig, GIT_CONFIG_NOSYSTEM: "1", GIT_TERMINAL_PROMPT: "0" };
delete env.GIT_ASKPASS;
const git = (cwd, ...argv) => execFileSync("git", ["-C", cwd, ...argv], { encoding: "utf8", env, stdio: ["pipe", "pipe", "pipe"] }).trim();
const gitMaybe = (cwd, ...argv) => spawnSync("git", ["-C", cwd, ...argv], { encoding: "utf8", env });
const seed = join(work, "seed"), bare = join(work, "remote.git"), ours = join(work, "ours"), other = join(work, "other");
mkdirSync(seed);
git(seed, "init", "-q", "-b", "main");
for (const repo of [seed]) for (const [k, v] of [["user.name", "GM-103"], ["user.email", "gm103@example.invalid"], ["commit.gpgsign", "false"]]) git(repo, "config", k, v);
writeFileSync(join(seed, "base.txt"), "base\n"); git(seed, "add", "."); git(seed, "commit", "-q", "-m", "GM-103 base");
git(work, "clone", "-q", "--bare", seed, bare); git(work, "clone", "-q", bare, ours); git(work, "clone", "-q", bare, other);
for (const repo of [ours, other]) for (const [k, v] of [["user.name", "GM-103"], ["user.email", "gm103@example.invalid"], ["commit.gpgsign", "false"]]) git(repo, "config", k, v);
// GM-103 checkout fixture: `gm103-release` (annotated) on the first commit, HEAD on main one commit later.
const releaseId = git(ours, "rev-parse", "HEAD");
writeFileSync(join(ours, "base.txt"), "second\n"); git(ours, "commit", "-q", "-am", "GM-103 second");
git(ours, "tag", "-a", "-m", "GM-103 release", "gm103-release", releaseId);
const baseId = git(ours, "rev-parse", "HEAD");

// Publication fixture: the bare remote served over HTTP loopback by git-http-backend; every request is logged.
git(bare, "config", "http.receivepack", "true");
const httpBackend = join(execFileSync("git", ["--exec-path"], { encoding: "utf8" }).trim(), "git-http-backend.exe");
const httpLog = [];
let gitPort = 0;
const gitServer = createServer((req, res) => {
  const uri = new URL(req.url, "http://127.0.0.1");
  httpLog.push(`${req.method} ${uri.pathname}${uri.search}`);
  const child = spawn(httpBackend, [], { cwd: work, stdio: ["pipe", "pipe", "pipe"], env: { ...env, GIT_PROJECT_ROOT: work, GIT_HTTP_EXPORT_ALL: "1",
    PATH_INFO: decodeURIComponent(uri.pathname), QUERY_STRING: uri.search.slice(1), REQUEST_METHOD: req.method ?? "GET",
    CONTENT_TYPE: String(req.headers["content-type"] ?? ""), CONTENT_LENGTH: String(req.headers["content-length"] ?? "0"), REMOTE_ADDR: "127.0.0.1",
    REMOTE_USER: "", SERVER_NAME: "127.0.0.1", SERVER_PORT: String(gitPort), SERVER_PROTOCOL: "HTTP/1.1", GATEWAY_INTERFACE: "CGI/1.1",
    SCRIPT_NAME: "", SCRIPT_FILENAME: httpBackend, HTTP_GIT_PROTOCOL: String(req.headers["git-protocol"] ?? "") } });
  const chunks = []; child.stdout.on("data", chunk => chunks.push(chunk)); child.stderr.resume();
  child.on("close", () => {
    const output = Buffer.concat(chunks), split = output.indexOf("\r\n\r\n"), headers = {}; let status = 200;
    if (split < 0) { res.writeHead(500); res.end(); return; }
    for (const line of output.subarray(0, split).toString("latin1").split("\r\n")) {
      const at = line.indexOf(":"); if (at < 0) continue;
      const key = line.slice(0, at).trim(), value = line.slice(at + 1).trim();
      if (key.toLowerCase() === "status") status = Number.parseInt(value, 10) || 500; else headers[key] = value;
    }
    res.writeHead(status, headers); res.end(output.subarray(split + 4));
  });
  req.pipe(child.stdin);
});
await new Promise((resolve, reject) => { gitServer.once("error", reject); gitServer.listen(0, "127.0.0.1", () => { gitPort = gitServer.address().port; resolve(); }); });
const SECRET = "gm103-secret";
git(ours, "remote", "add", "loopback", `http://gm103-user:${SECRET}@127.0.0.1:${gitPort}/remote.git`);
// Tags to publish (created after the local and checkout checks): lightweight, SSH-signed annotated (ephemeral key), a
// name another clone publishes with another object, and one moved after its confirmation.
const signingKey = join(work, "signing-key");
execFileSync("ssh-keygen", ["-q", "-t", "ed25519", "-N", "", "-C", "gm103-e2e", "-f", signingKey], { stdio: "ignore" });
const signing = ["-c", "gpg.format=ssh", "-c", `user.signingKey=${signingKey}.pub`];

const port = await new Promise(resolve => { const s = import("node:net").then(({ createServer }) => { const x = createServer().listen(0, "127.0.0.1", () => { const p = x.address().port; x.close(() => resolve(p)); }); }); });
const envApp = { ...env, WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: `--remote-debugging-port=${port}`, WEBVIEW2_USER_DATA_FOLDER: webviewData };
let app, ws, seq = 1; const pending = new Map();
const sleep = ms => new Promise(resolve => setTimeout(resolve, ms));
async function cdp(method, params = {}) { return new Promise(resolve => { const id = seq++; pending.set(id, resolve); ws.send(JSON.stringify({ id, method, params })); }); }
async function launch() {
  app = spawn(exe, [], { env: envApp, stdio: "ignore" });
  let url;
  for (let i = 0; i < 100 && !url; i++) { try { url = (await (await fetch(`http://127.0.0.1:${port}/json`)).json()).find(x => x.type === "page")?.webSocketDebuggerUrl; } catch {} if (!url) await sleep(200); }
  if (!url) throw Error("No WebView2 DevTools page");
  ws = new WebSocket(url); await new Promise((ok, no) => { ws.onopen = ok; ws.onerror = () => no(Error("DevTools connect failed")); });
  ws.onmessage = event => { const message = JSON.parse(event.data); if (message.id && pending.has(message.id)) { pending.get(message.id)(message); pending.delete(message.id); } };
  await cdp("Runtime.enable"); await cdp("Page.enable"); await wait("document.querySelector('.titlebar')");
}
async function ev(code) { const result = await cdp("Runtime.evaluate", { expression: `(async()=>{${code}})()`, awaitPromise: true, returnByValue: true }); if (result.result.exceptionDetails) throw Error(result.result.exceptionDetails.exception?.description); return result.result.result.value; }
async function wait(expr, timeout = 20000) { for (const end = Date.now() + timeout; Date.now() < end; await sleep(100)) { try { if (await ev(`return !!(${expr})`)) return true; } catch {} } return false; }
const click = selector => ev(`const e=${selector}; if(!e) throw Error('missing target'); e.click(); return true`);
// Finds and clicks in one evaluation, retried: a refresh can replace the list between a wait and a separate click.
const clickWhen = selector => wait(`(()=>{const e=${selector}; if(!e) return false; e.click(); return true})()`);
const byText = (scope, text) => `([...document.querySelectorAll(${JSON.stringify(scope)} )].find(e=>e.textContent.trim().startsWith(${JSON.stringify(text)})))`;
const escape = async () => {
  await cdp("Input.dispatchKeyEvent", { type: "keyDown", key: "Escape", code: "Escape", windowsVirtualKeyCode: 27 });
  await cdp("Input.dispatchKeyEvent", { type: "keyUp", key: "Escape", code: "Escape", windowsVirtualKeyCode: 27 });
};
const shot = async name => { await sleep(250); const result = await cdp("Page.captureScreenshot", { format: "png" }); writeFileSync(join(shots, name + ".png"), Buffer.from(result.result.data, "base64")); };
const results = [];
const check = (name, ok, detail = "") => { results.push({ name, ok }); console.log(`${ok ? "PASS" : "FAIL"} ${name}${detail ? ` -> ${detail}` : ""}`); };
async function finish() { ws?.close(); gitServer.close(); if (app?.pid) { try { execFileSync("taskkill", ["/T", "/F", "/PID", String(app.pid)], { stdio: "ignore" }); } catch {} } }
try {
  await launch();
  await ev(`localStorage.setItem('gitmiro.recentRepositories',JSON.stringify([${JSON.stringify(ours)}]))`);
  await cdp("Page.reload");
  await wait("document.querySelector('.recent-repository')"); await click("document.querySelector('.recent-repository')");
  await wait("document.querySelector('.tag-group')");
  await click(byText(".titlebar button", "Theme")); await wait("document.getElementById('theme-mode')");
  await ev("const e=document.getElementById('theme-mode');e.value='light';e.dispatchEvent(new Event('change',{bubbles:true}))");
  await wait("document.documentElement.dataset.theme==='light'"); await shot("gm103-tags-light");
  await ev("const e=document.getElementById('theme-mode');e.value='dark';e.dispatchEvent(new Event('change',{bubbles:true}))");
  await wait("document.documentElement.dataset.theme==='dark'");
  await shot("gm103-tags-dark"); await click(byText("dialog[open] button", "Cancel")); await wait("!document.querySelector('dialog[open]')");

  await click("document.querySelector('.commit-target-button')");
  await click(byText(".tag-group button", "New tag")); await wait("document.querySelector('dialog[open] #tag-create-title')");
  const target = await ev("return document.querySelector('dialog[open] input[spellcheck=false]').value");
  check("creation starts from selected history commit", target === baseId, `target=${target}`);
  await ev("const e=document.querySelector('dialog[open] input[required]');e.focus();e.select()"); await cdp("Input.insertText", { text: "gm103-local" });
  await click(byText("dialog[open] button", "Review creation"));
  check("creation policy is shown before mutation", await wait("document.querySelector('dialog[open] [role=status]')"));
  await click(byText("dialog[open] button", "Confirm creation"));
  check("local tag created at exact commit", await wait("document.querySelector('.tag-group .reference-name')?.textContent==='gm103-local'") && git(ours, "rev-parse", "refs/tags/gm103-local") === baseId);
  check("tag creation has no remote ref effects", git(bare, "for-each-ref", "--format=%(refname)", "refs/tags") === "");
  // The repository reload that follows creation resets the tag panel when it lands: wait for it before going on.
  await wait(`document.getElementById('history-commit-${baseId}')?.textContent.includes('gm103-local')`);
  await wait("[...document.querySelectorAll('.tag-group .reference-name')].some(e=>e.textContent==='gm103-local')");

  await clickWhen(byText(".tag-group .reference-item", "gm103-local")); await wait("document.querySelector('dialog[open] #tag-detail-title')");
  await click(byText("dialog[open] button", "Show commit in history"));
  check("navigation selects exact commit without checking out", await wait(`document.getElementById('history-commit-${baseId}')?.getAttribute('aria-current')==='true'`) && git(ours, "symbolic-ref", "--short", "HEAD") === "main");
  await clickWhen(byText(".tag-group .reference-item", "gm103-local")); await wait("document.querySelector('dialog[open] #tag-detail-title')");
  await wait("[...document.querySelectorAll('dialog[open] button')].some(b=>b.textContent.includes('Delete')&&!b.disabled)");
  await click(byText("dialog[open] button", "Delete…"));
  const deletePrepared = await wait("[...document.querySelectorAll('dialog[open] button')].some(b=>b.textContent.includes('Confirm delete'))");
  const deleteError = await ev("return document.querySelector('dialog[open] [role=alert]')?.textContent??''");
  check("deletion preparation appears before confirmation", deletePrepared, deleteError);
  if (!deletePrepared) throw Error(`Delete preview did not open: ${deleteError || (await ev("return JSON.stringify({text:document.querySelector('dialog[open]')?.textContent,buttons:[...document.querySelectorAll('dialog[open] button')].map(b=>[b.textContent.trim(),b.disabled]),focus:document.activeElement?.textContent})"))}`);
  await wait("document.activeElement?.textContent.trim()==='Keep tag'");
  const deleteFocus = await ev("return document.activeElement?.textContent.trim()??''");
  check("delete preview focuses Cancel and shows direct OID", deleteFocus === "Keep tag" && (await ev("return document.querySelector('dialog[open] [role=alert]').textContent")).includes(baseId), `focus=${deleteFocus}`);
  await click(byText("dialog[open] button", "Confirm delete"));
  check("confirmed delete removes only selected local ref", await wait("![...document.querySelectorAll('.tag-group .reference-name')].some(e=>e.textContent==='gm103-local')") && git(ours, "rev-parse", "refs/tags/gm103-release^{commit}") === releaseId && gitMaybe(ours, "show-ref", "--verify", "refs/tags/gm103-local").status !== 0);

  await wait("[...document.querySelectorAll('.tag-group button')].some(b=>b.textContent.includes('New tag')&&!b.disabled)");
  await ev("document.querySelector('.commit-target-button')?.click()"); await click(byText(".tag-group button", "New tag")); await wait("document.querySelector('dialog[open] #tag-create-title')");
  await ev("const n=[...document.querySelectorAll('dialog[open] input')].find(x=>x.required);n.focus();n.select()"); await cdp("Input.insertText", { text: "gm103-signature-policy" });
  await ev("const m=document.querySelector('dialog[open] select');m.value='annotated';m.dispatchEvent(new Event('change',{bubbles:true}));");
  git(ours, "config", "tag.gpgSign", "true");
  const refusal = await ev(`return await window.__TAURI_INTERNALS__.invoke('prepare_tag_creation',{path:${JSON.stringify(ours)},request:{name:'gm103-signature-policy',commit_id:${JSON.stringify(baseId)},mode:'annotated',message:'signature policy fixture',sign:false}}).then(()=>'',error=>String(error))`);
  check("required signature policy refuses unsigned preparation", refusal.toLowerCase().includes("signature") && git(ours, "config", "tag.gpgSign") === "true", refusal);
  check("signature refusal leaves no tag", gitMaybe(ours, "show-ref", "--verify", "refs/tags/gm103-signature-policy").status !== 0);
  git(ours, "config", "--unset", "tag.gpgSign");
  await shot("gm103-tags-results");
  await ev(`${byText("dialog[open] button", "Cancel")}?.click()`); await wait("!document.querySelector('dialog[open]')");

  // GM-103 detached tag checkout.
  const refsOf = () => git(ours, "for-each-ref", "--format=%(refname) %(objectname)");
  const onMain = () => gitMaybe(ours, "symbolic-ref", "-q", "HEAD").stdout.trim() === "refs/heads/main" && git(ours, "rev-parse", "HEAD") === baseId;
  const refsBefore = refsOf();
  const openRelease = async () => {
    await wait("[...document.querySelectorAll('.tag-group button')].some(b=>b.textContent.includes('New tag')&&!b.disabled)");
    await wait(`!!${byText(".tag-group .reference-item", "gm103-release")}`);
    await clickWhen(byText(".tag-group .reference-item", "gm103-release")); return wait("document.querySelector('dialog[open] #tag-detail-title')");
  };
  const review = async () => { await click("document.getElementById('tag-checkout')"); return wait("document.querySelector('dialog[open] #tag-checkout-title')"); };
  const dialogText = () => ev("return document.querySelector('dialog[open]')?.textContent??''");
  // Back out through the dialog's own buttons (a native close() would leave the React state open).
  const closeDialog = async () => {
    if (await ev("return !!document.getElementById('tag-checkout-confirm')")) await click(byText("dialog[open] button", "Cancel"));
    await click(byText("dialog[open] button", "Close")); return wait("!document.querySelector('dialog[open]')");
  };
  const confirmDisabled = () => ev("return document.getElementById('tag-checkout-confirm')?.disabled ?? null");

  await openRelease();
  await click(byText("dialog[open] button", "Show commit in history"));
  check("checkout: navigation to the tag commit leaves HEAD on main", await wait(`document.getElementById('history-commit-${releaseId}')?.getAttribute('aria-current')==='true'`) && onMain());

  await openRelease();
  const opened = await review();
  const text = await dialogText();
  await wait("document.activeElement?.textContent.trim()==='Cancel'");
  const focus = await ev("return document.activeElement?.textContent.trim()??''");
  check("checkout: review shows tag, exact commit, current branch and detached HEAD without mutation",
    opened && text.includes("gm103-release") && text.includes(releaseId) && text.includes(`branch main at ${baseId}`) && text.includes("HEAD will be detached")
      && (await confirmDisabled()) === false && onMain() && refsOf() === refsBefore, text);
  check("checkout: review focuses Cancel", focus === "Cancel", `focus=${focus}`);
  await shot("gm103-checkout-review");
  await click(byText("dialog[open] button", "Cancel"));
  check("checkout: Cancel closes the review without mutation", await wait("!document.querySelector('dialog[open] #tag-checkout-title')") && onMain() && refsOf() === refsBefore);
  await review();
  await wait("document.activeElement?.textContent.trim()==='Cancel'");
  // The app's Escape presses the dialog's Cancel: first the review's, then the details' Close.
  await escape();
  check("checkout: Escape cancels the review without mutation", await wait("!document.querySelector('dialog[open] #tag-checkout-title') && !!document.querySelector('dialog[open] #tag-detail-title')") && onMain() && refsOf() === refsBefore);
  await wait("document.activeElement?.textContent.trim()==='Close'");
  await escape();
  check("checkout: a second Escape closes the tag dialog without mutation", await wait("!document.querySelector('dialog[open]')") && onMain() && refsOf() === refsBefore);

  writeFileSync(join(ours, "base.txt"), "dirty\n");
  await openRelease(); await review();
  const blocked = await dialogText();
  check("checkout: a dirty worktree is refused before confirmation", blocked.includes("Cannot check out") && blocked.includes("changed tracked file") && (await confirmDisabled()) === true && onMain(), blocked);
  await shot("gm103-checkout-dirty");
  await closeDialog();
  writeFileSync(join(ours, "base.txt"), "second\n");

  // A tag moved after the review: the prepared snapshot is stale, nothing changes, a new review is needed.
  await openRelease(); await review();
  git(ours, "tag", "-f", "-a", "-m", "moved", "gm103-release", baseId);
  await click("document.getElementById('tag-checkout-confirm')");
  // The refused checkout refreshes the refs, which may reset the dialog: the error stays in the dialog or the tag panel.
  await wait("[...document.querySelectorAll('.tag-group .error-message')].some(e=>e.textContent.includes('Tag checkout failed'))");
  const stale = await ev("return [...document.querySelectorAll('.tag-group .error-message')].map(e=>e.textContent).join(' | ')");
  check("checkout: a tag moved after review is refused and needs a new review", stale.includes("prepare the checkout again") && !(await ev("return !!document.getElementById('tag-checkout-confirm')")) && onMain(), stale);
  if (await ev("return !!document.querySelector('dialog[open]')")) await closeDialog();
  git(ours, "tag", "-f", "-a", "-m", "GM-103 release", "gm103-release", releaseId);
  const refsReady = refsOf();

  writeFileSync(join(ours, "keep-untracked.txt"), "untracked\n");
  writeFileSync(join(ours, ".git", "info", "exclude"), "keep-ignored.txt\n");
  writeFileSync(join(ours, "keep-ignored.txt"), "ignored\n");
  await click(byText(".tag-group button", "Reload")); await openRelease(); await review();
  check("checkout: confirmation is enabled on a clean prepared snapshot", (await confirmDisabled()) === false);
  await click("document.getElementById('tag-checkout-confirm')");
  // The tag was rewritten outside the app above, so the refresh after the checkout may reset the tag panel's notice:
  // the title bar's activity line carries the same outcome.
  const done = await wait("document.querySelector('.tag-group [role=status]')?.textContent.includes('Checked out tag gm103-release') || document.querySelector('.titlebar [role=status]')?.textContent.includes('HEAD is detached at tag gm103-release')");
  const detached = gitMaybe(ours, "symbolic-ref", "-q", "HEAD").status !== 0 && git(ours, "rev-parse", "HEAD") === releaseId;
  check("checkout: confirmed checkout detaches HEAD on the exact tag commit", done && detached, git(ours, "rev-parse", "HEAD"));
  check("checkout: untracked and ignored files and every ref are preserved",
    refsOf() === refsReady && git(ours, "status", "--porcelain", "--untracked-files=no") === ""
      && git(ours, "show", "HEAD:base.txt") === "base" && gitMaybe(ours, "cat-file", "-p", "HEAD:keep-untracked.txt").status !== 0
      && execFileSync("cmd", ["/c", "type", join(ours, "keep-untracked.txt")], { encoding: "utf8" }).trim() === "untracked"
      && execFileSync("cmd", ["/c", "type", join(ours, "keep-ignored.txt")], { encoding: "utf8" }).trim() === "ignored");
  check("checkout: the UI shows the detached HEAD and the tag commit as HEAD", await wait(`document.body.innerText.includes('Detached HEAD at ${releaseId.slice(0, 7)}')`)
    && await wait(`!!document.getElementById('history-commit-${releaseId}')`));
  await shot("gm103-checkout-detached");

  // Refresh after Fetch and Pull. Fetch never brings tags (--no-tags); its refresh shows local tag changes made meanwhile.
  git(ours, "switch", "-q", "main");
  git(ours, "tag", "gm103-light", baseId);
  git(ours, ...signing, "tag", "-s", "-m", "GM-103 signed publication", "gm103-signed", baseId);
  git(other, "tag", "-a", "-m", "remote object", "gm103-collide", releaseId); git(other, "push", "-q", "origin", "refs/tags/gm103-collide");
  git(ours, "tag", "-a", "-m", "local object", "gm103-collide", releaseId);
  git(ours, "tag", "gm103-stale", baseId);
  git(other, "tag", "gm103-remote-only"); git(other, "push", "-q", "origin", "refs/tags/gm103-remote-only");
  git(ours, "tag", "gm103-external", baseId);
  // A remote commit on top of ours/main, so the pull is a fast-forward.
  git(ours, "push", "-q", "origin", "main"); git(other, "fetch", "-q", "origin"); git(other, "reset", "-q", "--hard", "origin/main");
  writeFileSync(join(other, "remote.txt"), "remote\n"); git(other, "add", "."); git(other, "commit", "-q", "-m", "GM-103 remote commit");
  git(other, "push", "-q", "origin", "main");
  const pulledId = git(other, "rev-parse", "HEAD");
  await click(byText(".remotes-group .branch-actions button", "Fetch all")); await wait("document.querySelector('dialog[open][aria-labelledby=fetch-title]') && !document.querySelector('#fetch-body [role=status]') && document.querySelector('dialog[open] button[type=submit]')?.disabled===false");
  await click("document.querySelector('dialog[open] button[type=submit]')");
  const fetched = await wait("document.getElementById('fetch-summary')", 60000);
  check("refresh: after a fetch the tag list and history show a tag created meanwhile; remote tags are not fetched",
    fetched && await wait("[...document.querySelectorAll('.tag-group .reference-name')].some(e=>e.textContent==='gm103-external')")
      && await wait(`document.getElementById('history-commit-${baseId}')?.textContent.includes('gm103-external')`)
      && gitMaybe(ours, "show-ref", "--verify", "refs/tags/gm103-remote-only").status !== 0,
    await ev("return (document.querySelector('.fetch-panel')?.textContent??'no fetch panel')+' | tags: '+[...document.querySelectorAll('.tag-group .reference-name')].map(e=>e.textContent).join(',')"));
  git(ours, "tag", "-d", "gm103-external");
  if (!await wait("[...document.querySelectorAll('.sync-group button')].some(b=>b.textContent.startsWith('Pull')&&!b.disabled)"))
    throw Error(`Pull unavailable: ${await ev("return document.querySelector('.sync-group')?.textContent + ' | dialog: ' + (document.querySelector('dialog[open]')?.textContent ?? 'none')")}`);
  await click(byText(".sync-group button", "Pull")); await wait("document.querySelector('dialog[open] #sync-pull-title')");
  if (!await wait("[...document.querySelectorAll('dialog[open] button')].some(b=>b.textContent==='Confirm pull'&&!b.disabled)"))
    throw Error(`Pull not confirmable: ${await ev("return document.querySelector('dialog[open]')?.textContent ?? 'no dialog'")}`);
  await click(byText("dialog[open] button", "Confirm pull"));
  const pulled = await wait("document.querySelector('dialog[open]')?.textContent.includes('Fast-forward completed')", 60000);
  const pullText = await ev("return document.querySelector('dialog[open]')?.textContent ?? 'no dialog'");
  if (!pulled) console.log(`pull dialog: ${pullText}`);
  await click(byText("dialog[open] button", "Done")); await wait("!document.querySelector('dialog[open]')");
  check("refresh: after a pull the history shows the new commit and the tag list drops a tag deleted meanwhile",
    pulled && git(ours, "rev-parse", "HEAD") === pulledId && await wait(`!!document.getElementById('history-commit-${pulledId}')`)
      && await wait("![...document.querySelectorAll('.tag-group .reference-name')].some(e=>e.textContent==='gm103-external')")
      && await wait(`document.getElementById('history-commit-${baseId}')?.textContent.includes('gm103-light')`),
    `pulled=${pulled} head=${git(ours, "rev-parse", "HEAD")} expected=${pulledId} tags=${await ev("return [...document.querySelectorAll('.tag-group .reference-name')].map(e=>e.textContent).join(',')")} row=${await ev(`return document.getElementById('history-commit-${pulledId}')?.textContent ?? 'missing'`)}`);

  // GM-103 publication over HTTP loopback, through the GM-98 transport.
  const bareRefs = () => git(bare, "for-each-ref", "--format=%(refname) %(objectname)");
  const bareTag = name => gitMaybe(bare, "rev-parse", "--verify", "-q", `refs/tags/${name}`).stdout.trim();
  const openTag = async name => {
    await wait("[...document.querySelectorAll('.tag-group button')].some(b=>b.textContent.includes('New tag')&&!b.disabled)");
    await wait(`!!${byText(".tag-group .reference-item", name)}`);
    await clickWhen(byText(".tag-group .reference-item", name)); return wait("document.querySelector('dialog[open] #tag-detail-title')");
  };
  const panel = () => ev("return document.querySelector('dialog[open] .tag-publish-review')?.textContent??''");
  const openPublish = async name => { await openTag(name); await wait("document.getElementById('tag-publish')?.disabled===false"); await click("document.getElementById('tag-publish')"); return wait("document.getElementById('tag-publish-remote')"); };
  const chooseRemote = remote => ev(`const s=document.getElementById('tag-publish-remote');s.value=${JSON.stringify(remote)};s.dispatchEvent(new Event('change',{bubbles:true}));return true`);
  const step = async (id, next) => { await wait(`document.getElementById('${id}')?.disabled===false`); await click(`document.getElementById('${id}')`); return wait(next, 30000); };
  const prepare = async () => { await chooseRemote("loopback"); return step("tag-publish-prepare", "document.getElementById('tag-publish-observe')"); };
  const observe = () => step("tag-publish-observe", "!document.querySelector('dialog[open] .tag-publish-review [aria-busy]') && !document.getElementById('tag-publish-observe')");
  const closeTag = async () => {
    if (await ev("return !!document.getElementById('tag-publish-cancel')")) { await click("document.getElementById('tag-publish-cancel')"); await wait("!document.getElementById('tag-publish-cancel')"); }
    if (await ev("return !!document.querySelector('dialog[open]')")) await click(byText("dialog[open] button", "Close"));
    return wait("!document.querySelector('dialog[open]')");
  };
  const setTheme = async mode => {
    await click(byText(".titlebar button", "Theme")); await wait("document.getElementById('theme-mode')");
    await ev(`const e=document.getElementById('theme-mode');e.value=${JSON.stringify(mode)};e.dispatchEvent(new Event('change',{bubbles:true}))`);
    await wait(`document.documentElement.dataset.theme===${JSON.stringify(mode)}`); await click(byText("dialog[open] button", "Cancel")); await wait("!document.querySelector('dialog[open]')");
  };
  const bareStart = bareRefs(), localStart = refsOf();

  await setTheme("light");
  let requests = httpLog.length;
  await openPublish("gm103-light");
  check("publish: opening the panel selects no remote and contacts no server",
    (await ev("return document.getElementById('tag-publish-remote').value")) === "" && (await ev("return document.getElementById('tag-publish-prepare').disabled")) === true
      && (await ev("return [...document.getElementById('tag-publish-remote').options].map(o=>o.value).sort().join(',')")) === ",loopback,origin"
      && httpLog.length === requests && bareRefs() === bareStart);
  await prepare();
  const prepared = await panel();
  check("publish: local preparation shows tag, type, direct OID, masked URL, remote ref and refspec without contacting the server",
    ["gm103-light", "lightweight", baseId, "loopback", "http://***@127.0.0.1", "refs/tags/gm103-light", `${baseId}:refs/tags/gm103-light`, "not observed yet", "never replaced"].every(x => prepared.includes(x))
      && !prepared.includes(SECRET) && httpLog.length === requests && bareRefs() === bareStart, prepared);
  await shot("gm103-publish-prepared-light");
  await click("document.getElementById('tag-publish-cancel')");
  check("publish: Cancel before observation closes the panel and changes nothing",
    await wait("!document.getElementById('tag-publish-remote') && !!document.querySelector('dialog[open] #tag-detail-title')") && bareRefs() === bareStart && refsOf() === localStart);
  await click("document.getElementById('tag-publish')"); await wait("document.getElementById('tag-publish-remote')");
  await prepare(); await observe();
  const observed = await panel();
  check("publish: explicit observation reads the frozen destination and finds the tag absent",
    observed.includes("The remote tag is absent") && httpLog.length > requests && httpLog.slice(requests).every(r => r.includes("git-upload-pack")) && bareRefs() === bareStart, httpLog.slice(requests).join(" | "));
  await step("tag-publish-validate", "document.getElementById('tag-publish-confirm')");
  await wait("document.activeElement?.id==='tag-publish-cancel'");
  check("publish: the confirmation focuses Cancel and offers no force", (await ev("return document.activeElement?.id")) === "tag-publish-cancel"
    && !(await ev("return [...document.querySelectorAll('dialog[open] button')].some(b=>/force/i.test(b.textContent))")));
  await escape();
  check("publish: Escape cancels the confirmation without pushing",
    await wait("!document.getElementById('tag-publish-confirm') && !!document.querySelector('dialog[open] #tag-detail-title')") && bareRefs() === bareStart);
  await click("document.getElementById('tag-publish')"); await wait("document.getElementById('tag-publish-remote')");
  await prepare(); await observe(); await step("tag-publish-validate", "document.getElementById('tag-publish-confirm')");
  requests = httpLog.length;
  await step("tag-publish-confirm", "document.querySelector('dialog[open] .tag-publish-review')?.textContent.includes('Tag published')");
  const lightLine = `refs/tags/gm103-light ${baseId}`;
  check("publish: the lightweight tag is created with its exact OID and no other remote or local ref changes",
    bareTag("gm103-light") === baseId && bareRefs() === [...bareStart.split("\n"), lightLine].sort().join("\n") && refsOf() === localStart
      && httpLog.slice(requests).some(r => r.includes("git-receive-pack")), bareRefs());
  check("publish: the UI reports the result and keeps the tag list and history decorations",
    await wait("document.querySelector('.titlebar [role=status]')?.textContent.includes('Tag published')")
      && await wait(`document.getElementById('history-commit-${baseId}')?.textContent.includes('gm103-light')`)
      && (await ev("return document.querySelectorAll('.tag-group .reference-name').length")) >= 5);
  await shot("gm103-publish-published-light");
  await closeTag();

  await setTheme("dark");
  const signedId = git(ours, "rev-parse", "refs/tags/gm103-signed");
  await openPublish("gm103-signed"); await prepare(); await observe();
  await step("tag-publish-validate", "document.getElementById('tag-publish-confirm')");
  await shot("gm103-publish-confirm-dark");
  await step("tag-publish-confirm", "document.querySelector('dialog[open] .tag-publish-review')?.textContent.includes('Tag published')");
  const allowed = join(work, "allowed-signers");
  writeFileSync(allowed, `gm103@example.invalid ${readFileSync(`${signingKey}.pub`, "utf8")}`);
  const sameBytes = execFileSync("git", ["-C", bare, "cat-file", "tag", signedId], { env }).equals(execFileSync("git", ["-C", ours, "cat-file", "tag", signedId], { env }));
  check("publish: the signed annotated tag object arrives byte for byte and its signature verifies on the remote",
    signedId !== baseId && bareTag("gm103-signed") === signedId && sameBytes && git(bare, "cat-file", "-t", signedId) === "tag"
      && gitMaybe(bare, "-c", `gpg.ssh.allowedSignersFile=${allowed}`, "tag", "-v", "gm103-signed").status === 0);
  await shot("gm103-publish-published-dark");
  await closeTag();
  await setTheme("light");

  const bareMiddle = bareRefs();
  await openPublish("gm103-light"); await prepare(); await observe();
  check("publish: an identical remote tag is reported as already published, without a confirmation or push",
    (await panel()).includes("Already published") && !(await ev("return !!document.getElementById('tag-publish-validate')")) && bareRefs() === bareMiddle);
  await closeTag();
  const theirs = bareTag("gm103-collide");
  await openPublish("gm103-collide"); await prepare(); await observe();
  const collision = await panel();
  check("publish: a different remote tag object for the same commit is refused, never replaced",
    collision.includes("Publication refused") && collision.includes("different object") && !(await ev("return !!document.getElementById('tag-publish-validate')"))
      && bareTag("gm103-collide") === theirs && theirs !== git(ours, "rev-parse", "refs/tags/gm103-collide"), collision);
  await shot("gm103-publish-collision");
  await closeTag();
  await openPublish("gm103-stale"); await prepare(); await observe(); await step("tag-publish-validate", "document.getElementById('tag-publish-confirm')");
  git(ours, "tag", "-f", "gm103-stale", releaseId);
  await click("document.getElementById('tag-publish-confirm')");
  const refused = await wait("(document.querySelector('dialog[open] .tag-publish-review [role=alert]')?.textContent??document.querySelector('.titlebar [role=status]')?.textContent??'').includes('snapshot stale')");
  check("publish: a confirmation made stale by a moved tag is refused and nothing is pushed",
    refused && bareTag("gm103-stale") === "" && bareRefs() === bareMiddle, await ev("return document.querySelector('.titlebar [role=status]')?.textContent??''"));
  if (await ev("return !!document.querySelector('dialog[open]')")) await closeTag();
  const dom = await ev("return document.documentElement.outerHTML.toLowerCase()");
  check("publish: no credential or Windows user name in the DOM", !dom.includes(SECRET) && !dom.includes(userInfo().username.toLowerCase()));
} catch (error) { console.error(error); results.push({ name: "driver error", ok: false }); }
finally { await finish(); }
console.log(JSON.stringify(results, null, 2));
if (results.some(result => !result.ok)) process.exitCode = 1;
