import React from "react";
import ReactDOM from "react-dom/client";
import { invoke } from "@tauri-apps/api/core";
import App from "./App";
import { type LoadedSettings, DEFAULT_SETTINGS, applyTheme, resolveTheme } from "./theme";
import "./index.css";

// The saved theme is applied before the first render, so the window never starts in the wrong colors.
void invoke<LoadedSettings>("load_settings")
  .catch((error): LoadedSettings => ({ settings: DEFAULT_SETTINGS, notice: String(error) }))
  .then((loaded) => {
    applyTheme(resolveTheme(loaded.settings, window.matchMedia("(prefers-color-scheme: light)").matches));
    ReactDOM.createRoot(document.getElementById("root") as HTMLElement).render(
      <React.StrictMode>
        <App initialSettings={loaded} />
      </React.StrictMode>,
    );
  });
