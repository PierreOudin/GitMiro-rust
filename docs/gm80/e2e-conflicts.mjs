// GM-80 real-app driver: launches the release GitMiro exe (WebView2), resolves conflicts block by block over the
// DevTools protocol with real key events, and checks the files and the index with Git after every step. It switches
// themes through the Theme dialog, which writes the real settings file (%APPDATA%\com.isipharm.gitmiro\settings.json):
// an existing one is copied aside first and put back at the end; a folder it had to create is removed.
// usage: node docs/gm80/e2e-conflicts.mjs <exe> <workDir> <shotsDir>
import { spawn, execFileSync } from "node:child_process";
import { copyFileSync, existsSync, mkdirSync, readdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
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

// Fixture: four files in conflict in one merge, and a neighbour no side changes.
const repo = join(work, "conflicts-repo");
mkdirSync(repo);
const git = (...args) => execFileSync("git", ["-C", repo, "-c", "user.name=Seed", "-c", "user.email=seed@example.invalid", ...args], { encoding: "utf8", stdio: ["ignore", "pipe", "ignore"] });
const write = (name, text) => writeFileSync(join(repo, name), text);
const read = (name) => readFileSync(join(repo, name), "utf8");
const GREEK = ["alpha", "beta", "gamma", "delta", "epsilon", "zeta", "eta", "theta", "iota", "kappa"];
const lines = (changes) => GREEK.map((word) => (changes.includes(word) ? `${word} (${changes.side})` : word)).join("\n") + "\n";
const side = (name, words) => Object.assign([...words], { side: name });
git("init", "-q", "-b", "main");
git("config", "core.autocrlf", "false");
git("config", "commit.gpgsign", "false");
write("conflict.txt", lines([]));
write("second.txt", "one\ntwo\nthree\n");
write("external.txt", lines([]));
write("edited.txt", lines([]));
write("keep.txt", "neighbour\n");
git("add", ".");
git("commit", "-q", "-m", "Base");
git("checkout", "-q", "-b", "incoming");
write("conflict.txt", lines(side("incoming", ["beta", "zeta", "kappa"])));
write("second.txt", "one\ntwo (incoming)\nthree\n");
write("external.txt", lines(side("incoming", ["beta", "kappa"])));
write("edited.txt", lines(side("incoming", ["beta", "kappa"])));
git("commit", "-q", "-am", "Incoming side");
git("checkout", "-q", "main");
write("conflict.txt", lines(side("current", ["beta", "zeta", "kappa"])));
write("second.txt", "one\ntwo (current)\nthree\n");
write("external.txt", lines(side("current", ["beta", "kappa"])));
write("edited.txt", lines(side("current", ["beta", "kappa"])));
git("commit", "-q", "-am", "Current side");
try { git("merge", "incoming"); } catch {} // four conflicts, left in progress
// edited.txt is partly fixed by hand before GitMiro starts: some markers kept, personal text, a byte that is not UTF-8.
const handEdited = Buffer.concat([
  Buffer.from(read("edited.txt").split("=======")[0]),
  Buffer.from("my fix typed in another editor before opening GitMiro, caf"), Buffer.from([0xe9]), Buffer.from("\n>>>>>>> incoming\n"),
]);
writeFileSync(join(repo, "edited.txt"), handEdited);

const stages = (name) => git("ls-files", "--stage", "--", name).trim();
const snapshot = (name) => ({ file: read(name), stages: stages(name), lock: existsSync(join(repo, ".git", "index.lock")) });
const same = (left, right) => JSON.stringify(left) === JSON.stringify(right);
// The documented restoration procedure: complete backups (a .txt description) of `name`, oldest first.
const backupDir = () => git("rev-parse", "--path-format=absolute", "--git-path", "gitmiro/conflict-backups").trim();
const backupsOf = (name) => {
  if (!existsSync(backupDir())) return [];
  return readdirSync(backupDir()).filter((file) => file.endsWith(".txt")).sort()
    .map((file) => Object.fromEntries(readFileSync(join(backupDir(), file), "utf8").trim().split("\n").map((line) => [line.slice(0, line.indexOf(" ")), line.slice(line.indexOf(" ") + 1)])))
    .filter((description) => description["path-hex"] === Buffer.from(name).toString("hex"));
};
/** Checks the backup's integrity with `git hash-object --no-filters`, then copies its bytes to a temporary file. */
const restoreBackup = (description, to) => {
  const original = join(backupDir(), `${description.id}.orig`);
  if (git("hash-object", "--no-filters", original).trim() !== description.object) throw new Error("backup integrity");
  copyFileSync(original, to);
  return readFileSync(to);
};

const README_V108 = readFileSync(new URL("../../tests/fixtures/kotlin-readme-v1.0.8-theme.json", import.meta.url), "utf8");
const CUSTOM = README_V108.replace('"FFFFFFFFF"', '"FFFFFFFF"');

const PORT = 9225;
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
    if (msg.method === "Runtime.exceptionThrown") console.log("PAGE EXCEPTION", msg.params.exceptionDetails.exception?.description);
    if (msg.method === "Runtime.consoleAPICalled" && msg.params.type === "error") console.log("PAGE ERROR", msg.params.args.map((a) => a.value ?? a.description).join(" ").slice(0, 600));
  };
  send = (method, params = {}) => new Promise((resolve) => {
    const id = nextId++;
    pending.set(id, resolve);
    ws.send(JSON.stringify({ id, method, params }));
  });
  await send("Runtime.enable");
  await waitFor("document.querySelector('.titlebar') !== null");
}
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
const KEYS = { Enter: [13, "\r"], Escape: [27], Tab: [9], Space: [32, " "], ArrowDown: [40], Home: [36], a: [65], End: [35] };
const press = async (name, modifiers = 0) => {
  const [vk, text] = KEYS[name];
  const key = name === "Space" ? " " : name;
  await send("Input.dispatchKeyEvent", { type: "keyDown", key, code: name, windowsVirtualKeyCode: vk, modifiers, text });
  await send("Input.dispatchKeyEvent", { type: "keyUp", key, code: name, windowsVirtualKeyCode: vk, modifiers });
};
const shot = async (name) => {
  await sleep(300);
  const { result } = await send("Page.captureScreenshot", { format: "png" });
  writeFileSync(join(shots, `${name}.png`), Buffer.from(result.data, "base64"));
};
const active = () => ev("const a=document.activeElement; return a ? (a.id || a.getAttribute('aria-label') || a.textContent.trim()) : null");
const text = (selector) => ev(`return document.querySelector(${JSON.stringify(selector)})?.textContent ?? null`);
/** The button `label` of block `block` (1-based). */
const blockButton = (block, label) => `[...document.querySelectorAll('.conflict-block')[${block - 1}].querySelectorAll('.conflict-block-actions button')].find(b => b.textContent.trim() === ${JSON.stringify(label)})`;
const button = (label) => `[...document.querySelectorAll('button')].find(b => b.textContent.trim() === ${JSON.stringify(label)})`;
const previewText = () => ev("return [...document.querySelectorAll('.conflict-preview-lines .conflict-line')].map(l => l.textContent).join('|')");
async function openConflict(name) {
  await ev(`document.querySelector('[aria-label="View diff for ${name}"]').click()`);
  return waitFor("document.querySelector('.conflict-blocks')");
}
async function confirmWrite(label) {
  await ev(`${button("Apply resolution…")}.click()`);
  await waitFor("document.querySelector('dialog[open]')");
  await ev(`${button(label)}.click()`);
}
const MODES = ["system", "light", "dark", "dark_blue", "custom"];
async function saveTheme(mode) {
  await ev("document.querySelector('.titlebar-button').focus()");
  await press("Enter");
  await waitFor("document.querySelector('.theme-dialog[open]')");
  await ev("document.getElementById('theme-mode').focus()");
  await press("Home");
  for (let i = 0; i < MODES.indexOf(mode); i++) await press("ArrowDown");
  if (mode === "custom") {
    await ev("document.getElementById('theme-json').focus()");
    await press("a", 2);
    await send("Input.insertText", { text: CUSTOM });
  }
  await ev(`[...document.querySelectorAll('.theme-dialog button')].find(b=>b.textContent.trim()==='Save').click()`);
  return waitFor("!document.querySelector('.theme-dialog')");
}

try {
  await launch();
  await ev(`localStorage.setItem('gitmiro.recentRepositories', JSON.stringify([${JSON.stringify(repo)}]))`);
  await send("Page.reload");
  await waitFor("document.querySelector('.recent-repository')");
  await ev("document.querySelector('.recent-repository').click()");
  check("fixture repository opens with four conflicts", await waitFor("document.querySelectorAll('.status-conflicting').length === 4"));
  await saveTheme("light");

  // 1. Open a file with three blocks: whole-side buttons are still there, nothing is decided.
  const untouched = snapshot("conflict.txt");
  const neighbours = { second: snapshot("second.txt"), keep: read("keep.txt") };
  check("conflict opens with its blocks", await openConflict("conflict.txt"));
  check("whole-side Keep buttons are kept", (await ev(`return [...document.querySelectorAll('.conflict-version button')].map(b => b.textContent.trim()).join(',')`)) === "Keep current,Keep incoming");
  check("three blocks, none decided (role=status)", (await text(".conflict-blocks-header [role=status]")) === "3 of 3 blocks left to resolve");
  check("Apply is disabled while blocks are undecided", await ev(`return ${button("Apply resolution…")}.disabled`));
  await shot("1-blocks-undecided");

  // 2. Choices by keyboard: Enter on a block button, Tab to the next one, Space on a line checkbox.
  await ev(`${blockButton(1, "Current")}.focus()`);
  await press("Enter");
  check("Enter keeps the current side of block 1", await waitFor(`${blockButton(1, "Current")}.getAttribute('aria-pressed') === 'true'`));
  await press("Tab");
  check("Tab moves to the next choice of the block", (await active()) === "Incoming");
  await ev(`${blockButton(2, "Incoming then current")}.focus()`);
  await press("Enter");
  await ev("document.querySelectorAll('.conflict-block')[2].querySelector('.conflict-side-incoming input').focus()");
  await press("Space");
  check("Space on a line keeps that incoming line of block 3", await waitFor("document.querySelectorAll('.conflict-block')[2].querySelector('.conflict-side-incoming input').checked"));
  check("all blocks resolved (role=status)", (await text(".conflict-blocks-header [role=status]")) === "All 3 blocks resolved");
  const expectedBlocks = "alpha|beta (current)|gamma|delta|epsilon|zeta (incoming)|zeta (current)|eta|theta|iota|kappa (incoming)";
  check("preview follows the choices", (await previewText()) === expectedBlocks, await previewText());
  check("choosing wrote nothing (file, stages, no lock)", same(snapshot("conflict.txt"), untouched));
  await shot("2-blocks-decided-light");

  // 3. Neither is distinct from undecided; going back restores the choice.
  await ev(`${blockButton(3, "Neither")}.click()`);
  check("Neither is a decision that removes both sides", (await text(".conflict-blocks-header [role=status]")) === "All 3 blocks resolved"
    && !(await previewText()).includes("kappa"));
  await ev("document.querySelectorAll('.conflict-block')[2].querySelector('.conflict-side-incoming input').click()");

  // 4. Edit by hand: the textarea takes the focus, choices are locked, markers are refused.
  await ev(`${button("Edit result")}.focus()`);
  await press("Enter");
  check("Edit result focuses the text area", await waitFor("document.activeElement?.classList.contains('conflict-edit')"));
  check("block choices are locked while editing", await ev(`return ${blockButton(1, "Incoming")}.disabled`));
  await press("a", 2);
  await send("Input.insertText", { text: "alpha\n<<<<<<< HEAD\nkept\n" });
  check("a conflict marker is refused (role=alert) and Apply disabled",
    await waitFor("document.querySelector('.conflict-result [role=alert]')?.textContent.includes('Line 2')")
    && await ev(`return ${button("Apply resolution…")}.disabled`));
  await shot("3-edit-marker-refused");
  await ev(`${button("Discard edits")}.focus()`);
  await press("Enter");
  check("Discard edits returns to the block choices, focus on Edit result",
    (await previewText()) === expectedBlocks && (await active()) === "Edit result");
  await press("Enter");
  await press("a", 2);
  const edited = expectedBlocks.replaceAll("|", "\n").replace("epsilon", "epsilon (edited by hand)") + "\n";
  await send("Input.insertText", { text: edited });
  check("editing wrote nothing", same(snapshot("conflict.txt"), untouched));
  await shot("4-edited-by-hand");

  // 5. Confirmation: Escape cancels without writing, then Write and stage.
  await ev(`${button("Apply resolution…")}.focus()`);
  await press("Enter");
  check("confirmation opens on Cancel", await waitFor("document.querySelector('dialog[open]')") && (await active()) === "Cancel");
  await shot("5-confirm");
  await press("Escape");
  check("Escape closes it, focus back on Apply, nothing written",
    await waitFor("!document.querySelector('dialog[open]')") && (await active()) === "Apply resolution…" && same(snapshot("conflict.txt"), untouched));
  await confirmWrite("Write and stage");
  check("activity announces the staged resolution", await waitFor("document.querySelector('.titlebar [role=status]').textContent.startsWith('Resolution of conflict.txt written and staged. Its previous content is backed up')"));
  check("file holds the edited result", read("conflict.txt") === edited);
  check("index holds it as the only stage", /^100644 [0-9a-f]{40} 0\tconflict.txt$/.test(stages("conflict.txt")) && git("show", ":0:conflict.txt") === edited);
  check("status lists it as staged", await waitFor(`[...document.querySelectorAll('.status-pane[aria-label="Staged changes"] code')].some(c => c.textContent === 'conflict.txt')`));
  check("focus moves to the commit message", await waitFor("document.activeElement?.id === 'commit-message'"));
  check("other conflict and neighbour untouched", same(snapshot("second.txt"), neighbours.second) && read("keep.txt") === neighbours.keep);
  check("no index.lock left", !existsSync(join(repo, ".git", "index.lock")));
  await shot("6-staged");

  // 6. External change while the preview is shown: refused, nothing lost, then reload.
  check("second conflict opens", await openConflict("external.txt"));
  await ev(`${blockButton(1, "Incoming")}.click()`);
  await ev(`${blockButton(2, "Current")}.click()`);
  await ev(`${button("Apply resolution…")}.click()`);
  await waitFor("document.querySelector('dialog[open]')");
  const vscode = "edited in another editor while GitMiro showed the preview\n";
  write("external.txt", vscode);
  const external = snapshot("external.txt");
  await ev(`${button("Write and stage")}.click()`);
  check("the write is refused with an alert", await waitFor("document.querySelector('.conflict-blocks [role=alert]')?.textContent.includes('changed since it was shown')"));
  check("the external edit is kept and nothing staged", same(snapshot("external.txt"), external));
  check("a refused write makes no backup", backupsOf("external.txt").length === 0);
  check("focus moves to Reload conflict", await waitFor("document.activeElement?.id === 'conflict-reload'"));
  check("choices are kept after the refusal", (await text(".conflict-blocks-header [role=status]")) === "All 2 blocks resolved");
  await shot("7-refused-external-change");
  await press("Enter");
  check("reload keeps the choices of identical blocks", await waitFor("document.querySelector('.conflict-blocks-header [role=status]')?.textContent === 'All 2 blocks resolved'"));
  check("reload focuses the resolver heading", await waitFor("document.activeElement?.id === 'conflict-blocks-title'"));
  await confirmWrite("Write file only");
  const writtenOnly = "alpha\nbeta (incoming)\ngamma\ndelta\nepsilon\nzeta\neta\ntheta\niota\nkappa (current)\n";
  check("Write file only writes the file", await waitFor("document.querySelector('.titlebar [role=status]').textContent.startsWith('Resolution written to external.txt')") && read("external.txt") === writtenOnly);
  check("Write file only stages nothing (stages 1, 2, 3 kept)", stages("external.txt") === external.stages);
  check("the file is still listed as conflicting", await waitFor(`document.querySelectorAll('.status-conflicting').length === 3`));
  check("Write file only backed up the external edit exactly", backupsOf("external.txt").length === 1
    && restoreBackup(backupsOf("external.txt")[0], join(work, "restored-external")).equals(Buffer.from(vscode)));

  // 7. Themes: the resolver in Light (above), Dark, Dark Blue and Custom.
  check("third conflict opens", await openConflict("second.txt"));
  await ev(`${blockButton(1, "Current then incoming")}.click()`);
  for (const mode of ["dark", "dark_blue", "custom"]) {
    check(`${mode}: theme saved`, await saveTheme(mode));
    check(`${mode}: the resolver keeps its choices`, (await text(".conflict-blocks-header [role=status]")) === "All 1 block resolved");
    await ev("document.activeElement?.blur(); document.querySelector('.conflict-blocks').scrollIntoView()");
    await shot(`8-resolver-${mode.replace("_", "-")}`);
  }
  check("second.txt still untouched", same(snapshot("second.txt"), neighbours.second));

  // 8. A file fixed partly by hand before GitMiro started: resolved by blocks, its hand-made bytes kept in a backup.
  check("hand-edited file is still as edited", readFileSync(join(repo, "edited.txt")).equals(handEdited));
  const editedStages = stages("edited.txt");
  check("hand-edited conflict opens", await openConflict("edited.txt"));
  check("two blocks from the index stages, whatever the file holds", (await text(".conflict-blocks-header [role=status]")) === "2 of 2 blocks left to resolve");
  await ev(`${blockButton(1, "Incoming")}.focus()`);
  await press("Enter");
  await ev(`${blockButton(2, "Current")}.focus()`);
  await press("Enter");
  check("choosing by keyboard wrote nothing", readFileSync(join(repo, "edited.txt")).equals(handEdited) && stages("edited.txt") === editedStages && backupsOf("edited.txt").length === 0);
  await ev(`${button("Apply resolution…")}.focus()`);
  await press("Enter");
  check("confirmation opens on Cancel and mentions the backup", await waitFor("document.querySelector('dialog[open]')") && (await active()) === "Cancel"
    && (await text("#conflict-confirm-body")).includes("gitmiro/conflict-backups"));
  await press("Tab");
  await press("Tab");
  check("Tab reaches Write and stage", (await active()) === "Write and stage");
  await shot("9-confirm-backup");
  await press("Enter");
  const chosen = "alpha\nbeta (incoming)\ngamma\ndelta\nepsilon\nzeta\neta\ntheta\niota\nkappa (current)\n";
  check("activity says the previous content is backed up", await waitFor("document.querySelector('.titlebar [role=status]').textContent === 'Resolution of edited.txt written and staged. Its previous content is backed up in gitmiro/conflict-backups in the Git folder'"));
  check("file holds the chosen blocks", read("edited.txt") === chosen);
  check("index holds them as the only stage", /^100644 [0-9a-f]{40} 0\tedited.txt$/.test(stages("edited.txt")) && git("show", ":0:edited.txt") === chosen);
  const editedBackups = backupsOf("edited.txt");
  check("one backup of edited.txt, write-and-stage", editedBackups.length === 1 && editedBackups[0].action === "write-and-stage" && editedBackups[0].size === String(handEdited.length));
  const restoredEdited = restoreBackup(editedBackups[0], join(work, "restored-edited"));
  check("restored bytes equal the hand-edited file byte for byte", restoredEdited.equals(handEdited), `${restoredEdited.length} bytes`);
  check("the file still holds what GitMiro wrote (safe to put the backup back)", git("hash-object", "--no-filters", "--", "edited.txt").trim() === editedBackups[0]["written-object"]);
  const porcelain = git("status", "--porcelain", "--untracked-files=all", "--ignored");
  check("no backup in Git status or the index", !porcelain.includes("gitmiro") && !git("ls-files", "--stage").includes("gitmiro"));
  check("no backup in the status lists", await ev("return ![...document.querySelectorAll('.status-pane code')].some(c => c.textContent.includes('gitmiro'))"));
  check("status lists edited.txt as staged", await waitFor(`[...document.querySelectorAll('.status-pane[aria-label="Staged changes"] code')].some(c => c.textContent === 'edited.txt')`));
  check("no index.lock left after the backup", !existsSync(join(repo, ".git", "index.lock")));
  await shot("10-edited-staged");
  await quit();
} catch (error) {
  check("driver", false, error.message);
  try {
    await shot("failure");
    console.log(await ev("return `${document.activeElement?.outerHTML.slice(0, 200)}\n${document.querySelector('.history-panel')?.innerText.slice(0, 1500)}`"));
  } catch {}
  try { await quit(); } catch {}
} finally {
  if (existsSync(backup)) copyFileSync(backup, settingsFile);
  else if (!hadSettingsDir) rmSync(settingsDir, { recursive: true, force: true });
}
const failed = results.filter((r) => !r.ok).length;
console.log(`\n${results.length - failed}/${results.length} passed`);
process.exit(failed ? 1 : 0);
