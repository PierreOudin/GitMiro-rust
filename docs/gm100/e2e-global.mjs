// GM-100 release E2E: rerun the 14 stable GM-99 checks, then verify signed and unsigned pull policy in the real app.
// Every repository, signing key and WebView2 profile is disposable. Git transport stays on HTTP loopback.
// Usage: node docs/gm100/e2e-global.mjs <release-exe> <shotsDir>
import { spawn, execFile, execFileSync, spawnSync } from "node:child_process";
import { promisify } from "node:util";
import { existsSync, mkdirSync, readFileSync, statSync, writeFileSync } from "node:fs";
import { createServer } from "node:http";
import { createServer as createNetServer } from "node:net";
import { join } from "node:path";
import { createWorkDir } from "../gm89/e2e-workdir.mjs";

const args = process.argv.slice(2);
if (args.length !== 2 || !existsSync(args[0]) || !statSync(args[0]).isFile()) {
  console.error("usage: node docs/gm100/e2e-global.mjs <release-exe> <shotsDir>");
  process.exit(2);
}
const [exe, shots] = args;
mkdirSync(shots, { recursive: true });
const fixture = createWorkDir();
const { work, gitConfig, webviewData, cleanup } = fixture;
process.once("exit", cleanup);
if (process.env.GM100_SKIP_GM99 !== "1") {
  const baseline = spawnSync(process.execPath, ["docs/gm99/e2e-sync.mjs", exe, shots], { stdio: "inherit" });
  if (baseline.status !== 0) process.exit(baseline.status ?? 1);
}

const env = { ...process.env, GIT_CONFIG_GLOBAL: gitConfig, GIT_CONFIG_NOSYSTEM: "1", GIT_TERMINAL_PROMPT: "0" };
delete env.GIT_ASKPASS;
const run = (cwd, ...argv) => execFileSync("git", ["-C", cwd, ...argv], { encoding: "utf8", env, stdio: ["pipe", "pipe", "pipe"] });
const runAsync = promisify(execFile);
const runNetwork = async (cwd, ...argv) => (await runAsync("git", ["-C", cwd, ...argv], { encoding: "utf8", env, maxBuffer: 16 * 1024 * 1024 })).stdout;
const seed = join(work, "seed"), bare = join(work, "remote.git"), ours = join(work, "ours"), other = join(work, "other");
mkdirSync(seed);
run(seed, "init", "-q", "-b", "main");
for (const [key, value] of [["user.name", "GM-100 Signature Test"], ["user.email", "gm100-signature@example.invalid"], ["commit.gpgsign", "false"]]) run(seed, "config", key, value);
writeFileSync(join(seed, "base.txt"), "base\n"); run(seed, "add", "."); run(seed, "commit", "-q", "-m", "Base");
run(work, "clone", "-q", "--bare", seed, bare); run(work, "clone", "-q", bare, ours); run(work, "clone", "-q", bare, other);
for (const repo of [ours, other]) for (const [key, value] of [["user.name", "GM-100 Signature Test"], ["user.email", "gm100-signature@example.invalid"], ["commit.gpgsign", "false"]]) run(repo, "config", key, value);
run(bare, "config", "http.receivepack", "true");
const httpBackend = join(execFileSync("git", ["--exec-path"], { encoding: "utf8" }).trim(), process.platform === "win32" ? "git-http-backend.exe" : "git-http-backend");
if (!existsSync(httpBackend)) throw Error(`git-http-backend not found at ${httpBackend}`);
let port = 0, uploadPackRequests = 0;
const server = createServer((req, res) => {
  const uri = new URL(req.url, "http://127.0.0.1");
  console.log(`signature-http ${req.method} ${uri.pathname}`);
  if (uri.pathname.includes("git-upload-pack")) uploadPackRequests++;
  const child = spawn(httpBackend, [], { cwd: work, env: {
    ...env, GIT_PROJECT_ROOT: work, GIT_HTTP_EXPORT_ALL: "1", PATH_INFO: decodeURIComponent(uri.pathname),
    QUERY_STRING: uri.search.slice(1), REQUEST_METHOD: req.method ?? "GET", CONTENT_TYPE: String(req.headers["content-type"] ?? ""),
    CONTENT_LENGTH: String(req.headers["content-length"] ?? "0"), REMOTE_ADDR: "127.0.0.1", REMOTE_USER: "",
    SERVER_NAME: "127.0.0.1", SERVER_PORT: String(port), SERVER_PROTOCOL: "HTTP/1.1", GATEWAY_INTERFACE: "CGI/1.1",
    SCRIPT_NAME: "", SCRIPT_FILENAME: httpBackend, HTTP_GIT_PROTOCOL: String(req.headers["git-protocol"] ?? "")
  }, stdio: ["pipe", "pipe", "pipe"] });
  const chunks = []; let stderr = "";
  child.stdout.on("data", chunk => chunks.push(chunk)); child.stderr.on("data", chunk => stderr += chunk);
  child.on("error", error => { if (!res.headersSent) res.writeHead(500); res.end(String(error)); });
  child.on("close", code => {
    if (res.writableEnded) return;
    const output = Buffer.concat(chunks), separator = output.indexOf("\r\n\r\n");
    if (separator < 0) { res.writeHead(500); res.end(stderr || `git-http-backend exited ${code} without CGI headers`); return; }
    const headers = {}; let status = 200;
    for (const line of output.subarray(0, separator).toString("latin1").split("\r\n")) {
      const split = line.indexOf(":"); if (split < 0) continue;
      const key = line.slice(0, split).trim(), value = line.slice(split + 1).trim();
      if (key.toLowerCase() === "status") status = Number.parseInt(value, 10) || 500; else headers[key] = value;
    }
    res.writeHead(status, headers); res.end(output.subarray(separator + 4));
  });
  req.pipe(child.stdin);
});

let app, ws, send;
const results = [];
const check = (name, ok, detail = "") => { results.push({ name, ok }); console.log(`${ok ? "PASS" : "FAIL"} ${name}${detail ? ` -> ${detail}` : ""}`); };
const sleep = ms => new Promise(resolve => setTimeout(resolve, ms));
const wait = async (expression, timeout = 20000) => {
  for (const end = Date.now() + timeout; Date.now() < end; await sleep(100)) if (await evaluate(`return !!(${expression})`)) return true;
  return false;
};
const evaluate = async code => {
  const response = await send("Runtime.evaluate", { expression: `(async()=>{${code}})()`, awaitPromise: true, returnByValue: true });
  if (response.result.exceptionDetails) throw Error(response.result.exceptionDetails.exception?.description);
  return response.result.result.value;
};
const button = (scope, label) => `[...document.querySelectorAll(${JSON.stringify(scope + " button")})].find(b=>b.textContent.trim().startsWith(${JSON.stringify(label)}))`;
const click = selector => evaluate(`const e=${selector}; if(!e) throw Error('missing target'); e.click(); return true`);
const text = selector => evaluate(`return document.querySelector(${JSON.stringify(selector)})?.textContent??null`);
const repoId = repo => run(repo, "rev-parse", "HEAD").trim();
const bareId = () => run(bare, "rev-parse", "refs/heads/main").trim();
const key = join(work, "ssh-signing-key"), allowed = join(work, "allowed-signers");

try {
  await new Promise((resolve, reject) => { server.once("error", reject); server.listen(0, "127.0.0.1", () => { port = server.address().port; resolve(); }); });
  const remoteUrl = `http://127.0.0.1:${port}/remote.git`;
  for (const repo of [ours, other]) run(repo, "remote", "set-url", "origin", remoteUrl);
  run(ours, "config", "gpg.format", "ssh"); run(ours, "config", "gpg.ssh.allowedSignersFile", allowed); run(ours, "config", "merge.verifySignatures", "true");
  execFileSync("ssh-keygen", ["-q", "-t", "ed25519", "-N", "", "-C", "gm100-signature@example.invalid", "-f", key], { stdio: "ignore" });
  const [keyType, publicKey] = readFileSync(`${key}.pub`, "utf8").trim().split(/\s+/);
  writeFileSync(allowed, `gm100-signature@example.invalid namespaces="git" ${keyType} ${publicKey}\n`);
  run(other, "config", "gpg.format", "ssh"); run(other, "config", "user.signingkey", key);
  run(other, "config", "gpg.ssh.allowedSignersFile", allowed); run(other, "config", "commit.gpgsign", "true");
  writeFileSync(join(other, "signed.txt"), "signed upstream\n"); run(other, "add", "."); run(other, "commit", "-q", "-S", "-m", "Signed upstream");
  const signedId = repoId(other);
  const signature = spawnSync("git", ["-C", other, "verify-commit", "--raw", signedId], { encoding: "utf8", env });
  const signatureAccepted = signature.status === 0 && /Good "git" signature/.test(`${signature.stdout}\n${signature.stderr}`);
  await runNetwork(other, "push", "-q", "origin", "main");

  const debugPort = await new Promise(resolve => {
    const probe = createNetServer().listen(0, "127.0.0.1", () => { const p = probe.address().port; probe.close(() => resolve(p)); });
  });
  app = spawn(exe, [], { env: { ...env, WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: `--remote-debugging-port=${debugPort}`, WEBVIEW2_USER_DATA_FOLDER: webviewData }, stdio: "ignore" });
  let socketUrl;
  for (let i = 0; i < 100 && !socketUrl; i++) {
    try { socketUrl = (await (await fetch(`http://127.0.0.1:${debugPort}/json`)).json()).find(page => page.type === "page")?.webSocketDebuggerUrl; } catch {}
    if (!socketUrl) await sleep(200);
  }
  if (!socketUrl) throw Error("No WebView2 DevTools page");
  ws = new WebSocket(socketUrl);
  await new Promise((resolve, reject) => { ws.onopen = resolve; ws.onerror = () => reject(Error("DevTools connect failed")); });
  let sequence = 1; const pending = new Map();
  ws.onmessage = message => { const response = JSON.parse(message.data); if (response.id && pending.has(response.id)) { pending.get(response.id)(response); pending.delete(response.id); } };
  send = (method, params = {}) => new Promise(resolve => { const id = sequence++; pending.set(id, resolve); ws.send(JSON.stringify({ id, method, params })); });
  await send("Runtime.enable"); await send("Page.enable");
  check("Git recognizes the actual SSH signature", signatureAccepted);
  check("Release app opens isolated signed-pull fixture", await wait("document.querySelector('.titlebar')!==null"));
  await evaluate(`localStorage.setItem('gitmiro.recentRepositories',JSON.stringify([${JSON.stringify(ours)}]))`);
  await send("Page.reload"); await wait("document.querySelector('.recent-repository')"); await click("document.querySelector('.recent-repository')");
  check("sync actions load for signed-pull fixture", await wait("document.querySelector('.sync-group button')"), await text(".sync-group"));
  await send("Input.dispatchKeyEvent", { type: "keyDown", key: "u", code: "KeyU", windowsVirtualKeyCode: 85, modifiers: 2 });
  await send("Input.dispatchKeyEvent", { type: "keyUp", key: "u", code: "KeyU", windowsVirtualKeyCode: 85, modifiers: 2 });
  check("pull dialog opens from Ctrl+U", await wait("document.querySelector('dialog[open] #sync-pull-title')"), await text("dialog[open]"));
  await wait("[...document.querySelectorAll('dialog[open] button')].some(b=>b.textContent.trim().startsWith('Confirm pull')&&!b.disabled)");
  await click(button("dialog[open]", "Confirm pull"));
  check("Pull requests reconfirmation for newer signed OID", await wait("document.querySelector('dialog[open]')?.textContent.includes('Remote branch advanced since the preview')"), await text("dialog[open]"));
  const readsBeforeConfirm = uploadPackRequests;
  check("D4 preview required one upload-pack observation", readsBeforeConfirm > 0);
  await wait("[...document.querySelectorAll('dialog[open] button')].some(b=>b.textContent.trim().startsWith('Confirm updated upstream')&&!b.disabled)");
  if (!(await text("dialog[open]")).includes("Confirm updated upstream")) throw Error(`Updated upstream button absent; dialog: ${await text("dialog[open]")}`);
  await click(button("dialog[open]", "Confirm updated upstream"));
  check("reconfirmed pull accepts real SSH signature and reaches exact OID", await wait("document.querySelector('dialog[open]')?.textContent.includes('Fast-forward completed')") && repoId(ours) === signedId && bareId() === signedId, `local=${repoId(ours)} remote=${bareId()} expected=${signedId}`);
  check("D4 confirmation performs no second fetch", uploadPackRequests === readsBeforeConfirm, `upload-pack requests=${readsBeforeConfirm}->${uploadPackRequests}`);

  run(other, "config", "commit.gpgsign", "false");
  writeFileSync(join(other, "unsigned.txt"), "unsigned upstream\n"); run(other, "add", "."); run(other, "commit", "-q", "-m", "Unsigned upstream");
  const unsignedId = repoId(other); await runNetwork(other, "push", "-q", "origin", "main");
  if (await evaluate("return !!document.querySelector('dialog[open]')")) {
    await send("Input.dispatchKeyEvent", { type: "keyDown", key: "Escape", code: "Escape", windowsVirtualKeyCode: 27 });
    await send("Input.dispatchKeyEvent", { type: "keyUp", key: "Escape", code: "Escape", windowsVirtualKeyCode: 27 });
    await wait("!document.querySelector('dialog[open]')");
  }
  await send("Input.dispatchKeyEvent", { type: "keyDown", key: "u", code: "KeyU", windowsVirtualKeyCode: 85, modifiers: 2 });
  await send("Input.dispatchKeyEvent", { type: "keyUp", key: "u", code: "KeyU", windowsVirtualKeyCode: 85, modifiers: 2 });
  await wait("document.querySelector('dialog[open] #sync-pull-title')");
  await wait("[...document.querySelectorAll('dialog[open] button')].some(b=>b.textContent.trim().startsWith('Confirm pull')&&!b.disabled)");
  await click(button("dialog[open]", "Confirm pull"));
  await wait("document.querySelector('dialog[open]')?.textContent.includes('Remote branch advanced since the preview')");
  await wait("[...document.querySelectorAll('dialog[open] button')].some(b=>b.textContent.trim().startsWith('Confirm updated upstream')&&!b.disabled)");
  await click(button("dialog[open]", "Confirm updated upstream"));
  check("active signature policy still refuses unsigned upstream", await wait("document.querySelector('dialog[open]')?.textContent.includes('Pull refused by a safety check')") && repoId(ours) === signedId && bareId() === unsignedId, `local=${repoId(ours)} remote=${bareId()} dialog=${await text("dialog[open]")}`);

  await send("Input.dispatchKeyEvent", { type: "keyDown", key: "Escape", code: "Escape", windowsVirtualKeyCode: 27 });
  await send("Input.dispatchKeyEvent", { type: "keyUp", key: "Escape", code: "Escape", windowsVirtualKeyCode: 27 });
  await wait("!document.querySelector('dialog[open]')");
  run(ours, "switch", "-c", "gm100-publication");
  writeFileSync(join(ours, "publication.txt"), "explicit publication\n"); run(ours, "add", "."); run(ours, "commit", "-q", "-m", "Publish without upstream");
  const publicationId = repoId(ours), publicationRef = "refs/heads/gm100-publication";
  await send("Page.reload"); await wait("document.querySelector('.recent-repository')"); await click("document.querySelector('.recent-repository')");
  await wait("document.querySelector('.sync-group button')");
  check("publication fixture has no upstream", spawnSync("git", ["-C", ours, "config", "--get", "branch.gm100-publication.remote"], { encoding: "utf8", env }).status !== 0);
  const ctrlP = async () => {
    await send("Input.dispatchKeyEvent", { type: "keyDown", key: "p", code: "KeyP", windowsVirtualKeyCode: 80, modifiers: 2 });
    await send("Input.dispatchKeyEvent", { type: "keyUp", key: "p", code: "KeyP", windowsVirtualKeyCode: 80, modifiers: 2 });
    await wait("document.querySelector('dialog[open] #sync-push-title')");
  };
  const selectPublication = async destination => evaluate(`const r=document.querySelector('#sync-remote');Object.getOwnPropertyDescriptor(HTMLSelectElement.prototype,'value').set.call(r,'origin');r.dispatchEvent(new Event('change',{bubbles:true}));const d=document.querySelector('#sync-destination');Object.getOwnPropertyDescriptor(HTMLInputElement.prototype,'value').set.call(d,${JSON.stringify(destination)});d.dispatchEvent(new Event('input',{bubbles:true}));return true`);
  const preparePublication = async () => {
    await wait("[...document.querySelectorAll('dialog[open] button')].some(b=>b.textContent.trim().startsWith('Prepare preview')&&!b.disabled)");
    await click(button("dialog[open]", "Prepare preview"));
    await wait("document.querySelector('dialog[open]')?.textContent.includes('Local source')");
    await click(button("dialog[open]", "Observe remote…"));
    await wait("[...document.querySelectorAll('dialog[open] button')].some(b=>b.textContent.trim().startsWith('Validate confirmation')&&!b.disabled)");
    await click(button("dialog[open]", "Validate confirmation"));
    await wait("document.querySelector('dialog[open]')?.textContent.includes('Review the final report')");
    await click(button("dialog[open]", "Confirm push"));
  };
  await ctrlP(); await selectPublication("gm100-publication");
  check("publication defaults to no upstream", await evaluate("return document.querySelector('.amend-option input')?.checked===false"));
  await preparePublication();
  await wait("document.querySelector('dialog[open]')?.textContent.includes('Remote result:')");
  const publishedRemoteId = run(bare, "rev-parse", publicationRef).trim();
  check("explicit publication writes only chosen branch without upstream", await wait("document.querySelector('dialog[open]')?.textContent.includes('published')") && publishedRemoteId === publicationId && spawnSync("git", ["-C", ours, "config", "--get", "branch.gm100-publication.remote"], { encoding: "utf8", env }).status !== 0, `local=${publicationId} remote=${publishedRemoteId}`);
  if (await evaluate("return !!document.querySelector('dialog[open]')")) await click(button("dialog[open]", "Done"));

  run(ours, "switch", "-c", "gm100-publication-upstream");
  writeFileSync(join(ours, "publication-upstream.txt"), "explicit publication with opt-in upstream\n"); run(ours, "add", "."); run(ours, "commit", "-q", "-m", "Publish with upstream opt-in");
  const upstreamPublicationId = repoId(ours), upstreamPublicationRef = "refs/heads/gm100-publication-upstream";
  await send("Page.reload"); await wait("document.querySelector('.recent-repository')"); await click("document.querySelector('.recent-repository')"); await wait("document.querySelector('.sync-group button')");
  await ctrlP(); await selectPublication("gm100-publication-upstream");
  await click("document.querySelector('.amend-option input')");
  check("upstream setting is opt-in", await evaluate("return document.querySelector('.amend-option input')?.checked===true"));
  await preparePublication();
  await wait("document.querySelector('dialog[open]')?.textContent.includes('Remote result:')");
  const upstream = run(ours, "rev-parse", "--abbrev-ref", "--symbolic-full-name", "@{upstream}").trim();
  check("opt-in configures upstream after successful publication", await wait("document.querySelector('dialog[open]')?.textContent.includes('published')") && upstream === "origin/gm100-publication-upstream" && run(bare, "rev-parse", upstreamPublicationRef).trim() === upstreamPublicationId, `upstream=${upstream} remote=${run(bare, "rev-parse", upstreamPublicationRef).trim()}`);
  const dom = await evaluate("return document.documentElement.outerHTML");
  check("DOM contains no private signing key or credentials", !dom.includes("BEGIN OPENSSH PRIVATE KEY") && !dom.includes("s3cr3t"));
} catch (error) {
  check("GM-100 global signed-pull E2E completed", false, String(error?.stack ?? error));
} finally {
  ws?.close();
  if (app?.pid) { try { execFileSync("taskkill", ["/T", "/F", "/PID", String(app.pid)], { stdio: "ignore" }); } catch {} }
  await new Promise(resolve => server.close(resolve));
  try { cleanup(); } catch (error) { console.log(`fixture cleanup deferred: ${error.message}`); }
}
const failed = results.filter(result => !result.ok);
console.log(`${results.length - failed.length}/${results.length} GM-100 signature checks passed; temporary fixture removed`);
process.exit(failed.length ? 1 : 0);
