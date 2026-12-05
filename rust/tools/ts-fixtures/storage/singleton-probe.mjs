// Records Chromium's ProcessSingleton exchange with the Electron build Aiden ships, so the Rust
// apps can detect a live Electron on a profile and answer a later Electron launch (master plan
// 4.2, storage.md 3.7). Launches node_modules/electron with a windowless main script: the
// script hides the Dock icon first, never creates a BrowserWindow, uses a temporary
// --user-data-dir that the caller passes, and quits after the exchange. No network.
//
// Usage (node --import tsx is not needed; this imports no TS):
//   node rust/tools/ts-fixtures/storage/singleton-probe.mjs hold <userDataDir>
//       Electron takes the profile and prints one JSON line per event:
//       {"event":"locked","gotLock":true} and, for every later launch that reaches it,
//       {"event":"second-instance","argv":[...],"workingDirectory":"...","additionalData":...}.
//       It quits when stdin closes.
//   node rust/tools/ts-fixtures/storage/singleton-probe.mjs contend <userDataDir> [marker]
//       Electron asks for the profile like a second Aiden launch (requestSingleInstanceLock with
//       additional data {"probe": marker}, or none when marker is "-", exactly as Aiden's
//       main/index.ts asks), prints {"event":"locked","gotLock":false|true} and quits.
//
// The Rust side (aiden-profile tests/singleton_electron.rs, #[ignore]d) runs both directions.
// `cargo xtask parity fixtures storage` runs every script here with no arguments; this one
// generates nothing, so a bare run only checks preflight and exits 0.

import { spawn } from "node:child_process";
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { preflight, repoRoot } from "../lib/preflight.mjs";

preflight(["electron"]);

const [mode, userDataArg, marker = "rust-probe"] = process.argv.slice(2);
if (mode === undefined) {
  console.log("singleton-probe.mjs: manual probe, nothing to generate (see the usage above)");
  process.exit(0);
}
if (!["hold", "contend"].includes(mode) || !userDataArg) {
  console.error("usage: singleton-probe.mjs hold|contend <userDataDir> [marker]");
  process.exit(2);
}
const userData = resolve(userDataArg);
const require = createRequire(join(repoRoot, "package.json"));
const electronBinary = require("electron");

const main = String.raw`
const { app } = require("electron");
if (process.platform === "darwin") app.dock?.hide();
app.disableHardwareAcceleration();
const mode = process.env.AIDEN_SINGLETON_PROBE_MODE;
const emit = (event) => process.stdout.write(JSON.stringify(event) + "\n");
if (mode === "contend") {
  const marker = process.env.AIDEN_SINGLETON_PROBE_MARKER;
  // "-" asks exactly as Aiden's main/index.ts does: requestSingleInstanceLock() with no data.
  const gotLock = marker === "-" ? app.requestSingleInstanceLock() : app.requestSingleInstanceLock({ probe: marker });
  emit({ event: "locked", gotLock });
  app.exit(0);
} else {
  const gotLock = app.requestSingleInstanceLock();
  emit({ event: "locked", gotLock });
  if (!gotLock) app.exit(0);
  app.on("second-instance", (_event, argv, workingDirectory, additionalData) => {
    emit({ event: "second-instance", argv, workingDirectory, additionalData });
  });
  app.on("window-all-closed", () => {});
  process.stdin.on("end", () => app.exit(0));
  process.stdin.on("close", () => app.exit(0));
  process.stdin.resume();
}
`;

const scratch = mkdtempSync(join(tmpdir(), "aiden-singleton-probe-"));
const mainPath = join(scratch, "main.cjs");
writeFileSync(mainPath, main);
writeFileSync(join(scratch, "package.json"), JSON.stringify({ name: "aiden-singleton-probe", main: "main.cjs" }));

const child = spawn(electronBinary, [scratch, `--user-data-dir=${userData}`, "--no-sandbox"], {
  env: {
    ...process.env,
    ELECTRON_ENABLE_LOGGING: "",
    ELECTRON_RUN_AS_NODE: "",
    AIDEN_SINGLETON_PROBE_MODE: mode,
    AIDEN_SINGLETON_PROBE_MARKER: marker,
  },
  stdio: ["pipe", "pipe", "inherit"],
});
child.stdout.pipe(process.stdout);
process.stdin.on("end", () => child.stdin.end());
process.stdin.on("close", () => child.stdin.end());
process.stdin.resume();
child.on("exit", (code, signal) => {
  rmSync(scratch, { recursive: true, force: true });
  process.stdout.write(JSON.stringify({ event: "exit", code, signal }) + "\n");
  process.exit(code ?? 1);
});
