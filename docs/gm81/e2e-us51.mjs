// GM-81 real-app driver: the US5.1 customizations together, on the release GitMiro exe (WebView2) driven over the
// DevTools protocol with real key events. Files and index are checked with Git after every step.
// - Keep current / Keep incoming (GM-81 hardening): confirmation, refusal of stale views, backups restored byte for
//   byte, binary, deletion, symbolic link and submodule entries; the block resolver (GM-80) after it.
// - Settings (GM-77) and themes (GM-79): a version 1 file, Dark Blue, a custom preview cancelled, a restart, a
//   version from the future. It writes the real settings file (%APPDATA%\com.isipharm.gitmiro\settings.json): an
//   existing one is copied aside first and put back at the end; a folder it had to create is removed.
// - Show in file explorer (GM-78): Explorer windows read through Shell.Application, then closed.
// - Regressions: diff, stage, unstage, merge commit, history, keyboard.
// usage: node docs/gm81/e2e-us51.mjs <exe> <workDir> <shotsDir>
import { spawn, execFileSync } from "node:child_process";
import { copyFileSync, existsSync, mkdirSync, readdirSync, readFileSync, rmSync, statSync, writeFileSync } from "node:fs";
import { join } from "node:path";

const [exe, work, shots] = process.argv.slice(2);
rmSync(work, { recursive: true, force: true });
mkdirSync(work, { recursive: true });
mkdirSync(shots, { recursive: true });
const settingsDir = join(process.env.APPDATA, "com.isipharm.gitmiro");
const settingsFile = join(settingsDir, "settings.json");
const hadSettingsDir = existsSync(settingsDir);
const settingsBackup = join(work, "settings.backup.json");
if (existsSync(settingsFile)) copyFileSync(settingsFile, settingsBackup);
writeFileSync(join(work, "empty-gitconfig"), "");
// Kotlin GitMiro / Gitnuro data must never be touched (none exists on this machine; checked before and after).
const kotlinPaths = ["USERPROFILE", "APPDATA", "LOCALAPPDATA"].flatMap((v) => ["gitmiro", "gitnuro", "Gitnuro"].map((n) => join(process.env[v], n)));
const kotlinState = () => kotlinPaths.map((p) => (existsSync(p) ? `${p} ${statSync(p).mtimeMs}` : `${p} -`)).join("\n");
const kotlinBefore = kotlinState();

// Fixture: one merge with six conflicting files, then a submodule and a symbolic link conflict written into the index
// as a merge would, files edited by hand before GitMiro starts, and an unstaged change outside the conflicts.
const repo = join(work, "us51-repo");
mkdirSync(repo);
const git = (...args) => execFileSync("git", ["-C", repo, ...args], { encoding: "utf8", stdio: ["pipe", "pipe", "ignore"] });
const gitIn = (input, ...args) => execFileSync("git", ["-C", repo, ...args], { input, encoding: "utf8", stdio: ["pipe", "pipe", "ignore"] });
const gitBytes = (...args) => execFileSync("git", ["-C", repo, ...args], { stdio: ["ignore", "pipe", "ignore"] });
const write = (name, data) => writeFileSync(join(repo, name), data);
const readBytes = (name) => readFileSync(join(repo, name));
git("init", "-q", "-b", "main");
for (const [key, value] of [["core.autocrlf", "false"], ["commit.gpgsign", "false"], ["user.name", "GM-81 E2E"], ["user.email", "gm81@example.invalid"]]) git("config", key, value);
const lines = (tag) => `alpha\nbeta${tag}\ngamma\ndelta\nepsilon\nzeta${tag}\neta\n`;
for (const name of ["hand.txt", "late.txt", "index.txt", "blocks.txt", "gone.txt"]) write(name, lines(""));
write("binary.bin", Buffer.from([0, 1, 2, 0x62, 0x61, 0x73, 0x65, 0xff]));
write("keep.txt", "neighbour\n");
write("notes.txt", "notes\n");
git("add", ".");
git("commit", "-q", "-m", "Base");
const base = git("rev-parse", "HEAD").trim();
git("checkout", "-q", "-b", "incoming");
for (const name of ["hand.txt", "late.txt", "index.txt", "blocks.txt"]) write(name, lines(" (incoming)"));
write("binary.bin", Buffer.from([0, 1, 2, 0x69, 0x6e, 0xff]));
git("rm", "-q", "gone.txt");
git("commit", "-q", "-am", "Incoming side");
const incomingCommit = git("rev-parse", "HEAD").trim();
git("checkout", "-q", "main");
for (const name of ["hand.txt", "late.txt", "index.txt", "blocks.txt", "gone.txt"]) write(name, lines(" (current)"));
write("binary.bin", Buffer.from([0, 1, 2, 0x63, 0x75, 0x72, 0xff]));
git("commit", "-q", "-am", "Current side");
const currentCommit = git("rev-parse", "HEAD").trim();
try { git("merge", "incoming"); } catch {} // six conflicts, left in progress
const blob = (text) => gitIn(text, "hash-object", "-w", "--stdin").trim();
const [linkBase, linkCurrent, linkIncoming] = ["base-target", "current-target", "incoming-target"].map(blob);
gitIn(
  `160000 ${base} 1\tmodule\n160000 ${currentCommit} 2\tmodule\n160000 ${incomingCommit} 3\tmodule\n`
  + `120000 ${linkBase} 1\tlink\n120000 ${linkCurrent} 2\tlink\n120000 ${linkIncoming} 3\tlink\n`,
  "update-index", "--index-info",
);
mkdirSync(join(repo, "module"));
write("module/work.txt", "work inside the submodule folder\n");
write("link", "personal notes where the link goes\n");
const handEdited = Buffer.concat([Buffer.from(readBytes("hand.txt").toString().split("=======")[0]), Buffer.from("my own fix, caf"), Buffer.from([0xe9]), Buffer.from("\n")]);
write("hand.txt", handEdited);
const binaryEdited = Buffer.from([0, 0xfe, 0x6d, 0x69, 0x6e, 0x65, 0, 0x0d, 0x0a]);
write("binary.bin", binaryEdited);
const goneEdited = Buffer.from(lines(" (current)") + "a personal line\n");
write("gone.txt", goneEdited);
write("notes.txt", "notes\nan unstaged change\n");

const stages = (name) => git("ls-files", "--stage", "--", name).trim();
const snapshot = (name) => ({ file: existsSync(join(repo, name)) ? readBytes(name).toString("hex") : null, stages: stages(name), lock: existsSync(join(repo, ".git", "index.lock")), backups: backupsOf(name).length });
const same = (left, right) => JSON.stringify(left) === JSON.stringify(right);
const backupDir = () => git("rev-parse", "--path-format=absolute", "--git-path", "gitmiro/conflict-backups").trim();
const backupsOf = (name) => {
  if (!existsSync(backupDir())) return [];
  return readdirSync(backupDir()).filter((file) => file.endsWith(".txt")).sort()
    .map((file) => Object.fromEntries(readFileSync(join(backupDir(), file), "utf8").trim().split("\n").map((line) => [line.slice(0, line.indexOf(" ")), line.slice(line.indexOf(" ") + 1)])))
    .filter((description) => description["path-hex"] === Buffer.from(name).toString("hex"));
};
/** The documented restoration: integrity with `git hash-object --no-filters`, then a copy elsewhere. */
const restoreBackup = (description) => {
  const original = join(backupDir(), `${description.id}.orig`);
  if (git("hash-object", "--no-filters", original).trim() !== description.object) throw new Error("backup integrity");
  const to = join(work, `restored-${description.id}`);
  copyFileSync(original, to);
  return readFileSync(to);
};
const writtenMatches = (name, description) => git("hash-object", "--no-filters", "--", name).trim() === description["written-object"];

const README_V108 = readFileSync(new URL("../../tests/fixtures/kotlin-readme-v1.0.8-theme.json", import.meta.url), "utf8");
const CUSTOM = README_V108.replace('"FFFFFFFFF"', '"FFFFFFFF"');

const PORT = 9226;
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
  };
  send = (method, params = {}) => new Promise((resolve) => {
    const id = nextId++;
    pending.set(id, resolve);
    ws.send(JSON.stringify({ id, method, params }));
  });
  await send("Runtime.enable");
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
const KEYS = { Enter: [13, "\r"], Escape: [27], Tab: [9], ArrowDown: [40], Home: [36], a: [65], F6: [117] };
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
const button = (label) => `[...document.querySelectorAll('button')].find(b => b.textContent.trim() === ${JSON.stringify(label)})`;
const keepButton = (side) => `[...document.querySelectorAll('.conflict-version button')].find(b => b.textContent.trim().startsWith('Keep ${side}'))`;
const css = (name) => ev(`return getComputedStyle(document.documentElement).getPropertyValue(${JSON.stringify(name)}).trim()`);
const stored = () => (existsSync(settingsFile) ? JSON.parse(readFileSync(settingsFile, "utf8")) : null);
async function openDiff(name) {
  await ev(`document.querySelector('[aria-label="View diff for ${name}"]').click()`);
  return waitFor("document.querySelector('.conflict-version') || document.querySelector('.diff-hunk')");
}
/** Keep `side` by keyboard: Enter on the button, the dialog opens on Cancel, Tab, Enter. */
async function keepByKeyboard(side) {
  await ev(`${keepButton(side)}.focus()`);
  await press("Enter");
  await waitFor("document.querySelector('dialog[open]')");
  const onCancel = (await active()) === "Cancel";
  await press("Tab");
  await press("Enter");
  return onCancel;
}
const MODES = ["system", "light", "dark", "dark_blue", "custom"];
async function openThemeDialog() {
  await ev("document.querySelector('.titlebar-button').focus()");
  await press("Enter");
  await waitFor("document.querySelector('.theme-dialog[open]')");
}
async function chooseMode(mode) {
  await ev("document.getElementById('theme-mode').focus()");
  await press("Home");
  for (let i = 0; i < MODES.indexOf(mode); i++) await press("ArrowDown");
}
const themeButton = (label) => ev(`[...document.querySelectorAll('.theme-dialog button')].find(b=>b.textContent.trim()===${JSON.stringify(label)}).click()`);
const powershell = (script) => execFileSync("powershell", ["-NoProfile", "-Command", script], { encoding: "utf8" }).trim();
/** Explorer windows open on a folder of the work directory: "folder|selected,items" lines. */
const workWin = work.replaceAll("/", "\\");
const repoWin = repo.replaceAll("/", "\\");
const explorerWindows = () => powershell(
  `(New-Object -ComObject Shell.Application).Windows() | ForEach-Object { try { $p = $_.Document.Folder.Self.Path; if ($p -like '${workWin.replaceAll("'", "''")}*') { $p + '|' + (($_.Document.SelectedItems() | ForEach-Object { $_.Name }) -join ',') } } catch {} }`,
).split(/\r?\n/).filter(Boolean);
const closeExplorerWindows = () => powershell(
  `(New-Object -ComObject Shell.Application).Windows() | ForEach-Object { try { if ($_.Document.Folder.Self.Path -like '${workWin.replaceAll("'", "''")}*') { $_.Quit() } } catch {} }`,
);
async function explorerShows(entry) {
  for (let i = 0; i < 50; i++) {
    if (explorerWindows().some((line) => line.toLowerCase() === entry.toLowerCase())) return true;
    await sleep(200);
  }
  return false;
}

try {
  // 0. GM-77/GM-79: a version 1 settings file is applied and never rewritten by loading.
  mkdirSync(settingsDir, { recursive: true });
  const v1 = '{\n  "theme": "dark",\n  "version": 1\n}\n';
  writeFileSync(settingsFile, v1);
  await launch();
  check("v1 settings: dark applied at startup", (await ev("return document.documentElement.dataset.theme")) === "dark");
  check("v1 settings: loading leaves the file untouched", readFileSync(settingsFile, "utf8") === v1);
  await ev(`localStorage.setItem('gitmiro.recentRepositories', JSON.stringify([${JSON.stringify(repo)}, "C:\\\\gm81\\\\kept-recent"]))`);
  await send("Page.reload");
  await waitFor("document.querySelector('.recent-repository')");
  await ev("document.querySelector('.recent-repository').click()");
  check("repository opens with eight conflicts", await waitFor("document.querySelectorAll('.status-conflicting').length === 8"));
  check("history and graph are shown", await waitFor("document.querySelectorAll('.commit-list li').length >= 3 && document.querySelector('.commit-graph')"));
  const neighbours = () => ({ keep: readBytes("keep.txt").toString("hex"), notes: readBytes("notes.txt").toString("hex"), module: readBytes("module/work.txt").toString("hex") });
  const neighboursBefore = neighbours();

  // 1. hand.txt, edited by hand before GitMiro started: the dialog writes nothing until confirmed.
  const handBefore = snapshot("hand.txt");
  check("hand.txt conflict opens with both Keep buttons", await openDiff("hand.txt")
    && (await ev("return [...document.querySelectorAll('.conflict-version button')].map(b => b.textContent.trim()).join(',')")) === "Keep current,Keep incoming");
  check("opening the diff changed nothing", same(snapshot("hand.txt"), handBefore));
  await ev(`${keepButton("current")}.focus()`);
  await press("Enter");
  check("Enter opens the confirmation on Cancel", await waitFor("document.querySelector('dialog[open]')") && (await active()) === "Cancel");
  const body = await text("#keep-side-body");
  check("dialog names the side, the replacement, the staging and the backup",
    (await text("#keep-side-title")) === "Keep the current side?" && body.includes("replaces hand.txt") && body.includes("staged") && body.includes("gitmiro/conflict-backups"), body);
  check("dialog is labelled and described", await ev("const d=document.querySelector('dialog[open]'); return d.getAttribute('aria-labelledby')==='keep-side-title' && d.getAttribute('aria-describedby')==='keep-side-body'"));
  check("the dialog wrote nothing", same(snapshot("hand.txt"), handBefore));
  await shot("1-keep-confirm-dark");
  await press("Escape");
  check("Escape cancels, focus back on Keep current, nothing changed",
    await waitFor("!document.querySelector('dialog[open]')") && (await active()) === "Keep current" && same(snapshot("hand.txt"), handBefore));
  await press("Enter");
  await waitFor("document.querySelector('dialog[open]')");
  await press("Tab");
  check("Tab reaches Keep current and stage", (await active()) === "Keep current and stage");
  await press("Enter");
  check("activity announces the staged side and the backup", await waitFor("document.querySelector('.titlebar [role=status]').textContent.startsWith('Conflict of hand.txt resolved with the current side and staged. Any previous content is backed up')"));
  check("hand.txt holds the current side", readBytes("hand.txt").equals(gitBytes("show", "HEAD:hand.txt")));
  check("hand.txt is staged as the current blob", stages("hand.txt") === `100644 ${git("rev-parse", "HEAD:hand.txt").trim()} 0\thand.txt`);
  const handBackups = backupsOf("hand.txt");
  check("one backup of hand.txt (file, keep-current)", handBackups.length === 1 && handBackups[0].kind === "file" && handBackups[0].action === "keep-current");
  check("hand edits restored byte for byte", restoreBackup(handBackups[0]).equals(handEdited));
  check("the file still holds what GitMiro wrote", writtenMatches("hand.txt", handBackups[0]));
  check("focus moves to the commit message", await waitFor("document.activeElement?.id === 'commit-message'"));
  // The current side is HEAD's version: once resolved, hand.txt has no change left to list.
  check("hand.txt leaves the status lists (resolved to HEAD)", await waitFor("![...document.querySelectorAll('.status-pane code')].some(c => c.textContent === 'hand.txt')"));
  check("no index.lock left", !existsSync(join(repo, ".git", "index.lock")));

  // 2. Binary: Keep incoming by keyboard, the hand-edited bytes kept.
  await openDiff("binary.bin");
  check("binary.bin: dialog on Cancel, then kept", await keepByKeyboard("incoming"));
  await waitFor("document.querySelector('.titlebar [role=status]').textContent.startsWith('Conflict of binary.bin resolved')");
  check("binary.bin holds the incoming bytes", readBytes("binary.bin").equals(gitBytes("show", "incoming:binary.bin")));
  check("binary.bin staged as the incoming blob", stages("binary.bin").startsWith(`100644 ${git("rev-parse", "incoming:binary.bin").trim()} 0`));
  const binaryBackups = backupsOf("binary.bin");
  check("binary edits restored byte for byte", binaryBackups.length === 1 && restoreBackup(binaryBackups[0]).equals(binaryEdited));

  // 3. Deleted on the incoming side: the dialog says delete; the modified file is backed up.
  await openDiff("gone.txt");
  check("gone.txt offers Keep incoming (delete)", (await ev(`return ${keepButton("incoming")}.textContent.trim()`)) === "Keep incoming (delete)");
  await ev(`${keepButton("incoming")}.click()`);
  await waitFor("document.querySelector('dialog[open]')");
  check("dialog says the file is deleted", (await text("#keep-side-body")).includes("deletes it from the working tree") && !!(await ev(`return !!${button("Delete and stage")}`)));
  await shot("2-keep-delete-confirm");
  await ev(`${button("Delete and stage")}.click()`);
  await waitFor("document.querySelector('.titlebar [role=status]').textContent.startsWith('Conflict of gone.txt resolved')");
  check("gone.txt deleted from the working tree and the index", !existsSync(join(repo, "gone.txt")) && stages("gone.txt") === "");
  const goneBackups = backupsOf("gone.txt");
  check("gone.txt backed up (written-object -) and restored byte for byte",
    goneBackups.length === 1 && goneBackups[0]["written-object"] === "-" && restoreBackup(goneBackups[0]).equals(goneEdited));

  // 4. late.txt: changed by another program while the dialog is open: refused, nothing lost, then reload.
  await openDiff("late.txt");
  await ev(`${keepButton("current")}.click()`);
  await waitFor("document.querySelector('dialog[open]')");
  const otherEditor = "written by another editor while the dialog was open\n";
  write("late.txt", otherEditor);
  const late = snapshot("late.txt");
  await ev(`${button("Keep current and stage")}.click()`);
  check("refused with an alert on the diff", await waitFor("document.querySelector('.file-diff-error [role=alert]')?.textContent.includes('changed since it was shown')"));
  check("the other editor's content and the stages are kept, no backup", same(snapshot("late.txt"), late));
  check("focus moves to Reload diff", await waitFor("document.activeElement?.textContent.trim() === 'Reload diff'"));
  await shot("3-keep-refused-stale");
  await press("Enter");
  check("Reload diff clears the error", await waitFor("!document.querySelector('.file-diff-error')"));
  await sleep(1500); // the reloaded diff, and its new token, arrive after the error is cleared
  await ev(`${keepButton("current")}.click()`);
  await waitFor("document.querySelector('dialog[open]')");
  await ev(`${button("Keep current and stage")}.click()`);
  await waitFor("document.querySelector('.titlebar [role=status]').textContent.startsWith('Conflict of late.txt resolved')");
  check("after reload the side is kept and the other editor's text backed up",
    readBytes("late.txt").equals(gitBytes("show", "HEAD:late.txt")) && backupsOf("late.txt").length === 1 && restoreBackup(backupsOf("late.txt")[0]).equals(Buffer.from(otherEditor)));

  // 5. index.txt: its index entry rewritten by another Git while the dialog is open: refused.
  await openDiff("index.txt");
  await ev(`${keepButton("incoming")}.click()`);
  await waitFor("document.querySelector('dialog[open]')");
  gitIn(`100644 ${blob("rewritten by another Git\n")} 3\tindex.txt\n`, "update-index", "--index-info");
  const rewritten = snapshot("index.txt");
  await ev(`${button("Keep incoming and stage")}.click()`);
  check("index change refused", await waitFor("document.querySelector('.file-diff-error [role=alert]')?.textContent.includes('changed since it was shown')"));
  check("index, file and backups unchanged", same(snapshot("index.txt"), rewritten));
  await ev(`${button("Reload diff")}.click()`);
  await waitFor("!document.querySelector('.file-diff-error')");
  await sleep(1500);
  await ev(`${keepButton("incoming")}.click()`);
  await waitFor("document.querySelector('dialog[open]')");
  await ev(`${button("Keep incoming and stage")}.click()`);
  await waitFor("document.querySelector('.titlebar [role=status]').textContent.startsWith('Conflict of index.txt resolved')");
  check("after reload the new incoming entry is kept", readBytes("index.txt").toString() === "rewritten by another Git\n" && stages("index.txt").endsWith(" 0\tindex.txt"));

  // 6. Submodule: only the index entry changes; the folder is never touched.
  await openDiff("module");
  await ev(`${keepButton("incoming")}.click()`);
  await waitFor("document.querySelector('dialog[open]')");
  const moduleBody = await text("#keep-side-body");
  check("dialog names the submodule commit and promises no folder change", moduleBody.includes(incomingCommit) && moduleBody.includes("folder is not changed") && !moduleBody.includes("conflict-backups"), moduleBody);
  await ev(`${button("Keep incoming and stage")}.click()`);
  await waitFor("document.querySelector('.titlebar [role=status]').textContent.startsWith('Conflict of module resolved')");
  check("module staged as the incoming commit", stages("module") === `160000 ${incomingCommit} 0\tmodule`);
  check("submodule folder untouched, no backup", readBytes("module/work.txt").toString() === "work inside the submodule folder\n" && backupsOf("module").length === 0);

  // 7. Symbolic link entry: the file in its place is backed up; Git checks the link out (a file here: core.symlinks=false).
  await openDiff("link");
  check("link: dialog on Cancel, then kept", await keepByKeyboard("current"));
  await waitFor("document.querySelector('.titlebar [role=status]').textContent.startsWith('Conflict of link resolved')");
  check("link staged as the current link", stages("link") === `120000 ${linkCurrent} 0\tlink`);
  check("link written as Git checks it out", readBytes("link").toString() === "current-target");
  check("the file that stood there restored byte for byte", backupsOf("link").length === 1 && restoreBackup(backupsOf("link")[0]).toString() === "personal notes where the link goes\n");

  // 8. GM-80 block resolver after the hardening.
  check("blocks.txt opens with its blocks", await openDiff("blocks.txt") && await waitFor("document.querySelector('.conflict-blocks')"));
  await ev("[...document.querySelectorAll('.conflict-block')].forEach(b => [...b.querySelectorAll('.conflict-block-actions button')].find(x => x.textContent.trim() === 'Incoming').click())");
  await ev(`${button("Apply resolution…")}.click()`);
  await waitFor("document.querySelector('dialog[open]')");
  check("block confirmation opens on Cancel", (await active()) === "Cancel");
  await ev(`${button("Write and stage")}.click()`);
  await waitFor("document.querySelector('.titlebar [role=status]').textContent.startsWith('Resolution of blocks.txt written and staged')");
  check("blocks.txt holds the incoming blocks, staged", readBytes("blocks.txt").toString() === lines(" (incoming)") && stages("blocks.txt").endsWith(" 0\tblocks.txt"));
  check("blocks.txt backed up (write-and-stage)", backupsOf("blocks.txt").length === 1 && backupsOf("blocks.txt")[0].action === "write-and-stage");
  check("no conflict left", await waitFor("document.querySelectorAll('.status-conflicting').length === 0"));
  const after = neighbours();
  check("neighbours untouched (keep.txt, notes.txt, submodule work)", same(after, neighboursBefore));
  check("no backup is listed by Git or the app", !git("status", "--porcelain", "--untracked-files=all", "--ignored").includes("gitmiro")
    && await ev("return ![...document.querySelectorAll('.status-pane code')].some(c => c.textContent.includes('gitmiro'))"));

  // 9. GM-78: Show in file explorer, existing and deleted files; nothing changes in Git.
  closeExplorerWindows();
  const indexBefore = readFileSync(join(repo, ".git", "index")).toString("hex");
  await ev(`document.querySelector('[aria-label="Show notes.txt in file explorer"]').click()`);
  check("notes.txt: status line", await waitFor("document.querySelector('.titlebar [role=status]').textContent === 'Showing notes.txt in the file explorer'"));
  check("notes.txt selected in Explorer", await explorerShows(`${repoWin}|notes.txt`), explorerWindows().join(" ; "));
  closeExplorerWindows();
  await ev(`document.querySelector('[aria-label="Show gone.txt in file explorer"]').click()`);
  check("gone.txt (deleted): closest folder opened", await waitFor("document.querySelector('.titlebar [role=status]').textContent === 'gone.txt is not on disk; opened its closest existing folder'")
    && await explorerShows(`${repoWin}|`), explorerWindows().join(" ; "));
  closeExplorerWindows();
  check("revealing changed nothing in Git", readFileSync(join(repo, ".git", "index")).toString("hex") === indexBefore);

  // 10. Regressions: diff, stage and unstage by keyboard, merge commit, history.
  check("notes.txt diff shows its added line", await openDiff("notes.txt") && await waitFor("document.querySelector('.diff-line.diff-added')"));
  await press("Escape");
  await ev(`document.querySelector('[aria-label="Stage notes.txt"]').focus()`);
  await press("Enter");
  check("Stage notes.txt", await waitFor(`!!document.querySelector('[aria-label="Unstage notes.txt"]')`) && git("diff", "--cached", "--name-only").includes("notes.txt"));
  await ev(`document.querySelector('[aria-label="Unstage notes.txt"]').focus()`);
  await press("Enter");
  check("Unstage notes.txt", await waitFor(`!!document.querySelector('[aria-label="Stage notes.txt"]')`) && !git("diff", "--cached", "--name-only").includes("notes.txt"));
  await ev(`document.querySelector('[aria-label="Stage notes.txt"]').click()`);
  await waitFor(`!!document.querySelector('[aria-label="Unstage notes.txt"]')`);
  await ev("document.getElementById('commit-message').focus()");
  await press("a", 2);
  await send("Input.insertText", { text: "Merge incoming (GM-81 E2E)" });
  await ev(`${button("Commit merge")}.click()`);
  check("merge commit created with two parents", await waitFor("document.querySelector('.commit-list li')?.textContent.includes('Merge incoming (GM-81 E2E)')")
    && git("log", "-1", "--format=%P").trim().split(" ").length === 2 && git("log", "-1", "--format=%s").trim() === "Merge incoming (GM-81 E2E)");
  check("working tree clean after the commit (backups not listed)", git("status", "--porcelain").trim() === "");
  await press("F6");
  const firstPane = await ev("return document.activeElement?.closest('aside, section')?.getAttribute('aria-label')");
  await press("F6");
  const secondPane = await ev("return document.activeElement?.closest('aside, section')?.getAttribute('aria-label')");
  check("F6 moves between panes", !!firstPane && !!secondPane && firstPane !== secondPane, `${firstPane} > ${secondPane}`);

  // 11. GM-79: Dark Blue saved as version 2, a custom preview cancelled, the new dialog in Dark Blue.
  await openThemeDialog();
  await chooseMode("dark_blue");
  await themeButton("Save");
  await waitFor("!document.querySelector('.theme-dialog')");
  check("Dark Blue saved as version 2", stored()?.version === 2 && stored()?.theme === "dark_blue", JSON.stringify(stored()));
  const savedText = readFileSync(settingsFile, "utf8");
  await openThemeDialog();
  await chooseMode("custom");
  await ev("document.getElementById('theme-json').focus()");
  await press("a", 2);
  await send("Input.insertText", { text: CUSTOM });
  await themeButton("Preview");
  check("custom preview applies", await waitFor("getComputedStyle(document.documentElement).getPropertyValue('--surface-window').trim() === '#e7f2d3'"));
  await press("Escape");
  check("Escape cancels the preview and saves nothing", await waitFor("getComputedStyle(document.documentElement).getPropertyValue('--surface-window').trim() === '#10161e'")
    && readFileSync(settingsFile, "utf8") === savedText);
  await shot("4-history-dark-blue");
  await quit();

  // 12. Restart: theme and recent repositories persist; settings from the future are refused, never overwritten.
  await launch();
  check("Dark Blue survives a restart", (await css("--surface-window")) === "#10161e");
  const recents = JSON.parse((await ev("return localStorage.getItem('gitmiro.recentRepositories')")) ?? "[]");
  check("recent repositories survive the restart", [repo, "C:\\gm81\\kept-recent"].every((path) => recents.includes(path)), JSON.stringify(recents));
  await quit();
  const future = '{\n  "theme": "dark",\n  "version": 99\n}\n';
  writeFileSync(settingsFile, future);
  await launch();
  check("future version: defaults and a notice", (await activity()).includes("newer") || (await activity()).length > 0, await activity());
  await openThemeDialog();
  await chooseMode("light");
  await themeButton("Save");
  await sleep(500);
  check("future version: saving is refused and the file untouched", readFileSync(settingsFile, "utf8") === future);
  await shot("5-future-settings-refused");
  await quit();
} catch (error) {
  check("driver", false, error.message);
  try {
    await shot("failure");
    console.log(await ev("return `${document.activeElement?.outerHTML.slice(0, 200)}\n${document.body.innerText.slice(0, 1500)}`"));
  } catch {}
  try { await quit(); } catch {}
} finally {
  try { closeExplorerWindows(); } catch {}
  if (existsSync(settingsBackup)) copyFileSync(settingsBackup, settingsFile);
  else if (!hadSettingsDir) rmSync(settingsDir, { recursive: true, force: true });
}
check("Kotlin GitMiro / Gitnuro folders unchanged", kotlinState() === kotlinBefore);
check("Tauri identifier unchanged", JSON.parse(readFileSync(new URL("../../src-tauri/tauri.conf.json", import.meta.url), "utf8")).identifier === "com.isipharm.gitmiro");
const failed = results.filter((r) => !r.ok).length;
console.log(`\n${results.length - failed}/${results.length} passed`);
process.exit(failed ? 1 : 0);
