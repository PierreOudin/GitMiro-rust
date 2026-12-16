// Partial GM-103 Windows E2E for local tag UI. Run against a real Tauri Release executable.
// Repositories and WebView2 profile live in an isolated temporary folder. CDP uses loopback; Git operations are local.
// Usage: node docs/gm103/e2e-tags.mjs <release-exe> <shotsDir>
import { spawn, execFileSync, spawnSync } from "node:child_process";
import { existsSync, mkdirSync, statSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { createWorkDir } from "../gm89/e2e-workdir.mjs";

const args = process.argv.slice(2);
if (args.length !== 2 || !existsSync(args[0]) || !statSync(args[0]).isFile()) {
  console.error("usage: node docs/gm103/e2e-tags.mjs <release-exe> <shotsDir>");
  process.exit(2);
}
const [exe, shots] = args;
mkdirSync(shots, { recursive: true });
const fixture = createWorkDir();
const { work, gitConfig, webviewData, cleanup } = fixture;
process.once("exit", cleanup);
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
const baseId = git(ours, "rev-parse", "HEAD");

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
const byText = (scope, text) => `([...document.querySelectorAll(${JSON.stringify(scope)} )].find(e=>e.textContent.trim().startsWith(${JSON.stringify(text)})))`;
const shot = async name => { await sleep(250); const result = await cdp("Page.captureScreenshot", { format: "png" }); writeFileSync(join(shots, name + ".png"), Buffer.from(result.result.data, "base64")); };
const results = [];
const check = (name, ok, detail = "") => { results.push({ name, ok }); console.log(`${ok ? "PASS" : "FAIL"} ${name}${detail ? ` -> ${detail}` : ""}`); };
async function finish() { ws?.close(); if (app?.pid) { try { execFileSync("taskkill", ["/T", "/F", "/PID", String(app.pid)], { stdio: "ignore" }); } catch {} } }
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

  await click(byText(".tag-group .reference-item", "gm103-local")); await wait("document.querySelector('dialog[open] #tag-detail-title')");
  await click(byText("dialog[open] button", "Show commit in history"));
  check("navigation selects exact commit without checking out", await wait(`document.getElementById('history-commit-${baseId}')?.getAttribute('aria-current')==='true'`) && git(ours, "symbolic-ref", "--short", "HEAD") === "main");
  await click(byText(".tag-group .reference-item", "gm103-local")); await wait("document.querySelector('dialog[open] #tag-detail-title')");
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
  check("confirmed delete removes only selected local ref", await wait("!document.querySelector('.tag-group .reference-name')") && gitMaybe(ours, "show-ref", "--verify", "refs/tags/gm103-local").status !== 0);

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
} catch (error) { console.error(error); results.push({ name: "driver error", ok: false }); }
finally { await finish(); }
console.log(JSON.stringify(results, null, 2));
if (results.some(result => !result.ok)) process.exitCode = 1;
