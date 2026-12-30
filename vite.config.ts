import { resolve } from "node:path";
import { defineConfig } from "vite";

// Tauri expects a fixed port; tauri.conf.json's devUrl must match (frontend.md).
const host = process.env.TAURI_DEV_HOST;

export default defineConfig({
  // The circle, the banner, the window, the debug window, the note pop-up and onboarding (frontend.md).
  input: {
    circle: resolve(import.meta.dirname, "circle.html"),
    banner: resolve(import.meta.dirname, "banner.html"),
    main: resolve(import.meta.dirname, "main.html"),
    debug: resolve(import.meta.dirname, "debug.html"),
    note: resolve(import.meta.dirname, "note.html"),
    onboarding: resolve(import.meta.dirname, "onboarding.html"),
  },
  clearScreen: false,
  server: {
    port: 1420,
    strictPort: true,
    host: host || false,
    hmr: host ? { protocol: "ws", host, port: 1421 } : undefined,
    watch: { ignored: ["**/src-tauri/**"] },
  },
  envPrefix: ["VITE_", "TAURI_ENV_*"],
  build: {
    minify: !process.env.TAURI_ENV_DEBUG,
    sourcemap: !!process.env.TAURI_ENV_DEBUG,
  },
});
