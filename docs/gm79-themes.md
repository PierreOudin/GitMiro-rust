# GM-79: light/dark, Dark Blue and custom JSON themes (T5.1.3)

Task GM-79 (US5.1 / GM-38). Builds on the GM-44 audit ([gm44-customizations-provenance.md](gm44-customizations-provenance.md),
section 3) and the GM-77 settings file ([gm77-settings-storage.md](gm77-settings-storage.md)).
Code: `src/theme.ts`, `src/ThemeSettings.tsx`, `src/main.tsx`, `src/index.css`, `src-tauri/src/settings.rs`.

## Kotlin reference (read, not run)

| Source | Revision | What it settles |
|---|---|---|
| `app/.../theme/ColorsScheme.kt` | `Isipharm/GitMiro@17ebdde5` | 28 required colors, required `isLight`, optional `graphColors` (default `defaultGraphColors`); colors serialized `%08X` (ARGB) and read with `toLong(16)` then `Color(Long)` |
| `app/.../theme/Color.kt` | `17ebdde5` | Graphite light/dark palettes, `darkBlueTheme`, `defaultGraphColors` |
| `app/.../theme/Theme.kt` | `17ebdde5` | `Light`, `Dark`, `DarkBlue`, `Custom` (fallback: dark when the custom theme is missing); an empty `graphColors` falls back to the defaults |
| `domain/.../models/ui/Theme.kt`, `data/.../mappers/ThemeMapper.kt` | `17ebdde5` | persisted values `light`, `dark`, `dark_blue`, `custom` |
| `app/.../dialogs/settings/GlobalSettingsDialog.kt:643-680` | `17ebdde5` | theme drop-down; with Custom, a text field whose JSON is saved 1 s after typing stops, with no message when it is invalid |
| `README.md` "custom themes" example | `v1.0.8` (`55969783`) | 30 keys (28 colors, `isLight`, `graphColors`); `onPrimary` is `"FFFFFFFFF"` (9 digits). Copied verbatim to `tests/fixtures/kotlin-readme-v1.0.8-theme.json` |

Kotlin parsing details that matter for compatibility: `"456b00".toLong(16)` gives alpha `00` (transparent); a value longer
than 8 digits keeps its low 32 bits (`"FFFFFFFFF"` is white); `Json { ignoreUnknownKeys = true }` ignores extra keys.
The custom theme is JSON pasted in the settings, not the DataStore protobuf file (its import stays blocked, GM-77).

## What the app offers

A **Theme** button in the title bar opens a modal dialog: a `Colors` select with System, Light, Dark, Dark Blue, Custom.

- System (default) follows the OS and reacts while running (`matchMedia` change listener, `useSyncExternalStore`).
- Light and Dark are the existing Rust Graphite palettes of `index.css`, unchanged.
- Dark Blue is the Kotlin `darkBlueTheme`, mapped like a custom theme.
- Custom shows a text area (prefilled with the saved custom theme), **Preview**, and **Load file…** (an HTML file input:
  the user picks the file, nothing is read without that action; no new Tauri capability).
- Every choice previews on the whole window at once. **Save** writes `settings.json`; **Cancel** or Escape puts the
  saved theme back. Focus starts on the select and returns to the Theme button on close; errors are `role="alert"`,
  readability changes `role="status"`, the text area gets `aria-invalid` and `aria-describedby`.
- An invalid JSON shows every problem and keeps the current colors; Save refuses it, so `settings.json` is unchanged.
- Pasted JSON is saved only with Custom selected; saving another theme keeps the previously saved custom theme.

## Engine

- `main.tsx` calls `load_settings` before the first render and applies the theme, so the UI never starts in the wrong
  colors (only the empty window before the script runs uses the dark default).
- `resolveTheme(settings, systemLight)` returns a base (`light`/`dark`), CSS tokens, graph colors and readability
  notes. `applyTheme` sets `data-theme` on `<html>` and the tokens through CSSOM (`style.setProperty`), which the
  `style-src 'self'` CSP allows; it removes the previous theme's tokens. No `innerHTML`; no CSS text from the user.
- `index.css`: Graphite dark on `:root`, Graphite light on `:root[data-theme="light"]` (replaces the former
  `prefers-color-scheme` media query, now resolved in JS), `color-scheme` per base so native controls follow.
  New tokens with Graphite defaults, so Light and Dark look exactly as before: `--status-removed`, `--status-modified`,
  `--status-conflicting`, `--diff-added`, `--diff-removed`, `--backdrop`.
- The commit graph takes its colors from the resolved theme (`CommitGraph colors=…`); the former `GRAPH_COLORS`
  constant is Kotlin `defaultGraphColors`, kept for every built-in theme.

## Kotlin keys to CSS tokens

Only tokens GitMiro Rust draws with are set; the rest are kept in the saved JSON (so it can be pasted back into Kotlin)
but have no visual effect. This is not pixel parity with Compose.

| Kotlin key | GitMiro Rust token | Used for |
|---|---|---|
| `background` | `--surface-window` | window, inputs, hunk headers |
| `surface` | `--surface` | title bar, panes, dialogs, diff |
| `onBackground` | `--ink` | text; also derives `--surface-hover` (8%) and `--border` (14%, as Kotlin draws borders with `onBackground` at 14% alpha) |
| `onBackgroundSecondary` | `--ink-muted` | secondary text |
| `primary` | `--accent` | primary buttons, focus rings, selected markers, branch label |
| `onPrimary` | `--on-accent` | primary button labels (`--accent-hover` is derived from the accent, away from this label) |
| `backgroundSelected` | `--accent-soft` | selected diff lines, branch label and tag chips |
| `error` | `--error` | error messages |
| `addFile` | `--success`, added status | "added" status |
| `deletedFile` | `--status-removed` | "removed" status |
| `modifiedFile` | `--status-modified` | "modified" status (Graphite keeps it muted) |
| `conflictingFile` | `--status-conflicting` | "conflicting" status |
| `diffLineAdded`, `diffLineRemoved` | `--diff-added`, `--diff-removed` | added and removed diff lines |
| `dialogOverlay` | `--backdrop` | modal backdrop |
| `isLight` | `data-theme`, `color-scheme` | base palette and native controls |
| `graphColors` | graph lanes | absent or empty: `defaultGraphColors` (as Kotlin) |
| `primaryVariant`, `secondary`, `onSecondary`, `onError`, `secondarySurface`, `tertiarySurface`, `normalScrollbar`, `hoverScrollbar`, `diffContentAdded`, `diffContentRemoved`, `diffKeyword`, `diffAnnotation`, `diffComment` | none | no matching element: no intra-line diff, no syntax highlighting, native scrollbars, no secondary/tertiary surfaces or filled error buttons |

## Validation (strict, both sides)

The page (`parseKotlinTheme`, readable messages naming each key) and Rust (`CustomTheme`, checked again on every
`save_settings` and on load) accept:

- one JSON object, at most 64 KB of text (the README example is about 1.3 KB); empty input is refused;
- exactly the 30 Kotlin keys: all 28 colors and `isLight` required; `graphColors` optional, a list of at most 32
  colors (empty allowed: defaults); unknown keys refused (`--ink`, `background-image`, `__proto__`...);
- colors: exactly 8 hexadecimal digits `AARRGGBB`, any case, stored uppercase as Kotlin writes them. Refused, each with
  its own message: 6 digits (no alpha: the message suggests `FF` + value), any other length, `#`, CSS functions,
  spaces, numbers, `null`;
- `isLight`: a JSON boolean.

Conversion: `AARRGGBB` becomes `#RRGGBB` (opaque) or `#RRGGBBAA`. Only validated digits reach CSS.

### Readability fallback

Custom and Dark Blue colors are checked with the WCAG contrast ratio, alpha composited over the window:
text tokens (`--ink`, `--ink-muted`, `--error`, `--success`, the status colors) need 4.5:1 on both `background` and
`surface`, the accent 3:1, button labels 4.5:1 on the accent, text 4.5:1 on selected and diff line backgrounds.
A failing color is moved in 10% steps toward black or white (or the background toward the panel) until it passes; the
hue is kept and the dialog lists each change. The saved JSON keeps the original values.

Dark Blue gets four such changes (Kotlin values are below the WCAG minimum on its `#1d2630` panels):
`error` and `deletedFile` `#c93838` to `#d97474` (3.0:1), `modifiedFile` `#0070d8` to `#4d9be4` (3.1:1), `primary`
`#0169cb` to `#1a78d0` (2.8:1). Every other Dark Blue color is the Kotlin value.

## Compatibility decisions (to confirm at review)

1. **The README v1.0.8 example is refused as is**: its `onPrimary` has 9 digits. Kotlin silently keeps the last 8;
   GitMiro Rust names the key and asks for 8 digits. Fixing that one value imports it. Alternative if the owner prefers:
   accept longer values with Kotlin's truncation.
2. Unknown keys are refused (Kotlin ignores them), so a typo in a key name is reported instead of silently ignored.
3. 6-digit colors are refused (Kotlin would make them transparent).
4. System is added (Kotlin has no such choice) and is the default, as in GM-77.
5. Light and Dark stay the Rust Graphite CSS palettes with `defaultGraphColors`; the Kotlin Graphite `graphColors`
   (violet, pink...) are not adopted, to keep the current look.
6. Dark Blue is adjusted for contrast (above), so it is not pixel-identical to Kotlin.

## Settings version 2 and migration

```json
{
  "custom_theme": null,
  "theme": "system",
  "version": 2
}
```

- `theme`: `system`, `light`, `dark`, `dark_blue`, `custom` (Kotlin's persisted names).
- `custom_theme`: `null` or the Kotlin JSON object above. Required key; kept when another theme is chosen so Custom can
  be picked again. `theme: custom` with `custom_theme: null` is invalid (refused on save, kept aside on load).
- Version 1 (`system`/`light`/`dark` only) is migrated **in memory on load**: same theme, `custom_theme: null`, no
  notice, the file is not written. The next save writes version 2. Loading twice gives the same result, and saving the
  migrated settings twice gives identical bytes. A version 1 file is never treated as invalid or kept aside.
- Unchanged GM-77 rules: version 3 or later is never replaced; unreadable files are never replaced; corrupt files are
  kept aside as `settings.invalid-<unix seconds>.json` before a save; atomic temporary file + rename. A version 1 file
  with a value version 1 never had (`dark_blue`) is invalid, not migrated.
- Downgrade: a GM-77 build reading a version 2 file reports it as written by a newer GitMiro and never overwrites it.
- WebView data (recent repositories) and the identifier `com.isipharm.gitmiro` are untouched.

## Tests

Unit (any OS):

- `cargo test` (settings): v1 to v2 for `system`, `light`, `dark` (no write on load, idempotent save, nothing kept
  aside), v2 reload with a custom theme and its Kotlin keys, newer version 3 never replaced, corrupt and invalid v2
  files (custom without colors, bad color) kept aside with a notice that never echoes the file, failed and interrupted
  saves, Custom without colors refused without touching the file, Kotlin format (README example, 9 and 6 digits, `#`,
  number, injection strings, unknown keys, `graphColors` absent/empty/32/33/not a list).
- `npm test` (`tests/theme.test.mjs`, 10 tests): README v1.0.8 verbatim (one error, on `onPrimary`), normalization,
  missing keys and wrong types, alpha errors, `graphColors` cases, size/empty/non-object, CSS/script/prototype
  injection (and every token value is a hex color or a fixed `color-mix`), the five modes and System both ways,
  readability fallback reaching 4.5:1, `applyTheme` replacing the previous tokens.

Real app, Windows 11 (release exe, WebView2; isolated WebView profile and Git config; the real
`%APPDATA%\com.isipharm.gitmiro` folder did not exist, was created by the run and removed after):
`docs/gm79/e2e-themes.mjs`, 33/33 checks. It covers: a v1 `light` file applied at startup and left untouched;
Light, Dark, Dark Blue and Custom chosen with the keyboard, applied without restart and saved as version 2; Kotlin
Dark Blue surfaces; README v1.0.8 verbatim refused with the `onPrimary` message, current colors kept, Save writes
nothing; a CSS injection attempt refused; Custom preview, then Escape restoring the saved theme without writing;
Custom saved with its `graphColors` used by the graph; theme and recent repositories kept after closing the window
(WM_CLOSE) and relaunching; System following an emulated OS change light/dark/light live; focus on open, Tab order,
focus back on the Theme button.

Screenshots (`docs/gm79/screenshots/`): history + graph + status, diff, conflict view for Light, Dark, Dark Blue and
Custom (README palette); the theme dialog with the refusal, with the preview and its readability notes, and in System.

## Limits

- The OS change was emulated through DevTools (`prefers-color-scheme`), not by switching the Windows setting.
- macOS and Linux were not run (build and unit tests only where run); `color-scheme` and CSS `color-mix` need a
  recent WebKit there.
- Graph lane colors are not contrast-checked (as in Kotlin).
- The driver seeds recent repositories with a backslash path; opening it adds Git's forward-slash spelling as a second
  entry (exact-string dedupe that predates GM-79; a path picked in the folder dialog is stored once).
