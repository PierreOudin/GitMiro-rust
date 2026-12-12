// GM-89: the page side of the branch commands of GM-87/GM-88 (docs/gm87-branches-backend.md,
// docs/gm88-branches-backend.md). Results are snake_case, command arguments camelCase (Tauri default).

export type Head =
  | { state: "attached"; refname: string; name: string; id: string }
  | { state: "detached"; id: string }
  | { state: "unborn"; refname: string; name: string };
export type Upstream = { refname: string; name: string; gone: boolean; ahead: number | null; behind: number | null };
export type UpstreamConfig = { remote: string | null; merge: string | null };
export type Branch = {
  refname: string;
  name: string;
  id: string;
  symbolic_target: string | null;
  current: boolean;
  upstream: Upstream | null;
  config: UpstreamConfig;
  worktree: string | null;
};
export type Branches = { head: Head; local: Branch[]; remote: Branch[]; token: string };

export type BranchAction = "checkout" | "create" | "track" | "rename" | "delete" | "upstream" | "unupstream";
/** What a dialog was opened on: a branch (`refname`, as the list showed it at `shownId`), or HEAD (`null`, create). */
export type BranchRequest = { action: BranchAction; refname: string | null; shownId: string | null };
/** The fresh read a confirmation shows and sends back: `branch` null means HEAD. */
export type Snapshot = { branches: Branches; branch: Branch | null };
export type Invoke = <T>(command: string, args?: Record<string, unknown>) => Promise<T>;

export const ACTION_LABELS: Record<BranchAction, string> = {
  checkout: "Switch to",
  create: "New branch from here",
  track: "Create local branch",
  rename: "Rename",
  delete: "Delete",
  upstream: "Set upstream",
  unupstream: "Remove upstream",
};

export const shortId = (id: string) => id.slice(0, 7);
const isRemote = (branch: Branch) => branch.refname.startsWith("refs/remotes/");
export const hasConfig = ({ config }: Branch) => config.remote !== null || config.merge !== null;

export function headText(head: Head) {
  if (head.state === "attached") return `On ${head.name} at ${shortId(head.id)}`;
  if (head.state === "detached") return `Detached HEAD at ${shortId(head.id)}`;
  return `On ${head.name}, no commit yet`;
}

/** Ahead/behind of a present upstream; `null` is unknown, never shown as 0. */
export function aheadBehindText({ ahead, behind }: Upstream) {
  if (ahead === null || behind === null) return "ahead/behind unknown";
  return ahead === 0 && behind === 0 ? "up to date with it" : `${ahead} ahead, ${behind} behind`;
}

export function configText({ name, config }: Branch) {
  return `branch.${name}.remote = ${config.remote ?? "(not set)"}, branch.${name}.merge = ${config.merge ?? "(not set)"}`;
}

/** The four upstream states of a local branch (GM-88): none, present, gone, set but not mappable to a ref. */
export function trackingState(branch: Branch): "none" | "present" | "gone" | "unmapped" {
  if (branch.upstream) return branch.upstream.gone ? "gone" : "present";
  return hasConfig(branch) ? "unmapped" : "none";
}

/** One sentence on what the branch tracks; `null` for a remote-tracking branch. */
export function trackingText(branch: Branch): string | null {
  if (branch.symbolic_target) return `Points to ${branch.symbolic_target}: no action applies to it.`;
  if (isRemote(branch)) return null;
  const { upstream } = branch;
  switch (trackingState(branch)) {
    case "gone": return `Tracks ${upstream!.name}, which no longer exists: ahead/behind unknown.`;
    case "present": return `Tracks ${upstream!.name}: ${aheadBehindText(upstream!)}.`;
    case "unmapped": return `Upstream settings Git cannot map to a branch: ${configText(branch)}.`;
    default: return "No upstream.";
  }
}

/** Short marks for the sidebar; the details under a selected branch spell them out. */
export function branchBadges(branch: Branch): string[] {
  if (branch.symbolic_target) return [`→ ${branch.symbolic_target.replace(/^refs\/(heads|remotes)\//, "")}`];
  const badges = branch.current ? ["current"] : [];
  const { upstream } = branch;
  const state = isRemote(branch) ? "none" : trackingState(branch);
  if (state === "gone") badges.push("gone");
  else if (state === "unmapped") badges.push("unmapped");
  else if (state === "present" && (upstream!.ahead === null || upstream!.behind === null)) badges.push("↑? ↓?");
  else if (state === "present" && (upstream!.ahead || upstream!.behind)) badges.push(`↑${upstream!.ahead} ↓${upstream!.behind}`);
  if (branch.worktree) badges.push("worktree");
  return badges;
}

/** The actions a branch offers (each shown, disabled with its reason when it cannot apply). */
export function branchActions(branch: Branch): BranchAction[] {
  if (branch.symbolic_target) return [];
  return isRemote(branch) ? ["track"] : ["checkout", "create", "rename", "delete", "upstream", "unupstream"];
}

/** Why `action` cannot apply to `branch` (null: HEAD), or null. Rust checks again; this only avoids offering what it
 * would always refuse. */
export function actionBlocker(action: BranchAction, branch: Branch | null, head: Head): string | null {
  if (!branch) return head.state === "unborn" ? "HEAD has no commit yet: make a first commit before creating a branch." : null;
  if (branch.symbolic_target) return `${branch.name} is a symbolic reference to ${branch.symbolic_target}: no action applies to it.`;
  if ((action === "track") !== isRemote(branch)) return `${ACTION_LABELS[action]} does not apply to ${branch.name}.`;
  const elsewhere = `${branch.name} is checked out in another worktree (${branch.worktree}).`;
  switch (action) {
    case "checkout": return branch.current ? `${branch.name} is already the current branch.` : branch.worktree && elsewhere;
    case "rename": return branch.worktree && elsewhere;
    case "delete": return branch.current
      ? `${branch.name} is the current branch: switch to another branch before deleting it.`
      : branch.worktree && elsewhere;
    case "unupstream": return hasConfig(branch) ? null : `${branch.name} has no upstream.`;
    default: return null;
  }
}

/** Upstream candidates: remote-tracking branches (never a symbolic one or `*\/HEAD`) and the other local branches. */
export function upstreamTargets(branches: Branches, branch: Branch): Branch[] {
  return [
    ...branches.remote.filter((target) => !target.symbolic_target && !target.refname.endsWith("/HEAD")),
    ...branches.local.filter((target) => !target.symbolic_target && target.refname !== branch.refname),
  ];
}

/** The target preselected: the current upstream, else a remote-tracking branch of the same name, else none. */
export function defaultUpstream(branches: Branches, branch: Branch): string {
  const targets = upstreamTargets(branches, branch);
  return (targets.find((target) => target.refname === branch.upstream?.refname)
    ?? targets.find((target) => isRemote(target) && trackingName(target) === branch.name))?.refname ?? "";
}

/** The local name proposed for a remote-tracking branch: `origin/feature/x` -> `feature/x`. Rust validates it. */
export function trackingName(remote: Branch) {
  return remote.name.slice(remote.name.indexOf("/") + 1);
}

/** Reads the branches again when a confirmation opens, and finds what it was opened on in that read. Throws the
 * reason when it no longer exists or no longer accepts the action. */
export async function readSnapshot(invoke: Invoke, path: string, request: BranchRequest): Promise<Snapshot> {
  const branches = await invoke<Branches>("list_branches", { path });
  if (request.refname === null) {
    const blocker = actionBlocker(request.action, null, branches.head);
    if (blocker) throw blocker;
    return { branches, branch: null };
  }
  const branch = [...branches.local, ...branches.remote].find((candidate) => candidate.refname === request.refname);
  if (!branch) throw `${request.refname.replace(/^refs\/(heads|remotes)\//, "")} no longer exists. Nothing was changed.`;
  const blocker = actionBlocker(request.action, branch, branches.head);
  if (blocker) throw blocker;
  return { branches, branch };
}

export type Mutation = { command: string; args: Record<string, unknown>; running: string; done: string };

/** The command for a confirmed dialog, built only from the snapshot it showed and what the user typed or chose. */
export function branchMutation(action: BranchAction, { branches, branch }: Snapshot, input: { name: string; target: string }): Mutation {
  const { token } = branches;
  if (action === "create") {
    const head = branches.head;
    const startId = branch?.id ?? (head.state === "unborn" ? null : head.id);
    if (!startId) throw "HEAD has no commit yet. Nothing was changed.";
    return {
      command: "create_branch",
      args: { name: input.name, startId, token },
      running: `Creating ${input.name}…`,
      done: `Created ${input.name} and switched to it`,
    };
  }
  if (!branch) throw "No branch was chosen. Nothing was changed.";
  const target = { refname: branch.refname, expectedId: branch.id, token };
  switch (action) {
    case "checkout":
      return { command: "checkout_branch", args: target, running: `Switching to ${branch.name}…`, done: `Switched to ${branch.name}` };
    case "track":
      return {
        command: "create_tracking_branch",
        args: { remoteRefname: branch.refname, expectedId: branch.id, name: input.name, token },
        running: `Creating ${input.name} from ${branch.name}…`,
        done: `Created ${input.name}, tracking ${branch.name}, and switched to it`,
      };
    case "rename":
      return {
        command: "rename_branch",
        args: { refname: branch.refname, expectedId: branch.id, newName: input.name, token },
        running: `Renaming ${branch.name} to ${input.name}…`,
        done: `Renamed ${branch.name} to ${input.name}`,
      };
    case "delete":
      return { command: "delete_branch", args: target, running: `Deleting ${branch.name}…`, done: `Deleted ${branch.name}` };
    case "upstream":
    case "unupstream": {
      const upstream = action === "upstream"
        ? upstreamTargets(branches, branch).find((candidate) => candidate.refname === input.target)
        : null;
      if (action === "upstream" && !upstream) throw "Choose the upstream branch. Nothing was changed.";
      return {
        command: "set_branch_upstream",
        args: {
          refname: branch.refname,
          expectedId: branch.id,
          expectedConfig: branch.config,
          expectedUpstream: branch.upstream?.refname ?? null,
          upstreamRefname: upstream?.refname ?? null,
          upstreamId: upstream?.id ?? null,
          token,
        },
        running: upstream ? `Setting the upstream of ${branch.name} to ${upstream.name}…` : `Removing the upstream of ${branch.name}…`,
        done: upstream ? `${branch.name} now tracks ${upstream.name}` : `Removed the upstream of ${branch.name}`,
      };
    }
  }
}

/** Runs a confirmed mutation once (never retried), then reads the repository again: from its result on success, with
 * `open_repository` after an error (the action may have partly happened), and the branches in both cases. */
export async function runBranchMutation<Summary>(invoke: Invoke, path: string, { command, args }: Mutation) {
  let summary: Summary | null = null;
  let error: string | null = null;
  let reloadError: string | null = null;
  try {
    summary = await invoke<Summary>(command, { path, ...args });
  } catch (failure) {
    error = String(failure);
    try {
      summary = await invoke<Summary>("open_repository", { path });
    } catch (failure) {
      reloadError = String(failure);
    }
  }
  let branches: Branches | null = null;
  let branchesError: string | null = null;
  try {
    branches = await invoke<Branches>("list_branches", { path });
  } catch (failure) {
    branchesError = String(failure);
  }
  return { summary, error, reloadError, branches, branchesError };
}

/** Drops answers that no longer apply: any request made for another (or a reopened) repository, and, for
 * `latestWins` requests, every one but the last. */
export function createRequestGuard() {
  let repository: string | null = null;
  let generation = 0;
  let latest = 0;
  return {
    setRepository(path: string | null) {
      repository = path;
      generation++;
    },
    begin(path: string, latestWins = false) {
      const opened = generation;
      const id = latestWins ? ++latest : latest;
      return () => opened === generation && repository === path && (!latestWins || id === latest);
    },
  };
}
