/** What `reveal_in_file_manager` asked the file manager to do (`reveal.rs`). */
export type Revealed = "selected" | "missing" | "folderOnly";

/** Status line after a reveal; a file that is no longer on disk only gets its closest folder opened. */
export function revealMessage(path: string, revealed: Revealed) {
  switch (revealed) {
    case "selected":
      return `Showing ${path} in the file explorer`;
    case "missing":
      return `${path} is not on disk; opened its closest existing folder`;
    case "folderOnly":
      return `Opened the folder of ${path}; the file explorer could not select it`;
  }
}
