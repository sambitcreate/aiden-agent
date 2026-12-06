import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";
import tailwindcss from "@tailwindcss/vite";
import { resolve } from "node:path";
import { productionRendererCsp } from "./scripts/renderer-csp.js";

export default defineConfig(({ command }) => {
  const appDisplayName = command === "serve" ? "Aiden Agent Dev" : "Aiden Agent";
  return {
    plugins: [react(), tailwindcss(), productionRendererCsp()],
    base: "./",
    assetsInclude: ["**/*.wasm"],
    define: { __APP_DISPLAY_NAME__: JSON.stringify(appDisplayName) },
    build: {
      target: "chrome134",
      outDir: "build/renderer",
      emptyOutDir: true,
      // Hidden maps: emitted for release symbolication (uploaded as a CI
      // artifact) but never referenced from the shipped bundles, and the
      // packager excludes every *.map file from app.asar.
      sourcemap: "hidden",
      // Emit every asset (including small SVGs and the write-pty .wasm trampoline)
      // as a separate file rather than base64 data: URIs so CSS/JS chunks stay
      // lean and Chromium CSP connect-src 'self' never blocks data: fetches.
      assetsInlineLimit: 0,
      rollupOptions: {
        input: {
          "main-window": resolve(import.meta.dirname, "main-window.html"),
          pill: resolve(import.meta.dirname, "pill.html"),
          "quick-chat": resolve(import.meta.dirname, "quick-chat.html"),
          "bot-bubbles": resolve(import.meta.dirname, "bot-bubbles.html"),
          "visual-snapshot": resolve(import.meta.dirname, "visual-snapshot.html"),
        },
      },
    },
  };
});
