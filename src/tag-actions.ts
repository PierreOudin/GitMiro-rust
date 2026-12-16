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
