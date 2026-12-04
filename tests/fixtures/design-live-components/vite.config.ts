import react from "@vitejs/plugin-react";
import { defineConfig } from "vite";

export default defineConfig({
  // Deliberately configured in the fixture so the E2E can assert the board
  // runner overrides cacheDir to userData and leaves both .vite-cache and
  // node_modules/.vite completely untouched (B2).
  cacheDir: ".vite-cache",
  plugins: [react()],
});
