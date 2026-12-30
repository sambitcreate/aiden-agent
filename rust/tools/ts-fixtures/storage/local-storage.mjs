// Records the Local Storage that the Electron build Aiden ships leaves in a profile, for the Rust
// app's first start after the switch (aiden-profile `electron_storage`). Launches
// node_modules/electron with a script of its own: the Dock icon is hidden first, its one window is
// never shown, the profile is a temporary folder, and everything written is made up. No network.
//
// Usage:
//   node rust/tools/ts-fixtures/storage/local-storage.mjs write
//       Writes rust/crates/aiden-testkit/fixtures/electron-local-storage.json: every file of the
//       profile the Rust app reads, in base64, and `localStorage` as Electron itself read it back.
//
// `cargo xtask parity fixtures storage` runs every script here with no arguments; this one then
// only checks preflight, because LevelDB's files differ from run to run.

import { spawnSync } from "node:child_process";
import { createHmac } from "node:crypto";
import { mkdirSync, mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { preflight, repoRoot } from "../lib/preflight.mjs";

preflight(["electron"]);
if (process.argv[2] !== "write") {
  console.log("local-storage.mjs: manual recording, nothing generated (see the usage above)");
  process.exit(0);
}

const scratch = mkdtempSync(join(tmpdir(), "aiden-local-storage-"));
const app = join(scratch, "app");
const profile = join(scratch, "profile");
mkdirSync(app);
mkdirSync(profile);

// The id a page sees for a device, checked against `enumerateDevices` of Electron 43.8.4.
const salt = "00112233445566778899AABBCCDDEEFF";
const pageDeviceId = (systemId) =>
  createHmac("sha256", "file://")
    .update(systemId + salt)
    .digest("hex");
writeFileSync(
  join(profile, "Preferences"),
  JSON.stringify({ electron: { media: { device_id_salt: salt } } }),
);

const draft = (text, more = {}) => JSON.stringify({ version: 1, text, ...more });
const key = (chat) => `aiden:composer-draft:${chat}`;
const words = (from, count) =>
  Array.from({ length: count }, (_, i) => `line ${from + i} of a long message`).join("\n");

// One launch each. Chromium goes on with the log of the launch before until it has grown over 64 KB
// and becomes a table, so the last profile has tables, writes over and deletions of what is in
// them, and a log.
const launches = [
  [
    [key("chat-a"), draft("an earlier wording")],
    [key("chat-deleted"), draft("words of a deleted chat")],
    [key("chat-long"), draft(words(0, 1200))],
    ["aiden-agent.sidebar-width", "300"],
    ["aiden-agent.sidebar-collapsed", "0"],
    ["aiden-agent.workspaceId", "ws-notes"],
  ],
  [
    // Too long for what is left of the log's 32 KB block, now and in the last launch.
    [key("chat-a"), draft(words(5000, 1200))],
  ],
  [
    [key("chat-deleted"), null],
    [key("chat-unicode"), draft("Grüße, 漢字 and 🎉")],
    [key("chat-latin"), draft("Olá, até amanhã")],
    [key("chat-unconfirmed"), draft("", { unresolvedText: "was it sent?" })],
    [key("bot:bot-1"), draft("for the Bot")],
    [key(JSON.stringify(["host-studio", "chat-remote"])), draft("for the other computer")],
    [key(JSON.stringify(["host-studio", "draft:new-chat"])), draft("a new chat over there")],
    ["aiden-agent.preferredEditorId", "vscode"],
    ["aiden-agent.terminal-placement", "bottom"],
  ],
  [
    [key("chat-a"), draft(`the latest wording\n${words(0, 1200)}`)],
    [key("chat-from-a-later-version"), JSON.stringify({ version: 2, text: "unknown" })],
    ["aiden-agent.sidebar-width", "322"],
    ["aiden-agent.sidebar-collapsed", "1"],
    ["aiden-agent.terminal-placement", "side"],
    [
      "aiden-agent.sidebar.v1",
      JSON.stringify({
        view: "recent",
        chatSort: "created",
        projectSort: "manual",
        projectOrder: ["local:ws-notes", "local:ws-site"],
        expandedWorkspaceIds: ["ws-notes"],
        machineFilter: "all",
        projectGrouping: "separate",
        workingShelfCollapsed: false,
        dockBadge: false,
        organization: "recent",
      }),
    ],
    [
      "aiden.live.audio-devices.v1",
      JSON.stringify({ input: pageDeviceId("test-headset"), output: pageDeviceId("test-speaker") }),
    ],
  ],
];

writeFileSync(join(app, "package.json"), JSON.stringify({ name: "aiden-local-storage", main: "main.cjs" }));
writeFileSync(join(app, "page.html"), "<!doctype html><title>Aiden</title>");
writeFileSync(
  join(app, "main.cjs"),
  String.raw`
const { app, BrowserWindow } = require("electron");
if (process.platform === "darwin") app.dock?.hide();
app.disableHardwareAcceleration();
const writes = process.env.AIDEN_LOCAL_STORAGE_WRITES;
app.whenReady().then(async () => {
  const window = new BrowserWindow({ show: false });
  await window.loadFile("page.html");
  const all = await window.webContents.executeJavaScript(
    "for (const [key, value] of " + writes + ") { if (value === null) localStorage.removeItem(key); else localStorage.setItem(key, value); }" +
    "({ ...localStorage })",
  );
  process.stdout.write("STORAGE " + JSON.stringify(all) + "\n");
  window.webContents.session.flushStorageData();
  // Chromium commits on a timer of its own.
  setTimeout(() => app.quit(), 6000);
});
`,
);

const require = createRequire(join(repoRoot, "package.json"));
const electron = require("electron");
let localStorage;
for (const writes of launches) {
  const run = spawnSync(
    electron,
    [app, `--user-data-dir=${profile}`, "--no-sandbox", "--use-mock-keychain"],
    {
      encoding: "utf8",
      env: { ...process.env, ELECTRON_RUN_AS_NODE: "", AIDEN_LOCAL_STORAGE_WRITES: JSON.stringify(writes) },
    },
  );
  const line = run.stdout.split("\n").find((text) => text.startsWith("STORAGE "));
  if (run.status !== 0 || !line) throw new Error(`Electron failed (${run.status}): ${run.stderr}`);
  localStorage = JSON.parse(line.slice("STORAGE ".length));
}

const leveldb = join("Local Storage", "leveldb");
const names = readdirSync(join(profile, leveldb))
  .filter((name) => /^(CURRENT|MANIFEST-\d+|\d+\.(ldb|log))$/u.test(name))
  .sort();
const files = Object.fromEntries(
  ["Preferences", ...names.map((name) => join(leveldb, name))].map((name) => [
    name,
    readFileSync(join(profile, name)).toString("base64"),
  ]),
);
const sorted = Object.fromEntries(Object.entries(localStorage).sort(([a], [b]) => (a < b ? -1 : 1)));
const out = join(repoRoot, "rust/crates/aiden-testkit/fixtures/electron-local-storage.json");
mkdirSync(join(out, ".."), { recursive: true });
writeFileSync(
  out,
  `${JSON.stringify({ electron: require("electron/package.json").version, localStorage: sorted, files }, null, 2)}\n`,
);
rmSync(scratch, { recursive: true, force: true });
console.log(`wrote ${out}: ${names.join(", ")}`);
