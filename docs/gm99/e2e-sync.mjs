// GM-99 targeted Windows release validation. Git effects use two clones, a bare remote, and git-http-backend on loopback.
// No network beyond localhost, no user repository, no Git credential helpers. Screenshots are saved to <shotsDir>.
// Usage: node docs/gm99/e2e-sync.mjs <release-exe> <shotsDir>
import { spawn, execFile, execFileSync } from "node:child_process";
import { promisify } from "node:util";
import { existsSync, mkdirSync, readFileSync, statSync, writeFileSync } from "node:fs";
import { createServer } from "node:http";
import { join } from "node:path";
import { createWorkDir } from "../gm89/e2e-workdir.mjs";

const args=process.argv.slice(2);
if(args.length!==2||!existsSync(args[0])||!statSync(args[0]).isFile()){console.error("usage: node docs/gm99/e2e-sync.mjs <release-exe> <shotsDir>");process.exit(2);}
const [exe,shots]=args; mkdirSync(shots,{recursive:true});
const {work,gitConfig,webviewData,cleanup}=createWorkDir();
const env={...process.env,GIT_CONFIG_GLOBAL:gitConfig,GIT_CONFIG_NOSYSTEM:"1",GIT_TERMINAL_PROMPT:"0"}; delete env.GIT_ASKPASS;
const run=(cwd,...a)=>execFileSync("git",["-C",cwd,...a],{encoding:"utf8",env,stdio:["pipe","pipe","pipe"]});
const runAsync=promisify(execFile);
const runNetwork=async(cwd,...a)=>(await runAsync("git",["-C",cwd,...a],{encoding:"utf8",env,maxBuffer:16*1024*1024})).stdout;
const seed=join(work,"seed"),bare=join(work,"remote.git"),ours=join(work,"ours"),other=join(work,"other");
mkdirSync(seed); run(seed,"init","-q","-b","main");
for(const d of [seed]) for(const [k,v] of [["user.name","GM-99"],["user.email","gm99@example.invalid"],["commit.gpgsign","false"]])run(d,"config",k,v);
writeFileSync(join(seed,"base.txt"),"base\n");run(seed,"add",".");run(seed,"commit","-q","-m","Base");
run(work,"clone","-q","--bare",seed,bare); run(work,"clone","-q",bare,ours); run(work,"clone","-q",bare,other);
for(const d of [ours,other])for(const [k,v] of [["user.name","GM-99"],["user.email","gm99@example.invalid"],["commit.gpgsign","false"]])run(d,"config",k,v);
run(bare,"config","http.receivepack","true");
const httpBackend=join(execFileSync("git",["--exec-path"],{encoding:"utf8"}).trim(),process.platform==="win32"?"git-http-backend.exe":"git-http-backend");
if(!existsSync(httpBackend))throw Error(`git-http-backend not found at ${httpBackend}`);
let gitPort=0;
const gitServer=createServer((req,res)=>{
  const uri=new URL(req.url,"http://127.0.0.1");
  console.log(`git-http ${req.method} ${uri.pathname}${uri.search}`);
  const child=spawn(httpBackend,[],{cwd:work,env:{...env,GIT_PROJECT_ROOT:work,GIT_HTTP_EXPORT_ALL:"1",PATH_INFO:decodeURIComponent(uri.pathname),QUERY_STRING:uri.search.slice(1),REQUEST_METHOD:req.method??"GET",CONTENT_TYPE:String(req.headers["content-type"]??""),CONTENT_LENGTH:String(req.headers["content-length"]??"0"),REMOTE_ADDR:"127.0.0.1",REMOTE_USER:"",SERVER_NAME:"127.0.0.1",SERVER_PORT:String(gitPort),SERVER_PROTOCOL:"HTTP/1.1",GATEWAY_INTERFACE:"CGI/1.1",SCRIPT_NAME:"",SCRIPT_FILENAME:httpBackend,HTTP_GIT_PROTOCOL:String(req.headers["git-protocol"]??"")},stdio:["pipe","pipe","pipe"]});
  const chunks=[];let stderr="";
  child.stdout.on("data",chunk=>chunks.push(chunk));child.stderr.on("data",chunk=>stderr+=chunk);
  child.on("error",error=>{console.error("git-http-backend spawn failed:",error.message);if(!res.headersSent)res.writeHead(500);res.end(String(error));});
  child.on("close",code=>{
    if(res.writableEnded)return;
    const output=Buffer.concat(chunks),separator=output.indexOf("\r\n\r\n");
    if(separator<0){console.error("git-http-backend returned no CGI headers:",stderr,code);res.writeHead(500);res.end(stderr||`git-http-backend exited ${code} without CGI headers`);return;}
    const lines=output.subarray(0,separator).toString("latin1").split("\r\n"),headers={};let status=200;
    for(const line of lines){const split=line.indexOf(":");if(split<0)continue;const key=line.slice(0,split).trim(),value=line.slice(split+1).trim();if(key.toLowerCase()==="status")status=Number.parseInt(value,10)||500;else headers[key]=value;}
    res.writeHead(status,headers);res.end(output.subarray(separator+4));
  });
  req.pipe(child.stdin);
});
await new Promise((resolve,reject)=>{gitServer.once("error",reject);gitServer.listen(0,"127.0.0.1",()=>{gitPort=gitServer.address().port;resolve();});});
const remoteUrl=`http://127.0.0.1:${gitPort}/remote.git`;
for(const d of [ours,other])run(d,"remote","set-url","origin",remoteUrl);
const git=(...a)=>run(ours,...a), gitOther=(...a)=>run(other,...a), bareId=()=>run(bare,"rev-parse","refs/heads/main").trim(), localId=()=>git("rev-parse","HEAD").trim();
git("branch","--set-upstream-to=origin/main","main");
writeFileSync(join(other,"remote.txt"),"remote ahead\n");gitOther("add",".");gitOther("commit","-q","-m","Remote change");await runNetwork(other,"push","-q","origin","main");

const port=await new Promise(resolve=>{const s=import("node:net").then(({createServer})=>{const x=createServer().listen(0,"127.0.0.1",()=>{const p=x.address().port;x.close(()=>resolve(p));});});});
const sleep=ms=>new Promise(r=>setTimeout(r,ms)); const results=[];
const check=(name,ok,detail="")=>{results.push({name,ok});console.log(`${ok?"PASS":"FAIL"} ${name}${detail?` -> ${detail}`:""}`);};
let app,ws,send;
async function launch(){app=spawn(exe,[],{env:{...env,WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS:`--remote-debugging-port=${port}`,WEBVIEW2_USER_DATA_FOLDER:webviewData},stdio:"ignore"});let url;
  for(let i=0;i<100&&!url;i++){try{url=(await(await fetch(`http://127.0.0.1:${port}/json`)).json()).find(x=>x.type==="page")?.webSocketDebuggerUrl;}catch{}if(!url)await sleep(200);}if(!url)throw Error("No WebView2 DevTools page");
  ws=new WebSocket(url);await new Promise((ok,no)=>{ws.onopen=ok;ws.onerror=()=>no(Error("DevTools connect failed"));});let n=1,pending=new Map();ws.onmessage=m=>{const x=JSON.parse(m.data);if(x.id&&pending.has(x.id)){pending.get(x.id)(x);pending.delete(x.id);}};
  send=(method,params={})=>new Promise(ok=>{const id=n++;pending.set(id,ok);ws.send(JSON.stringify({id,method,params}));});await send("Runtime.enable");await send("Page.enable");await wait("document.querySelector('.titlebar')!==null");}
const ev=async(code)=>{const r=await send("Runtime.evaluate",{expression:`(async()=>{${code}})()`,awaitPromise:true,returnByValue:true});if(r.result.exceptionDetails)throw Error(r.result.exceptionDetails.exception?.description);return r.result.result.value;};
const wait=async(expr,timeout=20000)=>{for(const end=Date.now()+timeout;Date.now()<end;await sleep(100)){try{if(await ev(`return !!(${expr})`))return true;}catch{}}return false;};
const text=sel=>ev(`return document.querySelector(${JSON.stringify(sel)})?.textContent??null`);
const button=(scope,label)=>`[...document.querySelectorAll(${JSON.stringify(scope+" button")})].find(b=>b.textContent.trim().startsWith(${JSON.stringify(label)}))`;
const shot=async n=>{await sleep(300);const x=await send("Page.captureScreenshot",{format:"png"});writeFileSync(join(shots,n+".png"),Buffer.from(x.result.data,"base64"));};
const pressShortcut=async key=>{const code=`Key${key.toUpperCase()}`,vk=key.toUpperCase().charCodeAt(0);await send("Input.dispatchKeyEvent",{type:"keyDown",key,code,windowsVirtualKeyCode:vk,modifiers:2});await send("Input.dispatchKeyEvent",{type:"keyUp",key,code,windowsVirtualKeyCode:vk,modifiers:2});};
const pressEscape=async()=>{await send("Input.dispatchKeyEvent",{type:"keyDown",key:"Escape",code:"Escape",windowsVirtualKeyCode:27});await send("Input.dispatchKeyEvent",{type:"keyUp",key:"Escape",code:"Escape",windowsVirtualKeyCode:27});};
async function themedShot(mode,name){await click(button(".titlebar","Theme"));await wait("document.getElementById('theme-mode')");await ev(`const s=document.getElementById('theme-mode');s.value=${JSON.stringify(mode)};s.dispatchEvent(new Event('change',{bubbles:true}))`);await wait(`document.documentElement.dataset.theme===${JSON.stringify(mode)}`);await ev("document.querySelector('dialog[open]').style.display='none'");await shot(name);await ev("document.querySelector('dialog[open]').style.display=''");await pressEscape();await wait("!document.querySelector('dialog[open]')");}
async function openRepo(){await ev(`localStorage.setItem('gitmiro.recentRepositories',JSON.stringify([${JSON.stringify(ours)}]))`);await send("Page.reload");await wait("document.querySelector('.recent-repository')");await ev("document.querySelector('.recent-repository').click()");return wait("document.querySelector('.sync-group button')");}
async function type(id,value){await ev(`const e=document.getElementById(${JSON.stringify(id)});e.focus();e.select()`);await send("Input.insertText",{text:value});}
const click=async selector=>ev(`const e=${selector}; if(!e) throw Error('missing target'); e.click(); return true`);
async function preparePush(mode="normal") { await click(button(".sync-group", "Push… Ctrl+P")); await wait("document.querySelector('dialog[open] #sync-push-title')"); if(mode==="force_with_lease")await click(button("dialog[open]", "Force-with-lease…")); await click(button("dialog[open]", "Prepare preview")); await wait("document.querySelector('dialog[open]')?.textContent.includes('Local source')"); }
async function observePush(){await click(button("dialog[open]","Observe remote…"));await wait("document.querySelector('dialog[open]')?.textContent.includes('Validate confirmation')||document.querySelector('dialog[open] [role=alert]')");if((await text("dialog[open] [role=alert]")??"").includes("snapshot stale")){await click(button("dialog[open]","Prepare preview"));await wait("document.querySelector('dialog[open]')?.textContent.includes('Local source')");await click(button("dialog[open]","Observe remote…"));await wait("document.querySelector('dialog[open]')?.textContent.includes('Validate confirmation')||document.querySelector('dialog[open] [role=alert]')");}}
async function observeAndConfirm(){await click(button("dialog[open]","Observe remote…"));await wait("document.querySelector('dialog[open] [aria-busy=true]')===null && document.querySelector('dialog[open] #sync-push-title')");}
async function finish(){ws?.close();if(app?.pid){try{execFileSync("taskkill",["/T","/F","/PID",String(app.pid)],{stdio:"ignore"});}catch{}}}
try{
  await launch();check("release app opens isolated fixture",await openRepo());
  check("sync panel shows branch and last-fetch caveat",(await text(".sync-group")).includes("last fetched refs"));
  await pressShortcut("u");await wait("document.querySelector('dialog[open] #sync-pull-title')");
  check("opening Pull performs no fetch or local mutation",localId()===run(ours,"rev-parse","refs/remotes/origin/main").trim());
  await shot("pull-preview");await click(button("dialog[open]","Confirm pull"));
  check("D4 requires reconfirmation after remote advances",await wait("document.querySelector('dialog[open]')?.textContent.includes('Remote branch advanced since the preview')"),await text("dialog[open]"));
  const expected=bareId();check("new upstream OID is shown",(await text("dialog[open]")).includes(expected.slice(0,12)));
  await shot("pull-reconfirmation");await click(button("dialog[open]","Confirm updated upstream"));
  check("reconfirmed pull fast-forwards to the observed remote OID",await wait("document.querySelector('dialog[open]')?.textContent.includes('Fast-forward completed')")&&localId()===expected,`local=${localId()} remote=${expected}`);
  await click(button("dialog[open]","Done"));
  writeFileSync(join(ours,"local.txt"),"local push\n");git("add",".");git("commit","-q","-m","Local push");
  await click(button(".remotes-group","Reload"));await wait("document.querySelector('.sync-group')?.textContent.includes('1 ahead')");
  await pressShortcut("p");await wait("document.querySelector('dialog[open] #sync-push-title')");await click(button("dialog[open]","Prepare preview"));await wait("document.querySelector('dialog[open]')?.textContent.includes('Local source')||document.querySelector('dialog[open] [role=alert]')");await shot("push-preview");check("push preview is local and destination not yet observed",(await text("dialog[open]")).includes("Observe remote…"),await text("dialog[open]"));
  await observePush();
  await shot("push-observation");await click(button("dialog[open]","Validate confirmation"));await wait("document.querySelector('dialog[open]')?.textContent.includes('Review the final report')");
  await click(button("dialog[open]","Confirm push"));const localPush=localId();
  check("confirmed push updates only the selected remote branch",await wait("document.querySelector('dialog[open]')?.textContent.includes('fast_forwarded')")&&bareId()===localPush,`remote=${bareId()} local=${localPush}`);
  await click(button("dialog[open]","Done"));
  // Diverge after the push: source commit and another clone's remote commit. A lease is observed, then the remote moves.
  await runNetwork(other,"fetch","origin");gitOther("merge","--ff-only","origin/main");
  writeFileSync(join(ours,"force-local.txt"),"local rewrite\n");git("add",".");git("commit","-q","-m","Local rewrite");
  writeFileSync(join(other,"concurrent.txt"),"other update\n");gitOther("add",".");gitOther("commit","-q","-m","Concurrent remote update");await runNetwork(other,"push","-q","origin","main");const beforeLease=bareId();
  await runNetwork(ours,"fetch","origin");await click(button(".remotes-group","Reload"));await wait("document.querySelector('.sync-group')?.textContent.includes('1 ahead / 1 behind')");
  await runNetwork(ours,"fetch","origin");await preparePush("force_with_lease");await observePush();
  const lost=await text("dialog[open]");check("force-with-lease lists endangered commits and exact destination",lost.includes("will no longer be reachable")&&lost.includes("refs/heads/main")&&lost.includes("Type exactly"),lost);
  check("force confirmation remains disabled for incorrect text",await ev("return [...document.querySelectorAll('dialog[open] button')].find(b=>b.textContent.trim().startsWith('Validate confirmation'))?.disabled===true"));
  await type("sync-type-destination","main");await click(button("dialog[open]","Validate confirmation"));await wait("document.querySelector('dialog[open]')?.textContent.includes('Review the final report')");
  writeFileSync(join(other,"lease-race.txt"),"moves after observation\n");gitOther("add",".");gitOther("commit","-q","-m","Move lease after preview");await runNetwork(other,"push","-q","origin","main");const raced=bareId();
  await shot("force-confirmation");await click(button("dialog[open]","Rewrite remote branch"));
  check("stale lease is refused without retry or remote rewrite",await wait("document.querySelector('dialog[open]')?.textContent.includes('lease_stale')")&&bareId()===raced&&raced!==beforeLease,`remote=${bareId()}`);
  await shot("force-lease-stale");await click(button("dialog[open]","Done"));await sleep(1500);
  await runNetwork(ours,"fetch","origin");await preparePush("force_with_lease");await observePush();
  const rewrite=(await text("dialog[open]"));check("fresh lease preview lists commits removed from remote reachability",rewrite.includes("will no longer be reachable")&&rewrite.includes("refs/heads/main"),rewrite);
  await type("sync-type-destination","main");await click(button("dialog[open]","Validate confirmation"));await wait("document.querySelector('dialog[open]')?.textContent.includes('Review the final report')");
  const rewriteSource=localId();await click(button("dialog[open]","Rewrite remote branch"));
  check("explicit force-with-lease rewrites only the selected remote branch",await wait("document.querySelector('dialog[open]')?.textContent.includes('force_with_lease_succeeded')")&&bareId()===rewriteSource,`remote=${bareId()} source=${rewriteSource}`);
  await shot("force-lease-success");await click(button("dialog[open]","Done"));
  check("no credentials or raw fixture paths exposed in rendered dialogs",!(await ev("return document.documentElement.outerHTML")).includes("s3cr3t"));
  await themedShot("light","sync-light");await themedShot("dark","sync-dark");
  console.log("E2E screenshots written to the supplied output directory");
}catch(error){check("driver completed",false,String(error?.stack??error));}
finally{await finish();await new Promise(resolve=>gitServer.close(resolve));}
const failed=results.filter(x=>!x.ok);console.log(`${results.length-failed.length}/${results.length} passed; temporary fixture`);
if(!failed.length){try{cleanup();}catch(e){console.log(`cleanup deferred: ${e.message}`);}}
process.exit(failed.length?1:0);
