import base from "../../../../playwright.config";
import { fileURLToPath } from "node:url";

export default {
  ...base,
  globalSetup: fileURLToPath(new URL("../../../../tests/e2e/global-setup.ts", import.meta.url)),
  reporter: "line",
  testDir: ".",
  testMatch: "reference.spec.ts",
  outputDir: "../../../../test-results/rune-ui-reference",
  retries: 0,
  timeout: 120_000,
};
