// GM-79 real-app driver: launches the release GitMiro exe (WebView2), drives it over the DevTools protocol and saves
// screenshots of each theme. It writes the real settings file (%APPDATA%\com.isipharm.gitmiro\settings.json): an
// existing one is copied aside first and put back at the end; a folder it had to create is removed.
// usage: node docs/gm79/e2e-themes.mjs <exe> <workDir> <shotsDir>
import { spawn, execFileSync } from "node:child_process";
import { copyFileSync, existsSync, mkdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { join } from "node:path";

const [exe, work, shots] = process.argv.slice(2);
rmSync(work, { recursive: true, force: true });
mkdirSync(work, { recursive: true });
mkdirSync(shots, { recursive: true });
const settingsDir = join(process.env.APPDATA, "com.isipharm.gitmiro");
const settingsFile = join(settingsDir, "settings.json");
const hadSettingsDir = existsSync(settingsDir);
const backup = join(work, "settings.backup.json");
if (existsSync(settingsFile)) copyFileSync(settingsFile, backup);
writeFileSync(join(work, "empty-gitconfig"), "");

// Fixture: merged branches (graph lanes), a merge conflict in progress, staged, unstaged, added and deleted files.
const repo = join(work, "themes-repo");
mkdirSync(repo);
const git = (...args) => execFileSync("git", ["-C", repo, "-c", "user.name=Seed", "-c", "user.email=seed@example.invalid", ...args], { encoding: "utf8", stdio: ["ignore", "pipe", "ignore"] });
const write = (name, text) => writeFileSync(join(repo, name), text);
git("init", "-q", "-b", "main");
git("config", "core.autocrlf", "false");
git("config", "commit.gpgsign", "false");
write("a.txt", "shared line\n");
for (const name of ["b.txt", "c.txt", "e.txt"]) write(name, `${name} one\n${name} two\n${name} three\n`);
git("add", ".");
git("commit", "-q", "-m", "Initial files");
git("checkout", "-q", "-b", "feature");
for (let i = 1; i <= 2; i++) { write("b.txt", `b.txt one\nfeature ${i}\nb.txt three\n`); git("commit", "-q", "-am", `Feature step ${i}`); }
git("checkout", "-q", "main");
write("c.txt", "c.txt one\nmain change\nc.txt three\n");
git("commit", "-q", "-am", "Main change");
git("merge", "-q", "--no-ff", "feature", "-m", "Merge feature");
git("checkout", "-q", "-b", "other");
write("a.txt", "other side\n");
git("commit", "-q", "-am", "Other side of a.txt");
git("checkout", "-q", "main");
write("a.txt", "main side\n");
git("commit", "-q", "-am", "Main side of a.txt");
try { git("merge", "other"); } catch {} // conflict in a.txt, left in progress
write("c.txt", "c.txt one\nstaged edit\nc.txt three\n");
git("add", "c.txt");
write("b.txt", "b.txt one\nfeature 2\nunstaged edit\n");
write("d.txt", "new file\n");
rmSync(join(repo, "e.txt"));

const README_V108 = readFileSync(new URL("../../tests/fixtures/kotlin-readme-v1.0.8-theme.json", import.meta.url), "utf8");
const README_FIXED = README_V108.replace('"FFFFFFFFF"', '"FFFFFFFF"');
const SAVED_CUSTOM = README_FIXED.replace('"FF42A5F5"', '"FFD6409F"'); // a graph color that is not a default one

const PORT = 9224;
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const results = [];
const check = (name, ok, detail = "") => {
  results.push({ name, ok });
  console.log(`${ok ? "PASS" : "FAIL"}  ${name}${detail ? "  -> " + detail : ""}`);
};

let app, ws, send;
async function launch() {
  app = spawn(exe, [], {
    env: {
      ...process.env,
      WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: `--remote-debugging-port=${PORT}`,
      WEBVIEW2_USER_DATA_FOLDER: join(work, "webview-data"),
      GIT_CONFIG_GLOBAL: join(work, "empty-gitconfig"),
      GIT_CONFIG_NOSYSTEM: "1",
    },
    stdio: "ignore",
  });
  let url;
  for (let i = 0; i < 100 && !url; i++) {
    try {
      url = (await (await fetch(`http://127.0.0.1:${PORT}/json`)).json()).find((t) => t.type === "page")?.webSocketDebuggerUrl;
    } catch {}
    if (!url) await sleep(200);
  }
  ws = new WebSocket(url);
  await new Promise((r) => (ws.onopen = r));
  let nextId = 1;
  const pending = new Map();
  ws.onmessage = (m) => {
    const msg = JSON.parse(m.data);
    if (msg.id && pending.has(msg.id)) { pending.get(msg.id)(msg); pending.delete(msg.id); }
  };
  send = (method, params = {}) => new Promise((resolve) => {
    const id = nextId++;
    pending.set(id, resolve);
    ws.send(JSON.stringify({ id, method, params }));
  });
  await waitFor("document.querySelector('.titlebar') !== null");
}
/** Closes the window as a user would (WM_CLOSE): a killed WebView2 may not have flushed localStorage yet. */
async function quit() {
  ws.close();
  const exited = new Promise((r) => app.once("exit", r));
  try { execFileSync("taskkill", ["/PID", String(app.pid)], { stdio: "ignore" }); } catch {}
  if (await Promise.race([exited.then(() => true), sleep(10000)]) !== true) app.kill();
  await exited;
  await sleep(500);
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
const KEYS = { Enter: [13, "\r"], Escape: [27], Tab: [9], ArrowDown: [40], ArrowUp: [38], Home: [36], a: [65] };
const press = async (name, modifiers = 0) => {
  const [vk, text] = KEYS[name];
  await send("Input.dispatchKeyEvent", { type: "keyDown", key: name, code: name, windowsVirtualKeyCode: vk, modifiers, text });
  await send("Input.dispatchKeyEvent", { type: "keyUp", key: name, code: name, windowsVirtualKeyCode: vk, modifiers });
};
const shot = async (name) => {
  await sleep(250);
  const { result } = await send("Page.captureScreenshot", { format: "png" });
  writeFileSync(join(shots, `${name}.png`), Buffer.from(result.data, "base64"));
};
const css = (name) => ev(`return getComputedStyle(document.documentElement).getPropertyValue(${JSON.stringify(name)}).trim()`);
const base = () => ev("return document.documentElement.dataset.theme");
const active = () => ev("const a=document.activeElement; return a ? (a.id || a.getAttribute('aria-label') || a.textContent.trim()) : null");
const stored = () => (existsSync(settingsFile) ? JSON.parse(readFileSync(settingsFile, "utf8")) : null);
const MODES = ["system", "light", "dark", "dark_blue", "custom"];

async function openThemeDialog() {
  await ev("document.querySelector('.titlebar-button').focus()");
  await press("Enter");
  await waitFor("document.querySelector('.theme-dialog[open]')");
}
/** Picks a theme with the keyboard on the focused <select>, as a user would. */
async function chooseMode(mode) {
  await ev("document.getElementById('theme-mode').focus()");
  await press("Home");
  for (let i = 0; i < MODES.indexOf(mode); i++) await press("ArrowDown");
  return ev("return document.getElementById('theme-mode').value");
}
async function typeJson(text) {
  await ev("document.getElementById('theme-json').focus()");
  await press("a", 2); // Ctrl+A
  await send("Input.insertText", { text });
}
const clickText = (text) => ev(`[...document.querySelectorAll('.theme-dialog button')].find(b=>b.textContent.trim()===${JSON.stringify(text)}).click()`);

async function views(prefix) {
  await ev("document.activeElement?.blur()");
  await shot(`${prefix}-1-history-status`);
  await ev(`document.querySelector('[aria-label="View diff for b.txt"]').click()`);
  await waitFor("document.querySelector('.diff-line.diff-added')");
  await shot(`${prefix}-2-diff`);
  await press("Escape");
  await ev(`document.querySelector('[aria-label="View diff for a.txt"]').click()`);
  await waitFor("document.querySelector('.conflict-preview')");
  await shot(`${prefix}-3-conflict`);
  await press("Escape");
  await waitFor("document.querySelector('.commit-list')");
}
async function saveTheme(mode) {
  await openThemeDialog();
  check(`${mode}: keyboard reaches the option`, (await chooseMode(mode)) === mode);
  await clickText("Save");
  await waitFor("!document.querySelector('.theme-dialog')");
  check(`${mode}: saved as version 2`, stored()?.version === 2 && stored()?.theme === mode, JSON.stringify(stored()));
}

try {
  // 1. A version 1 file (GM-77) keeps its choice and is not rewritten by loading.
  mkdirSync(settingsDir, { recursive: true });
  const v1 = '{\n  "theme": "light",\n  "version": 1\n}\n';
  writeFileSync(settingsFile, v1);
  await launch();
  check("v1 light is applied at startup", (await base()) === "light");
  check("loading leaves the v1 file untouched", readFileSync(settingsFile, "utf8") === v1);

  // 2. Recent repositories (WebView localStorage) and the fixture repository.
  await ev(`localStorage.setItem('gitmiro.recentRepositories', JSON.stringify([${JSON.stringify(repo)}, "C:\\\\gm79\\\\kept-recent"]))`);
  await send("Page.reload");
  await waitFor("document.querySelector('.recent-repository')");
  await ev("document.querySelector('.recent-repository').click()");
  check("fixture repository opens", await waitFor("document.querySelector('.commit-list li')"));
  check("graph uses the default Kotlin colors", (await ev("return document.querySelector('.commit-graph circle, .commit-graph rect').getAttribute('fill')")) === "#42a5f5");

  // 3. Light, Dark, Dark Blue: saved through the dialog, applied at once, screenshots of every view.
  await views("light");
  await saveTheme("dark");
  check("dark applies without restart", (await base()) === "dark" && (await css("--surface")) === "#14151a");
  await views("dark");
  await saveTheme("dark_blue");
  check("Save returns the focus to the Theme button", (await active()) === "Theme");
  check("dark blue surfaces are the Kotlin ones", (await css("--surface-window")) === "#10161e" && (await css("--surface")) === "#1d2630");
  await views("dark-blue");

  // 4. Custom: the README v1.0.8 example verbatim is refused and changes nothing.
  const before = readFileSync(settingsFile, "utf8");
  await openThemeDialog();
  await chooseMode("custom");
  await typeJson(README_V108);
  await clickText("Preview");
  check("README v1.0.8 verbatim: error names onPrimary", await waitFor("document.getElementById('theme-errors')?.textContent.includes('onPrimary')"));
  check("refused theme keeps the current colors", (await css("--surface")) === "#1d2630");
  await clickText("Save");
  await sleep(300);
  check("refused theme is not saved", readFileSync(settingsFile, "utf8") === before);
  await shot("custom-0-dialog-error");
  // An injection attempt is refused the same way.
  await typeJson(README_FIXED.replace('"FFe7f2d3"', '"FFe7f2d3; background-image: url(https://example.invalid/x)"'));
  await clickText("Preview");
  check("CSS injection attempt is refused", await waitFor("document.getElementById('theme-errors')?.textContent.includes('\"background\" must be 8')"));
  check("no injected background reached the page", (await ev("return getComputedStyle(document.body).backgroundImage")) === "none");

  // Valid theme: preview, then Escape restores the saved theme.
  await typeJson(README_FIXED);
  await clickText("Preview");
  check("preview applies the custom theme", await waitFor("getComputedStyle(document.documentElement).getPropertyValue('--surface-window').trim() === '#e7f2d3'"));
  check("custom isLight gives the light base", (await base()) === "light");
  await shot("custom-1-dialog-preview");
  await press("Escape");
  check("Escape cancels the preview", await waitFor("getComputedStyle(document.documentElement).getPropertyValue('--surface').trim() === '#1d2630'"));
  check("cancel saves nothing", readFileSync(settingsFile, "utf8") === before);

  // Save it, then a restart keeps it.
  await openThemeDialog();
  await chooseMode("custom");
  await typeJson(SAVED_CUSTOM);
  await clickText("Save");
  await waitFor("!document.querySelector('.theme-dialog')");
  check("custom saved with the Kotlin keys", stored()?.theme === "custom" && stored()?.custom_theme?.onBackground === "FF141F00");
  check("graph uses the theme graphColors", (await ev("return document.querySelector('.commit-graph circle, .commit-graph rect').getAttribute('fill')")) === "#d6409f");
  await views("custom");
  await quit();

  await launch();
  check("custom theme survives a restart", (await css("--surface-window")) === "#e7f2d3");
  const recents = await ev("return localStorage.getItem('gitmiro.recentRepositories')");
  // Opening adds Git's forward-slash spelling of the path next to the seeded one (exact-string dedupe, not GM-79).
  const kept = JSON.parse(recents ?? "[]");
  check("recent repositories survive the restart", [repo, "C:\\gm79\\kept-recent"].every((path) => kept.includes(path)), recents);

  // 5. System follows an OS change while running (emulated prefers-color-scheme).
  await ev("document.querySelector('.recent-repository').click()");
  await waitFor("document.querySelector('.commit-list li')");
  await saveTheme("system");
  for (const scheme of ["light", "dark", "light"]) {
    await send("Emulation.setEmulatedMedia", { features: [{ name: "prefers-color-scheme", value: scheme }] });
    check(`system follows the OS: ${scheme}`, await waitFor(`document.documentElement.dataset.theme === '${scheme}'`));
  }
  check("system leaves no Kotlin color on <html>", (await ev("return [...document.documentElement.style].filter(n => n.startsWith('--')).length")) === 0);

  // 6. Keyboard: the dialog opens on the select and Tab stays inside the modal.
  await openThemeDialog();
  check("dialog opens with the focus on the theme select", (await active()) === "theme-mode");
  const order = [];
  for (let i = 0; i < 3; i++) { await press("Tab"); order.push(await active()); }
  check("Tab moves to Cancel then Save", order[0] === "Cancel" && order[1] === "Save", order.slice(0, 2).join(" > "));
  await shot("system-dialog");
  await press("Escape");
  check("Escape closes the dialog and returns the focus", await waitFor("!document.querySelector('.theme-dialog')") && (await active()) === "Theme");
  await quit();
} catch (error) {
  check("driver", false, error.message);
  try { await quit(); } catch {}
} finally {
  if (existsSync(backup)) copyFileSync(backup, settingsFile);
  else if (!hadSettingsDir) rmSync(settingsDir, { recursive: true, force: true });
}
const failed = results.filter((r) => !r.ok).length;
console.log(`\n${results.length - failed}/${results.length} passed`);
process.exit(failed ? 1 : 0);
