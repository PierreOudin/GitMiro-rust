import { invoke } from "@tauri-apps/api/core";
import { useRef, useState, useSyncExternalStore } from "react";
import {
  type KotlinTheme,
  type Settings,
  type ThemeMode,
  MAX_THEME_BYTES,
  THEME_MODES,
  parseKotlinTheme,
  resolveTheme,
} from "./theme";

function lightQuery() {
  return window.matchMedia("(prefers-color-scheme: light)");
}

function subscribeToSystemTheme(onChange: () => void) {
  const query = lightQuery();
  query.addEventListener("change", onChange);
  return () => query.removeEventListener("change", onChange);
}

// Stable, so React calls it only when the dialog is mounted.
function showModal(dialog: HTMLDialogElement | null) {
  dialog?.showModal();
}

/** Whether the OS asks for light colors; follows changes while GitMiro runs. */
export function useSystemLight() {
  return useSyncExternalStore(subscribeToSystemTheme, () => lightQuery().matches);
}

/** The theme dialog. Every change previews at once on the whole window; only Save writes `settings.json`, and Cancel
 * (or Escape) puts the saved theme back. */
export function ThemeDialog({ saved, notice, onPreview, onSaved, onClose }: {
  saved: Settings;
  notice: string | null;
  onPreview: (settings: Settings | null) => void;
  onSaved: (settings: Settings) => void;
  onClose: () => void;
}) {
  const [mode, setMode] = useState<ThemeMode>(saved.theme);
  const [text, setText] = useState(saved.custom_theme ? JSON.stringify(saved.custom_theme, null, 2) : "");
  // The last custom theme shown: the saved one, then each valid preview.
  const [custom, setCustom] = useState<KotlinTheme | null>(saved.custom_theme);
  const [errors, setErrors] = useState<string[]>([]);
  const [saving, setSaving] = useState(false);
  const [saveError, setSaveError] = useState<string | null>(null);
  const fileInputRef = useRef<HTMLInputElement>(null);
  const adjustments = mode === "custom" && custom ? resolveTheme({ theme: "custom", custom_theme: custom }, false).adjustments : [];

  function chooseMode(next: ThemeMode) {
    setMode(next);
    setErrors([]);
    setSaveError(null);
    if (next !== "custom") onPreview({ theme: next, custom_theme: saved.custom_theme });
    else if (custom) onPreview({ theme: "custom", custom_theme: custom });
  }

  /** Shows the pasted theme, or why it cannot be used; an invalid one leaves the current colors alone. */
  function preview(json: string) {
    const result = parseKotlinTheme(json);
    if ("errors" in result) {
      setErrors(result.errors);
      return null;
    }
    setErrors([]);
    setCustom(result.theme);
    onPreview({ theme: "custom", custom_theme: result.theme });
    return result.theme;
  }

  async function loadFile(file: File | undefined) {
    if (!file) return;
    if (file.size > MAX_THEME_BYTES) {
      setErrors([`${file.name} is larger than ${MAX_THEME_BYTES / 1024} KB; a Kotlin GitMiro theme is about 1.5 KB.`]);
      return;
    }
    const content = await file.text();
    setText(content);
    preview(content);
  }

  async function save() {
    const theme = mode === "custom" ? preview(text) : saved.custom_theme;
    if (mode === "custom" && !theme) return;
    const settings: Settings = { theme: mode, custom_theme: theme };
    setSaving(true);
    setSaveError(null);
    try {
      await invoke("save_settings", { settings });
      onSaved(settings);
    } catch (error) {
      setSaveError(String(error));
    } finally {
      setSaving(false);
    }
  }

  return (
    // A modal <dialog>: the page behind is inert. Escape presses Cancel (App's key handler).
    <dialog className="dialog theme-dialog" aria-labelledby="theme-title" ref={showModal}>
      <form
        onSubmit={(event) => {
          event.preventDefault();
          void save();
        }}
      >
        <h2 id="theme-title">Theme</h2>
        {notice && <p className="muted">{notice}</p>}
        <label htmlFor="theme-mode">Colors</label>
        <select id="theme-mode" value={mode} disabled={saving} autoFocus onChange={(event) => chooseMode(event.target.value as ThemeMode)}>
          {THEME_MODES.map(({ mode, label }) => <option key={mode} value={mode}>{label}</option>)}
        </select>
        {mode === "custom" && (
          <>
            <label htmlFor="theme-json">Kotlin GitMiro theme (JSON)</label>
            <p id="theme-json-hint" className="muted theme-hint">
              28 colors in AARRGGBB, isLight and an optional graphColors list, as in the Kotlin GitMiro README.
            </p>
            <textarea
              id="theme-json"
              value={text}
              disabled={saving}
              spellCheck={false}
              aria-describedby={errors.length ? "theme-json-hint theme-errors" : "theme-json-hint"}
              aria-invalid={errors.length > 0}
              onChange={(event) => {
                setText(event.target.value);
                setErrors([]);
              }}
            />
            <div className="actions">
              <button className="button button-secondary" type="button" disabled={saving} onClick={() => preview(text)}>
                Preview
              </button>
              <button className="button button-secondary" type="button" disabled={saving} onClick={() => fileInputRef.current?.click()}>
                Load file…
              </button>
              <input
                ref={fileInputRef}
                type="file"
                accept=".json,application/json"
                hidden
                onChange={(event) => {
                  void loadFile(event.target.files?.[0]);
                  event.target.value = ""; // the same file can be chosen again
                }}
              />
            </div>
            {errors.length > 0 && (
              <div id="theme-errors" className="error-message" role="alert">
                <p>The theme cannot be used; the current colors are kept:</p>
                <ul>{errors.map((error) => <li key={error}>{error}</li>)}</ul>
              </div>
            )}
            {adjustments.length > 0 && (
              <div className="muted" role="status">
                <p>Changed for readability:</p>
                <ul>{adjustments.map((adjustment) => <li key={adjustment}>{adjustment}</li>)}</ul>
              </div>
            )}
          </>
        )}
        {saveError && <p className="error-message" role="alert">{saveError}</p>}
        <footer>
          <button
            className="button button-secondary"
            type="button"
            data-cancel
            disabled={saving}
            onClick={() => {
              onPreview(null);
              onClose();
            }}
          >
            Cancel
          </button>
          <button className="button button-primary" type="submit" disabled={saving}>{saving ? "Saving…" : "Save"}</button>
        </footer>
      </form>
    </dialog>
  );
}
