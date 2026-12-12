# GM-77: GitMiro Rust settings storage (T5.1.1)

Task GM-77 (US5.1 / GM-38). Builds on the GM-44 audit ([gm44-customizations-provenance.md](gm44-customizations-provenance.md),
section 4), which is not repeated here. Code: `src-tauri/src/settings.rs`, commands in `src-tauri/src/lib.rs`.

## Where each application keeps its data

| Data | GitMiro Rust (Tauri 2.12, identifier `com.isipharm.gitmiro`) | Kotlin GitMiro (GM-44, read from code) | Gitnuro |
|---|---|---|---|
| Settings | `app_config_dir()/settings.json`: Windows `%APPDATA%\com.isipharm.gitmiro`, macOS `~/Library/Application Support/com.isipharm.gitmiro`, Linux `~/.config/com.isipharm.gitmiro` | `%USERPROFILE%\gitmiro\user_prefs.preferences_pb` (DataStore protobuf) | `gitnuro` folders |
| Recent repositories | WebView `localStorage["gitmiro.recentRepositories"]`, in the WebView data folder (Windows and Linux: `app_local_data_dir()`, `%LOCALAPPDATA%\com.isipharm.gitmiro`; macOS: WKWebView default store) | `java.util.prefs` node `gitmiroConfig` (Windows registry) | idem with `gitnuro` names |
| Logs | none | `%LOCALAPPDATA%\gitmiro\logs\gitmiro.log` | `gitnuro.log` |
| Temporary files | none | `%APPDATA%\gitmiro\tmp` | `gitnuro\tmp` |

Paths are resolved by `tauri::path::PathResolver` (`app_config_dir` joins `dirs::config_dir()`, the Roaming known
folder on Windows, with the identifier; checked in the `tauri-2.12.5` and `dirs-7.0.0` sources). The settings file is in
another folder tree than the WebView data on Windows and Linux, and no folder named `gitmiro` or `gitnuro` is ever
resolved, so Rust settings cannot collide with Kotlin GitMiro, Gitnuro or the recent repositories.

Not created (YAGNI, no consumer today): log folder (Tauri `app_log_dir()` is reserved for it), temporary folder, cache.

## Format

GM-79 moved the file to version 2 (`theme` gains `dark_blue` and `custom`, new `custom_theme`) and migrates version 1
on load: see [gm79-themes.md](gm79-themes.md#settings-version-2-and-migration). Version 1, as GM-77 wrote it:

```json
{
  "theme": "system",
  "version": 1
}
```

Keys are written in alphabetical order (`serde_json` map); readers must not depend on the order.

- `theme`: `system` (default, what the UI does today), `light`, `dark`. It is the only setting: GM-79 is its first
  consumer and may extend it (Dark Blue, custom JSON). No setting is added without a consumer.
- No secret is ever stored: no password, token or proxy credential field exists, and unknown fields are rejected.
- Every field is required; unknown fields are rejected (`deny_unknown_fields`).
- Versioning rule: any change to the fields or to the values of a field bumps `version`, and `settings.rs` then
  migrates older versions on load. Version 1 is the first, so there is no migration code yet.

## Behavior

| Situation | Load | Save |
|---|---|---|
| No file (first launch) | defaults, no notice, nothing created | creates the folder and the file |
| Valid file | its settings | replaces it |
| Corrupt, truncated, unknown value or field, no or old version | defaults + notice | renames it to `settings.invalid-<unix seconds>.json`, then writes |
| Version newer than this build | defaults + notice | refused, file untouched (a downgrade must not erase a newer profile) |
| Unreadable (denied, or not a file) | defaults + notice | refused, nothing touched |
| Folder cannot be created or written | (as above) | error naming the path and the I/O error kind |

- Loading never writes.
- Saving writes `settings.json.<process id>.tmp`, flushes it (`sync_all`) and renames it over `settings.json`: an
  interrupted save leaves the previous file intact; a leftover `.tmp` is ignored by load (the next save of the same
  process replaces it; one left by a crashed process stays); a failed write removes the `.tmp` and keeps the old file.
  The temporary file is per process (GM-78 code review), so two processes never write into the same one.
- Notices and errors name the path and a line/column or I/O error kind, never the file content.
- Saves are serialized inside the process. Two GitMiro processes saving at the same instant can lose one save, but
  never leave a truncated `settings.json` (marked `ponytail:` in the code).

IPC (`tauri::generate_handler!`): `load_settings() -> { settings, notice }` and `save_settings(settings)`, where
`settings` is the whole typed object; the page cannot choose a path. GM-79's theme dialog is the first caller.

Nothing logs settings: GitMiro Rust has no log file.

## Import of Kotlin GitMiro preferences: not implemented (blocked)

GM-77 allows an import only from a verified sample. None is available:

- No Kotlin GitMiro profile on the development machine: `%USERPROFILE%\gitmiro`, `%APPDATA%\gitmiro`,
  `%LOCALAPPDATA%\gitmiro` and a `gitmiro` node under `HKCU\Software\JavaSoft\Prefs` do not exist (checked on
  2026-12-11).
- The DataStore protobuf layout was not checked against a real `user_prefs.preferences_pb`, and the `java.util.prefs`
  registry encoding of the recent repositories is not verified (GM-44 limits).
- No Rust protobuf reader is in the dependency tree.

Missing to unblock: one real `user_prefs.preferences_pb` (and a registry export of `gitmiroConfig` if recents are
wanted) from a Kotlin GitMiro install, with the secrets removed or the proxy disabled, plus the owner's choice of the
keys to import.

Proposed contract for the future import (not built):

- Trigger: an explicit "Import Kotlin GitMiro settings" action, never at startup.
- Source: `%USERPROFILE%\gitmiro\user_prefs.preferences_pb` opened read-only; never written, moved or locked longer
  than the read. Gitnuro files are never read.
- Keys (Kotlin `DataStoreAppSettingsRepository.kt` at `17ebdde5`): only keys that have a Rust setting at import time.
  Since GM-79 that is `theme` (`light`, `dark`, `dark_blue`, `custom`, same names) and `custom_theme` (the raw Kotlin
  JSON, imported only if it passes the GM-79 validation). Never imported: `proxy_host_password`, `proxy_host_user`, and any other credential or proxy
  key.
- Target: the import computes the new settings, then saves them with `save_settings` rules (atomic, never over a newer
  or unreadable file). Before replacing an existing `settings.json`, it copies it to
  `settings.before-import-<unix seconds>.json`.
- Idempotent: importing twice gives the same `settings.json`; a failure before the rename leaves the old file.
- Recent repositories: only after the registry encoding is verified; merged into the WebView list without removing
  existing entries.
