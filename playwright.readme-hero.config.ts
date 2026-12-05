import type { PlaywrightTestConfig } from "@playwright/test";
import base from "./playwright.config";

/** Stages the README hero screenshot. Not a test suite: `npm run readme:hero`. */
const config: PlaywrightTestConfig = {
  ...base,
  testMatch: "**/readme-hero.capture.ts",
  retries: 0,
  workers: 1,
  reporter: "list",
};

export default config;
