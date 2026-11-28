import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";

// https://vite.dev/config/
export default defineConfig({
  plugins: [react()],
  // Keeps Rust errors visible in `tauri dev`.
  clearScreen: false,
  server: {
    // The fixed port Tauri loads (devUrl in tauri.conf.json).
    port: 1420,
    strictPort: true,
    watch: {
      ignored: ["**/src-tauri/**"],
    },
  },
});
