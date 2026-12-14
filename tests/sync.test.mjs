import assert from "node:assert/strict";
import test from "node:test";
import { confirmPullArgs, errorMessage, phaseText, pullBranchArgs, pullOutcomeText, pushLocalPreviewArgs, runPull, runPush, shortOid } from "../src/sync.ts";

const A = "a".repeat(40);
function fakeInvoke(result) {
  const calls=[];
  const invoke=async(command,args)=>{calls.push([command,args]);if(result instanceof Error)throw result;return result;};
  return {invoke,calls};
}
function fakeListen(order) {
  return async(name,handler)=>{order.push(`listen:${name}`);handler({payload:{operation_id:"other",phase:"transferring",cancellable:true}});handler({payload:{operation_id:"op-1",phase:"fetching",cancellable:true}});return ()=>order.push("unlisten");};
}

test("pull and push listeners install before IPC and clean up on every exit", async()=>{
  const order=[]; const invoke=fakeInvoke({outcome:"up_to_date"}); const phases=[];
  const report=await runPull(invoke.invoke,fakeListen(order),"pull_branch",{path:"/repo"},"op-1",event=>phases.push(event));
  assert.equal(report.outcome,"up_to_date"); assert.deepEqual(order,["listen:pull-progress","unlisten"]);
  assert.deepEqual(phases.map(p=>p.operation_id),["op-1"]);
  const failed=fakeInvoke(new Error("IPC failed"));
  await assert.rejects(runPush(failed.invoke,fakeListen(order),{path:"/repo"},"op-1",()=>{}),/IPC failed/);
  assert.deepEqual(order,["listen:pull-progress","unlisten","listen:push-progress","unlisten"]);
});

test("sync presentation preserves unknowns and every defined pull outcome",()=>{
  for(const outcome of ["up_to_date","ahead","fast_forwarded","needs_confirmation","diverged","unrelated","upstream_gone","refused","fetch_failed","fetch_cancelled","cancelled","merge_failed","unknown"])
    assert.ok(pullOutcomeText({outcome}).length>0);
  assert.match(pullOutcomeText({outcome:"future"}),/Unknown pull result/);
  assert.equal(shortOid(A),A.slice(0,12));
  assert.equal(shortOid(null),"unknown");
  assert.equal(phaseText({phase:"fast_forwarding"}),"Fast-forwarding the local branch…");
  assert.equal(phaseText({phase:"updating_local_state"}),"Updating local tracking state…");
  assert.equal(errorMessage({kind:"security_refusal",message:"blocked safely"}),"blocked safely");
  assert.equal(errorMessage(new Error("IPC failed")),"IPC failed");
});

test("sync IPC builders retain Rust tokens, D4 operation id and exact refs",()=>{
  const preview={branches_token:"branches-token",remotes_token:"remotes-token",tracking_id:"b".repeat(40),head:{state:"attached",refname:"refs/heads/feature/x",id:A}};
  assert.deepEqual(pullBranchArgs("/repo",preview,"op-1"),{path:"/repo",branchesToken:"branches-token",remotesToken:"remotes-token",operationId:"op-1",refname:"refs/heads/feature/x",expectedId:A,upstreamId:"b".repeat(40)});
  assert.deepEqual(confirmPullArgs("/repo",{operation_id:"op-original"},"c".repeat(40)),{path:"/repo",operationId:"op-original",upstreamId:"c".repeat(40)});
  assert.deepEqual(pushLocalPreviewArgs("/repo","origin","feature/x","force_with_lease",false),{path:"/repo",request:{remote:"origin",destination:"refs/heads/feature/x",mode:"force_with_lease",set_upstream:false}});
});
