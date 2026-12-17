export type DeletionSnapshot = { refname: string | null; ref_object_id: string | null };

export function creationTarget(selectedCommitId: string | null, head: string | null): string {
  return selectedCommitId ?? head ?? "";
}

export function deleteSnapshotMatches(
  selected: DeletionSnapshot,
  prepared: DeletionSnapshot,
): boolean {
  return selected.refname === prepared.refname && selected.ref_object_id === prepared.ref_object_id;
}

/** GM-103: what `prepare_tag_checkout` returns; sent back unchanged with its token. */
export type CheckoutPreparation = {
  repository: string; repository_id: string; name: string; refname: string; ref_object_id: string;
  mode: "lightweight" | "annotated"; commit_id: string; commit_subject: string;
  head_branch: string | null; head_id: string | null; blocker: string | null; token: string;
};
export type CheckoutSnapshot = DeletionSnapshot & { commit_id: string | null };

/** HEAD as the checkout dialog names it. */
export function checkoutHeadLabel({ head_branch, head_id }: Pick<CheckoutPreparation, "head_branch" | "head_id">): string {
  if (head_branch && head_id) return `branch ${head_branch} at ${head_id}`;
  if (head_branch) return `unborn branch ${head_branch}`;
  return `detached HEAD at ${head_id ?? "an unknown commit"}`;
}

/** Confirmation needs the preparation of the tag the dialog still shows, nothing blocking it, and no other action. */
export function checkoutConfirmable(selected: CheckoutSnapshot, prepared: CheckoutPreparation | null, busy: boolean): boolean {
  return !busy && prepared !== null && prepared.blocker === null && selected.commit_id !== null
    && prepared.refname === selected.refname && prepared.ref_object_id === selected.ref_object_id
    && prepared.commit_id === selected.commit_id;
}
