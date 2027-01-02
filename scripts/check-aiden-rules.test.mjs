import assert from "node:assert/strict";
import { test } from "node:test";
import { checkAidenRules } from "./check-aiden-rules.mjs";

const runCheck = (files, allowlist = []) =>
  checkAidenRules({
    files: Object.entries(files).map(([path, text]) => ({ path, text })),
    allowlist,
  });
const check = (files, allowlist = []) => runCheck(files, allowlist).problems;
const summary = (problems) =>
  problems.map((problem) => `${problem.file}:${problem.line} ${problem.rule}`);

test("brain icon imports, tags, icon names and brain-named files are reported in the renderer", () => {
  const problems = check({
    "renderer/components/memory.tsx": [
      'import { BrainCircuit, Cpu } from "lucide-react";',
      "export const A = () => <BrainCircuit />;",
      'const icon = "brain-cog";',
      'const font = "JetBrainsMono Nerd Font";',
    ].join("\n"),
    "renderer/assets/brain.svg": "",
    "main/services/brain.ts": 'import { BrainCircuit } from "lucide-react";',
    "renderer/components/aliases.tsx": [
      'import { LucideBrainCog, Brain2 as Thinking, Cpu as LucideBrainless } from "lucide-react";',
      "export const B = () => <LucideBrainCircuit />;",
    ].join("\n"),
  });
  assert.deepEqual(summary(problems), [
    "renderer/assets/brain.svg:1 no-brain-icon",
    "renderer/components/aliases.tsx:1 no-brain-icon",
    "renderer/components/aliases.tsx:1 no-brain-icon",
    "renderer/components/aliases.tsx:2 no-brain-icon",
    "renderer/components/memory.tsx:1 no-brain-icon",
    "renderer/components/memory.tsx:2 no-brain-icon",
    "renderer/components/memory.tsx:3 no-brain-icon",
  ]);
});

test("text inputs may not add a focus ring, outline or accent border; non-text inputs may", () => {
  const problems = check({
    "renderer/components/form.tsx": [
      "export const F = ({ on }) => (<>",
      '  <input className="h-9 focus:ring-2" />',
      '  <textarea className={cn("p-2", on && "focus-visible:outline-2")} />',
      '  <Input className="focus:border-accent" />',
      '  <Input className="focus:shadow-[0_0_0_2px_var(--accent)] focus:shadow-none" />',
      '  <Input className="border-0 focus:border-0 focus:bg-input focus-visible:outline-none" />',
      '  <input type="checkbox" className="focus-visible:outline-2" />',
      '  <button className="focus-visible:outline-2" />',
      "</>);",
    ].join("\n"),
  });
  assert.deepEqual(summary(problems), [
    "renderer/components/form.tsx:2 text-input-focus-ring",
    "renderer/components/form.tsx:3 text-input-focus-ring",
    "renderer/components/form.tsx:4 text-input-focus-ring",
    "renderer/components/form.tsx:5 text-input-focus-ring",
  ]);
  assert.match(problems[2].message, /focus:border-accent/u);
});

test("overlay DOM sniffs are reported, JSX slot attributes and non-overlay selectors are not", () => {
  const problems = check({
    "renderer/lib/keys.ts": [
      `if (document.querySelector('[data-slot="dialog-content"][data-state="open"]')) {}`,
      `root.querySelector('[role="menu"][data-state="open"]');`,
      `root.querySelector('[data-environment-surface][data-state="open"]');`,
    ].join("\n"),
    "renderer/components/sheet.tsx": 'export const S = () => <div data-slot="dialog-content" />;',
    "renderer/lib/keys.test.ts": `document.querySelector('[data-slot="dialog-content"]');`,
  });
  assert.deepEqual(summary(problems), [
    "renderer/lib/keys.ts:1 no-dialog-dom-sniff",
    "renderer/lib/keys.ts:2 no-dialog-dom-sniff",
  ]);
});

test("governed endpoints are reported outside tests; plain mentions are not", () => {
  const problems = check({
    "main/services/eu.ts":
      'const host = "https://eu.i.posthog.com";\nconst mcp = "https://mcp.posthog.com/mcp";',
    "main/services/router-catalog.ts":
      'const BASE = "https://openrouter.ai/api/v1";\nfetch(`${BASE}` + "/models");',
    "main/services/router-template.ts":
      'const base = "https://openrouter.ai/api/v1";\nfetch(`${base}/benchmarks`);',
    "main/services/router-chat.ts":
      'const BASE = "https://openrouter.ai/api/v1";\nfetch(`${BASE}/chat/completions`);',
    "main/services/new-fetcher.ts":
      'const url = "https://models.dev/api.json";\n// data from models.dev',
    "renderer/lib/thing.ts": 'fetch("https://openrouter.ai/api/v1/models?x=1");',
    "main/services/new-fetcher.test.ts": 'assert.equal(url, "https://models.dev/api.json");',
  });
  assert.deepEqual(summary(problems), [
    "main/services/eu.ts:1 network-allowlist",
    "main/services/new-fetcher.ts:1 network-allowlist",
    "main/services/router-catalog.ts:1 network-allowlist",
    "main/services/router-template.ts:1 network-allowlist",
    "renderer/lib/thing.ts:1 network-allowlist",
  ]);
});

test("tests that read production source and grep it are reported, including through a read helper", () => {
  const problems = check({
    "renderer/lib/direct.test.ts": [
      'import { readFileSync } from "node:fs";',
      'const source = readFileSync(new URL("./direct.ts", import.meta.url), "utf8");',
      "assert.match(source, /x/u);",
    ].join("\n"),
    "main/helper.test.ts": [
      'const read = (file) => readFileSync(file, "utf8");',
      'for (const file of ["renderer/a.tsx", "renderer/styles.css"]) assert.doesNotMatch(read(file), /y/u);',
    ].join("\n"),
    "main/behavior.test.ts": [
      'const out = readFileSync(join(dir, "output.json"), "utf8");',
      "assert.match(out, /ok/u);",
    ].join("\n"),
    "main/fixture.test.ts":
      'const t = readFileSync("tests/fixtures/sample.ts", "utf8");\nassert.ok(t.includes("a"));',
  });
  assert.deepEqual(summary(problems), [
    "main/helper.test.ts:1 no-source-grep-test",
    "renderer/lib/direct.test.ts:2 no-source-grep-test",
  ]);
});

test("literal curves are reported outside token definitions and comments", () => {
  const problems = check({
    "renderer/styles.css": [
      ":root {",
      "  --motion-easing: cubic-bezier(0.16, 1, 0.3, 1);",
      "}",
      "/* was cubic-bezier(0, 0, 1, 1) */",
      ".a { transition: opacity 150ms cubic-bezier(0, 0, 0.2, 1), transform 150ms cubic-bezier(0, 0, 0.2, 1); }",
      "/*",
      "  old: cubic-bezier(0, 0, 1, 1)",
      "*/",
      ".b { --shadow-curve: cubic-bezier(0, 0, 1, 1); }",
    ].join("\n"),
    "renderer/components/x.tsx": 'const c = "ease-[cubic-bezier(0.2,0,0,1)]";',
  });
  assert.deepEqual(summary(problems), [
    "renderer/components/x.tsx:1 literal-motion",
    "renderer/styles.css:5 literal-motion",
    "renderer/styles.css:5 literal-motion",
    "renderer/styles.css:9 literal-motion",
  ]);
});

test("a /* inside strings, regexes or line comments does not hide later curves", () => {
  const problems = check({
    "renderer/components/y.tsx": [
      'const glob = "assets/x/*";',
      "// matches a/* prefix",
      "const re = /^\\/*x/u;",
      "/* a real comment: cubic-bezier(0, 0, 1, 1) */",
      'const c = "ease-[cubic-bezier(0.2,0,0,1)]";',
      'const vars = { "--motion-easing": "cubic-bezier(0.16, 1, 0.3, 1)" };',
    ].join("\n"),
    "renderer/y.css": [
      '.a { background: url("x/*"); }',
      ".b { transition: opacity 1s cubic-bezier(0, 0, 1, 1); }",
    ].join("\n"),
  });
  assert.deepEqual(summary(problems), [
    "renderer/components/y.tsx:5 literal-motion",
    "renderer/y.css:2 literal-motion",
  ]);
});

test("inline allowances need a reason", () => {
  const problems = check({
    "renderer/a.css": [
      "/* check-aiden-rules: allow literal-motion matches the macOS sheet curve */",
      ".a { transition: opacity 1s cubic-bezier(0, 0, 1, 1); }",
      ".b { transition: opacity 1s cubic-bezier(0, 0, 1, 1); } /* check-aiden-rules: allow literal-motion */",
    ].join("\n"),
  });
  assert.deepEqual(summary(problems), ["renderer/a.css:3 literal-motion"]);
  assert.match(problems[0].message, /needs a reason/u);
});

test("inline allowances work as JSX comments, above the className line, and with * in the reason", () => {
  const problems = check({
    "renderer/components/f.tsx": [
      "export const F = () => (<>",
      "  {/* check-aiden-rules: allow text-input-focus-ring the *only* field with a ring by spec */}",
      '  <input className="focus:ring-2" />',
      "  <textarea",
      "    rows={2}",
      "    // check-aiden-rules: allow text-input-focus-ring matches the system sheet",
      '    className="focus:ring-2"',
      "  />",
      '  <input className="focus:ring-2" />',
      "</>);",
    ].join("\n"),
  });
  assert.deepEqual(summary(problems), ["renderer/components/f.tsx:9 text-input-focus-ring"]);
});

const motion = (count) => ({
  "renderer/m.css": Array.from(
    { length: count },
    () => ".a { transition: all 1s cubic-bezier(0, 0, 1, 1); }",
  ).join("\n"),
});

test("an allowlist budget covers hits up to max and reports every hit once it is exceeded", () => {
  const entry = { rule: "literal-motion", file: "renderer/m.css", reason: "legacy", max: 2 };
  assert.deepEqual(check(motion(2), [entry]), []);
  const over = check(motion(3), [entry]);
  assert.equal(over.length, 3);
  assert.match(over[0].message, /3 in file, allowlist budget is 2/u);
});

test("per-file max budgets act as upper bounds with non-blocking tightening notices; unused whole-file entries still fail", () => {
  const loose = runCheck(motion(1), [
    { rule: "literal-motion", file: "renderer/m.css", reason: "legacy", max: 3 },
  ]);
  assert.deepEqual(loose.problems, []);
  assert.deepEqual(summary(loose.warnings), ["scripts/aiden-rules-allowlist.json:2 allowlist"]);
  assert.match(loose.warnings[0].message, /lower max to 1/u);

  const clearedBudget = runCheck(motion(0), [
    { rule: "literal-motion", file: "renderer/m.css", reason: "legacy", max: 1 },
  ]);
  assert.deepEqual(clearedBudget.problems, []);
  assert.deepEqual(summary(clearedBudget.warnings), [
    "scripts/aiden-rules-allowlist.json:2 allowlist",
  ]);
  assert.match(clearedBudget.warnings[0].message, /remove entry/u);

  const unusedWholeFile = runCheck(motion(0), [
    { rule: "no-source-grep-test", file: "gone.test.ts", reason: "legacy" },
  ]);
  assert.deepEqual(summary(unusedWholeFile.problems), [
    "scripts/aiden-rules-allowlist.json:2 allowlist",
  ]);
  assert.match(unusedWholeFile.problems[0].message, /stale allowlist entry — remove it/u);
});

test("inline allowances work cleanly inside files with a JSON max budget without failing CI", () => {
  const result = runCheck(
    {
      "renderer/components/sync.tsx": [
        'import * as React from "react";',
        "export function Sync({ prop }: { prop: string }) {",
        "  const [value, setValue] = React.useState(prop);",
        "  // check-aiden-rules: allow no-unreasoned-state-sync measures DOM box after resize",
        "  React.useLayoutEffect(() => {",
        "    setValue(prop);",
        "  }, [prop]);",
        "  React.useEffect(() => {",
        "    setValue(prop);",
        "  }, [prop]);",
        "  return <div>{value}</div>;",
        "}",
      ].join("\n"),
    },
    [
      {
        rule: "no-unreasoned-state-sync",
        file: "renderer/components/sync.tsx",
        reason: "legacy",
        max: 2,
      },
    ],
  );
  assert.deepEqual(result.problems, []);
  assert.equal(result.allowances, 1);
  assert.equal(result.warnings.length, 1);
  assert.match(result.warnings[0].message, /lower max to 1/u);
});

test("allowlist entries need a known rule and a reason, and a file-level entry covers every hit", () => {
  const problems = check(motion(4), [
    { rule: "literal-motion", file: "renderer/m.css", reason: "  " },
    { rule: "made-up", file: "x", reason: "why" },
  ]);
  assert.ok(problems.some((problem) => /has no reason/u.test(problem.message)));
  assert.ok(problems.some((problem) => /unknown rule "made-up"/u.test(problem.message)));
  assert.deepEqual(
    check(motion(4), [{ rule: "literal-motion", file: "renderer/m.css", reason: "legacy" }]),
    [],
  );
});

test("default-session-owner: the default session's webRequest, permission setters and session events belong to their dispatchers", () => {
  const problems = check({
    "main/services/a.ts": [
      'import { session } from "electron";',
      "session.defaultSession.webRequest.onBeforeRequest(() => undefined);",
      "session.defaultSession.setPermissionCheckHandler(null);",
      'session.fromPartition("").setPermissionRequestHandler(null);',
      "win.webContents.session.setDisplayMediaRequestHandler(null);",
      "mainWindow.webContents.session.setDevicePermissionHandler(null);",
      'session.defaultSession.on("will-download", () => undefined);',
      'session.defaultSession.on("select-hid-device", () => undefined);',
      "const ses = session.defaultSession;",
      'ses.on("select-usb-device", () => undefined);',
      "ses.webRequest.onHeadersReceived(() => undefined);",
    ].join("\n"),
    "main/services/b.ts": [
      'import { session } from "electron";',
      'session.fromPartition("persist:browser").setPermissionRequestHandler(null);',
      'session.fromPartition("persist:browser").webRequest.onBeforeRequest(() => undefined);',
      'session.defaultSession.on("will-quit", () => undefined);',
      "session.defaultSession.clearCache();",
    ].join("\n"),
    "main/services/default-session-permissions.ts":
      "target.setPermissionCheckHandler(null); session.defaultSession.setPermissionCheckHandler(null);",
    "main/services/a.test.ts": "session.defaultSession.setPermissionCheckHandler(null);",
  });
  assert.deepEqual(summary(problems), [
    "main/services/a.ts:2 default-session-owner",
    "main/services/a.ts:3 default-session-owner",
    "main/services/a.ts:4 default-session-owner",
    "main/services/a.ts:5 default-session-owner",
    "main/services/a.ts:6 default-session-owner",
    "main/services/a.ts:7 default-session-owner",
    "main/services/a.ts:8 default-session-owner",
    "main/services/a.ts:10 default-session-owner",
    "main/services/a.ts:11 default-session-owner",
  ]);
});

test("default-session-owner: an allowlisted file passes", () => {
  const problems = check(
    {
      "main/services/gemini-live/display-capture-acceptance.ts":
        "session.defaultSession.setPermissionCheckHandler(null);",
    },
    [
      {
        rule: "default-session-owner",
        file: "main/services/gemini-live/display-capture-acceptance.ts",
        reason: "Its own launch mode.",
      },
    ],
  );
  assert.deepEqual(problems, []);
});

test("loopback-listen-registered: a listen in main needs its port registered as Aiden's own", () => {
  const problems = check({
    "main/services/a.ts": [
      'import { createServer } from "node:http";',
      "const server = createServer();",
      'server.listen(0, "127.0.0.1");',
    ].join("\n"),
    "main/services/b.ts": [
      'import { registerListeningPort } from "./loopback-ports.js";',
      'server.listen(0, "127.0.0.1", () => registerListeningPort(server));',
    ].join("\n"),
    "main/services/c.ts": [
      'import { aidenLoopbackPorts } from "./loopback-ports.js";',
      "server.listen(port);",
      "aidenLoopbackPorts.add(port);",
    ].join("\n"),
    "main/services/d.ts":
      'const script = "server.listen(0)"; // a script string for a remote device',
    "main/services/a.test.ts": 'server.listen(0, "127.0.0.1");',
    "main/services/fixtures/serve.ts": 'server.listen(0, "127.0.0.1");',
    "renderer/lib/e.ts": "server.listen(0);",
  });
  assert.deepEqual(summary(problems), ["main/services/a.ts:3 loopback-listen-registered"]);
});

test("loopback-listen-registered: an allowlisted file passes", () => {
  const problems = check(
    { "main/services/peer-pairing-test-host.ts": 'server.listen(0, "127.0.0.1");' },
    [
      {
        rule: "loopback-listen-registered",
        file: "main/services/peer-pairing-test-host.ts",
        reason: "Test-only host.",
      },
    ],
  );
  assert.deepEqual(problems, []);
});

test("local structural guards in main and renderer are reported outside shared guard owners, web-search adapters, and tests", () => {
  const problems = check({
    "main/services/parser.ts": [
      "function isRecord(value: unknown): value is Record<string, unknown> { return Boolean(value); }",
      "const hasExactKeys = (record: Record<string, unknown>) => Boolean(record);",
    ].join("\n"),
    "renderer/shared/feature.ts": [
      "const plainObject = function (value: unknown) { return Boolean(value); };",
      "const exactKeys = 42;",
    ].join("\n"),
    "main/shared/guards.ts":
      "export function isRecord(value: unknown): value is Record<string, unknown> { return Boolean(value); }",
    "main/shared/plain-record.ts":
      "export function snapshotPlainRecord(value: unknown) { return value; }",
    "main/services/web-search-custom.ts":
      "function isRecord(value: unknown) { return Boolean(value); }",
    "main/services/parser.test.ts": "function isRecord(value: unknown) { return Boolean(value); }",
  });
  assert.deepEqual(summary(problems), [
    "main/services/parser.ts:1 no-local-structural-guard",
    "main/services/parser.ts:2 no-local-structural-guard",
    "renderer/shared/feature.ts:1 no-local-structural-guard",
  ]);
});

test("shared IPC contract modules must keep type-only relative .js imports with no runtime dependencies", () => {
  const problems = check({
    "renderer/shared/ipc-good-contracts.ts": [
      'import type { Alpha } from "./alpha.js";',
      'import type { Beta } from "../../main/services/beta.js";',
      "export type { Alpha, Beta };",
      'export type { Gamma } from "./gamma.js";',
      'export const CODEX_ID = "openai-codex";',
    ].join("\n"),
    "renderer/shared/ipc-bad-contracts.ts": [
      'import { helper } from "./helper.js";',
      'import type { BrowserWindow } from "electron";',
      'import type { Dirent } from "node:fs";',
      'import type { AuthPrompt } from "@earendil-works/pi-ai";',
      'import type { MissingExt } from "./missing-ext";',
      'export { helper } from "./helper.js";',
      'export const load = () => import("./lazy.js");',
      'export const req = () => require("node:fs");',
    ].join("\n"),
    "renderer/shared/ipc-bad-contracts.test.ts": 'import { readFileSync } from "node:fs";',
  });
  assert.deepEqual(summary(problems), [
    "renderer/shared/ipc-bad-contracts.ts:1 shared-ipc-contracts",
    "renderer/shared/ipc-bad-contracts.ts:2 shared-ipc-contracts",
    "renderer/shared/ipc-bad-contracts.ts:3 shared-ipc-contracts",
    "renderer/shared/ipc-bad-contracts.ts:4 shared-ipc-contracts",
    "renderer/shared/ipc-bad-contracts.ts:5 shared-ipc-contracts",
    "renderer/shared/ipc-bad-contracts.ts:6 shared-ipc-contracts",
    "renderer/shared/ipc-bad-contracts.ts:7 shared-ipc-contracts",
    "renderer/shared/ipc-bad-contracts.ts:8 shared-ipc-contracts",
  ]);
});

test("renderer/lib/types.ts must not redeclare unified main/services symbols or export StoredProvider", () => {
  const valid = check({
    "main/services/types.ts": [
      'import type { Provider, StoredProvider } from "../../renderer/shared/ipc-provider-contracts.js";',
      "export type { Provider, StoredProvider };",
      "export interface MainOnlySecret { secret: string; }",
    ].join("\n"),
    "main/services/git.ts": "export interface GitInternalOnly { raw: string; }",
    "renderer/lib/types.ts": [
      'import type { Provider } from "../shared/ipc-provider-contracts.js";',
      "export type { Provider };",
      "export interface ChatReadResponse { ok: boolean; }",
    ].join("\n"),
  });
  assert.deepEqual(valid, []);

  const invalid = check({
    "main/services/types.ts": [
      'import type { Provider, StoredProvider } from "../../renderer/shared/ipc-provider-contracts.js";',
      "export type { Provider, StoredProvider };",
      "export interface MainOnlyType { id: string; }",
      "export const MAIN_CONST = 1;",
    ].join("\n"),
    "main/services/codex-provider.ts":
      'export type { CodexModelSummary } from "../../renderer/shared/ipc-provider-contracts.js";',
    "main/services/provider-auth-flow-core.ts": [
      'import type { ProviderAuthPrompt as ProviderAuthPromptDto } from "../../renderer/shared/ipc-provider-contracts.js";',
      "export type { ProviderAuthPromptDto };",
    ].join("\n"),
    "main/services/git.ts": "export type GitLocalType = string;",
    "renderer/lib/types.ts": [
      'export type { StoredProvider } from "../shared/ipc-provider-contracts.js";',
      'export type { StoredProvider as ProviderConfig } from "../shared/ipc-provider-contracts.js";',
      'export * from "../shared/ipc-provider-contracts.js";',
      'export * as ProviderContracts from "../shared/ipc-provider-contracts.js";',
      "export interface Provider { id: string; }",
      "export interface CodexModelSummary { id: string; }",
      "export interface ProviderAuthPrompt { promptId: string; }",
      "export interface MainOnlyType { id: string; }",
      "export type GitLocalType = string;",
      "export const MAIN_CONST = 1;",
      "export interface StoredProvider { id: string; }",
    ].join("\n"),
  });
  assert.deepEqual(summary(invalid), [
    "renderer/lib/types.ts:1 shared-ipc-contracts",
    "renderer/lib/types.ts:2 shared-ipc-contracts",
    "renderer/lib/types.ts:3 shared-ipc-contracts",
    "renderer/lib/types.ts:4 shared-ipc-contracts",
    "renderer/lib/types.ts:5 shared-ipc-contracts",
    "renderer/lib/types.ts:6 shared-ipc-contracts",
    "renderer/lib/types.ts:7 shared-ipc-contracts",
    "renderer/lib/types.ts:8 shared-ipc-contracts",
    "renderer/lib/types.ts:9 shared-ipc-contracts",
    "renderer/lib/types.ts:10 shared-ipc-contracts",
    "renderer/lib/types.ts:11 shared-ipc-contracts",
  ]);
});

test("decorative status border utilities are reported in renderer; semantic neutral borders are allowed", () => {
  const problems = check({
    "renderer/components/cards.tsx": [
      "export const C = () => (<>",
      '  <div className="rounded-card border border-status-red bg-status-red-surface" />',
      '  <div className="rounded-card border border-support-warning" />',
      '  <div className="rounded-card border-l-2 border-red-500" />',
      '  <div className="rounded-card border hover:border-amber-400/50" />',
      '  <div className="rounded-card border border-emerald-500" />',
      '  <div className="rounded-card border-s-2 border-s-status-red" />',
      '  <div className="rounded-card border-e-2 border-e-amber-500" />',
      '  <div className="rounded-card border border-field bg-input" />',
      '  <div className="border-b border-s border-separator" />',
      "</>);",
    ].join("\n"),
    "renderer/components/cards.test.tsx": 'const x = "border-status-red";',
    "main/services/report.ts": 'const x = "border-status-red";',
  });
  assert.deepEqual(summary(problems), [
    "renderer/components/cards.tsx:2 no-decorative-status-border",
    "renderer/components/cards.tsx:3 no-decorative-status-border",
    "renderer/components/cards.tsx:4 no-decorative-status-border",
    "renderer/components/cards.tsx:4 no-raw-color-literal",
    "renderer/components/cards.tsx:5 no-decorative-status-border",
    "renderer/components/cards.tsx:5 no-raw-color-literal",
    "renderer/components/cards.tsx:6 no-decorative-status-border",
    "renderer/components/cards.tsx:6 no-raw-color-literal",
    "renderer/components/cards.tsx:7 no-decorative-status-border",
    "renderer/components/cards.tsx:8 no-decorative-status-border",
    "renderer/components/cards.tsx:8 no-raw-color-literal",
  ]);
});

test("stacked focus-visible:ring-* utilities are reported in renderer; neutral outlines and ring resets are allowed", () => {
  const problems = check({
    "renderer/components/focus.tsx": [
      'const SHARED = "focus-visible:ring-[3px] focus-visible:ring-focus-ring";',
      "export const F = () => (<>",
      '  <button className="rounded-button focus-visible:ring-2 focus-visible:ring-focus-ring" />',
      '  <button className="dark:focus-visible:ring" />',
      '  <label className="rounded-card has-[:focus-visible]:ring-2 has-[:focus-visible]:ring-accent" />',
      '  <div className="group-focus-visible:ring-1" />',
      '  <button className="focus-visible:ring-0 focus-visible:ring-transparent focus-visible:ring-none" />',
      '  <label className="has-[:focus-visible]:ring-0" />',
      '  <button className="focus-visible:outline-2 focus-visible:outline-focus-ring" />',
      "</>);",
    ].join("\n"),
    "renderer/components/focus.test.tsx": 'const x = "focus-visible:ring-2";',
  });
  assert.deepEqual(summary(problems), [
    "renderer/components/focus.tsx:1 no-stacked-focus-ring",
    "renderer/components/focus.tsx:3 no-stacked-focus-ring",
    "renderer/components/focus.tsx:4 no-stacked-focus-ring",
    "renderer/components/focus.tsx:5 no-stacked-focus-ring",
    "renderer/components/focus.tsx:6 no-stacked-focus-ring",
  ]);
});

test("raw Tailwind color utilities are reported in renderer; Aiden semantic and CSS var utilities are allowed", () => {
  const problems = check({
    "renderer/components/palette.tsx": [
      "export const P = () => (<>",
      '  <div className="bg-white text-primary" />',
      '  <div className="bg-black/10" />',
      '  <div className="bg-zinc-900 text-gray-400" />',
      '  <div className="hover:bg-slate-100 text-neutral-600" />',
      '  <div className="bg-[#fff] p-2" />',
      '  <div className="text-[rgba(0,0,0,0.5)]" />',
      '  <div className="bg-popover text-primary bg-scrim text-status-red text-red bg-green" />',
      '  <div className="bg-[var(--surface-popover)] text-[color-mix(in_srgb,var(--text-primary)_80%,transparent)]" />',
      "</>);",
    ].join("\n"),
    "renderer/components/palette.test.tsx": 'const x = "bg-white bg-zinc-800";',
  });
  assert.deepEqual(summary(problems), [
    "renderer/components/palette.tsx:2 no-raw-color-literal",
    "renderer/components/palette.tsx:3 no-raw-color-literal",
    "renderer/components/palette.tsx:4 no-raw-color-literal",
    "renderer/components/palette.tsx:5 no-raw-color-literal",
    "renderer/components/palette.tsx:6 no-raw-color-literal",
    "renderer/components/palette.tsx:7 no-raw-color-literal",
  ]);
});

test("design mode sources skip only the unification rules; older rules and other renderer files still apply", () => {
  const source = [
    "export const D = () => (<>",
    '  <button className="border border-status-red focus-visible:ring-2 bg-white" />',
    '  <div style={{ transition: "opacity 1s cubic-bezier(0.2, 0, 0, 1)" }} />',
    "</>);",
  ].join("\n");
  const problems = check({
    "renderer/design/design-panel.tsx": source,
    "renderer/designer/panel.tsx": source,
  });
  assert.deepEqual(summary(problems), [
    "renderer/design/design-panel.tsx:3 literal-motion",
    "renderer/designer/panel.tsx:2 no-decorative-status-border",
    "renderer/designer/panel.tsx:2 no-raw-color-literal",
    "renderer/designer/panel.tsx:2 no-stacked-focus-ring",
    "renderer/designer/panel.tsx:3 literal-motion",
  ]);
});

test("remote-protocol-barrel-only allows re-exports and blocks new declarations in aiden-remote-protocol.ts", () => {
  const validProblems = check({
    "main/services/aiden-remote-protocol.ts": [
      'export * from "./remote-protocol/core.js";',
      'export { foo } from "./remote-protocol/chats.js";',
      'export type { Bar } from "./remote-protocol/streams.js";',
    ].join("\n"),
  });
  assert.deepEqual(validProblems, []);

  const invalidProblems = check({
    "main/services/aiden-remote-protocol.ts": [
      'export * from "./remote-protocol/core.js";',
      "export const EXTRA = 1;",
      "export type ExtraType = string;",
      "function helper() { return 1; }",
    ].join("\n"),
    "main/services/remote-protocol/core.ts": "export const ALLOWED = 1;\n",
  });
  assert.deepEqual(summary(invalidProblems), [
    "main/services/aiden-remote-protocol.ts:2 remote-protocol-barrel-only",
    "main/services/aiden-remote-protocol.ts:3 remote-protocol-barrel-only",
    "main/services/aiden-remote-protocol.ts:4 remote-protocol-barrel-only",
  ]);
});

test("stale-settings-path reports hardcoded Settings → strings in main and renderer, ignoring System Settings →, comments, tests, fixtures, and settings-section.ts", () => {
  const problems = check({
    "renderer/lib/provider-copy.ts": [
      'export const A = "Open Settings → Providers to connect.";',
      "export const B = `Enable it in Settings → Connectors.`;",
      'export const MAC = "Open System Settings → Privacy & Security → Microphone.";',
      "// Old note: Settings → Providers",
    ].join("\n"),
    "renderer/components/notice.tsx": [
      "export const N = () => (",
      "  <div>",
      "    <p>Change this in Settings → Providers.</p>",
      "    <p>Allow access in System Settings → Privacy &amp; Security.</p>",
      "  </div>",
      ");",
    ].join("\n"),
    "main/services/prompt.ts": [
      'export const MSG = "Configure it in Settings → Connectors.";',
      'export const SYS = "Enable Login Items in System Settings → General.";',
      "/* Comment: Settings → Hooks */",
    ].join("\n"),
    "renderer/shared/settings-section.ts": 'export const LABEL = "Settings → Providers";',
    "renderer/lib/provider-copy.test.ts": 'const expected = "Settings → Providers";',
    "main/services/fixtures/sample.ts": 'export const sample = "Settings → Connectors";',
  });
  assert.deepEqual(summary(problems), [
    "main/services/prompt.ts:1 stale-settings-path",
    "renderer/components/notice.tsx:3 stale-settings-path",
    "renderer/lib/provider-copy.ts:1 stale-settings-path",
    "renderer/lib/provider-copy.ts:2 stale-settings-path",
  ]);
});

test("no-render-ref-write reports top-level render-phase .current mutations in components and hooks, while allowing effects and handlers", () => {
  const problems = check({
    "renderer/components/pane.tsx": [
      'import * as React from "react";',
      "export function Pane({ value }: { value: string }) {",
      "  const ref = React.useRef(value);",
      "  ref.current = value;",
      "  const counter = React.useRef(0);",
      "  counter.current++;",
      "  React.useInsertionEffect(() => {",
      "    ref.current = value;",
      "  }, [value]);",
      "  const onClick = () => {",
      "    ref.current = value;",
      "  };",
      "  return <button onClick={onClick} />;",
      "}",
      "export const MemoPane = React.memo((props: { value: string }) => {",
      "  const ref = React.useRef(props.value);",
      "  ref.current = props.value;",
      "  return null;",
      "});",
      "export function useTracked(value: string) {",
      "  const ref = React.useRef(value);",
      "  ref.current = value;",
      "  return ref;",
      "}",
      "function plainHelper(ref: { current: number }) {",
      "  ref.current = 1;",
      "}",
    ].join("\n"),
    "renderer/components/pane.test.tsx": [
      'import * as React from "react";',
      "export function TestPane({ value }: { value: string }) {",
      "  const ref = React.useRef(value);",
      "  ref.current = value;",
      "  return null;",
      "}",
    ].join("\n"),
  });
  assert.deepEqual(summary(problems), [
    "renderer/components/pane.tsx:4 no-render-ref-write",
    "renderer/components/pane.tsx:6 no-render-ref-write",
    "renderer/components/pane.tsx:17 no-render-ref-write",
    "renderer/components/pane.tsx:22 no-render-ref-write",
  ]);
});

test("no-render-ref-write reports useMemo callback writes, compound/update assignments, and React class render() writes", () => {
  const problems = check({
    "renderer/lib/activity.tsx": [
      'import * as React from "react";',
      "export function useActivity(raw: string) {",
      "  const lastValidRef = React.useRef(raw);",
      "  const maskRef = React.useRef(0);",
      "  return React.useMemo(() => {",
      "    lastValidRef.current = raw;",
      "    maskRef.current |= 1;",
      "    maskRef.current **= 2;",
      "    maskRef.current--;",
      "    const handler = () => {",
      "      lastValidRef.current = raw;",
      "    };",
      "    return { raw, handler };",
      "  }, [raw]);",
      "}",
      "export class ClassPane extends React.Component<{ value: string }> {",
      "  latestRef = React.createRef<string>();",
      "  componentDidMount() {",
      "    (this.latestRef as { current: string | null }).current = this.props.value;",
      "  }",
      "  render() {",
      "    (this.latestRef as { current: string | null }).current = this.props.value;",
      "    return null;",
      "  }",
      "}",
      "class PlainRenderer {",
      "  ref = { current: 0 };",
      "  render() {",
      "    this.ref.current = 1;",
      "  }",
      "}",
    ].join("\n"),
  });
  assert.deepEqual(summary(problems), [
    "renderer/lib/activity.tsx:6 no-render-ref-write",
    "renderer/lib/activity.tsx:7 no-render-ref-write",
    "renderer/lib/activity.tsx:8 no-render-ref-write",
    "renderer/lib/activity.tsx:9 no-render-ref-write",
    "renderer/lib/activity.tsx:22 no-render-ref-write",
  ]);
});

test("no-unreasoned-state-sync reports synchronous setState in effects, allows async/subscription callbacks, and requires a reason for inline allowances", () => {
  const problems = check({
    "renderer/components/sync.tsx": [
      'import * as React from "react";',
      "export function Sync({ prop }: { prop: string }) {",
      "  const [value, setValue] = React.useState(prop);",
      "  const [count, dispatch] = React.useReducer((n: number) => n + 1, 0);",
      "  React.useEffect(() => {",
      "    setValue(prop);",
      "  }, [prop]);",
      "  React.useLayoutEffect(() => dispatch(), [prop]);",
      "  // check-aiden-rules: allow no-unreasoned-state-sync measures DOM box after resize",
      "  React.useLayoutEffect(() => {",
      "    setValue(prop);",
      "  }, [prop]);",
      "  // check-aiden-rules: allow no-unreasoned-state-sync",
      "  React.useEffect(() => {",
      "    setValue(prop);",
      "  }, [prop]);",
      "  React.useEffect(() => {",
      '    const onResize = () => setValue("resized");',
      '    window.addEventListener("resize", onResize);',
      '    return () => window.removeEventListener("resize", onResize);',
      "  }, []);",
      "  React.useEffect(() => {",
      "    const timer = window.setTimeout(() => setValue(prop), 10);",
      "    return () => window.clearTimeout(timer);",
      "  }, [prop]);",
      "  return <div>{value}:{count}</div>;",
      "}",
    ].join("\n"),
  });
  assert.deepEqual(summary(problems), [
    "renderer/components/sync.tsx:5 no-unreasoned-state-sync",
    "renderer/components/sync.tsx:8 no-unreasoned-state-sync",
    "renderer/components/sync.tsx:14 no-unreasoned-state-sync",
  ]);
  assert.match(problems[2].message, /needs a reason/u);
});

test("no-unreasoned-state-sync also detects setters destructured from custom hooks and context hooks", () => {
  const problems = check({
    "renderer/components/terminal.tsx": [
      'import * as React from "react";',
      "declare function useTerminal(): { setSidePresented: (v: boolean) => void; open: () => void };",
      "declare function useHoverOpen(): [boolean, (v: boolean) => void];",
      "declare const Ctx: React.Context<{ setFlag: (v: boolean) => void }>;",
      "export function SideTarget({ presented }: { presented: boolean }) {",
      "  const { setSidePresented } = useTerminal();",
      "  const { setSidePresented: updateSide } = useTerminal();",
      "  const [, setOpen] = useHoverOpen();",
      "  const { setFlag } = React.useContext(Ctx);",
      "  React.useLayoutEffect(() => {",
      "    setSidePresented(presented);",
      "  }, [presented, setSidePresented]);",
      "  React.useEffect(() => {",
      "    updateSide(presented);",
      "    setOpen(false);",
      "    setFlag(presented);",
      "  }, [presented, updateSide, setOpen, setFlag]);",
      "  // check-aiden-rules: allow no-unreasoned-state-sync syncs DOM portal presence",
      "  React.useLayoutEffect(() => {",
      "    setSidePresented(presented);",
      "  }, [presented, setSidePresented]);",
      "  return null;",
      "}",
    ].join("\n"),
  });
  assert.deepEqual(summary(problems), [
    "renderer/components/terminal.tsx:10 no-unreasoned-state-sync",
    "renderer/components/terminal.tsx:13 no-unreasoned-state-sync",
  ]);
  assert.match(problems[1].message, /updateSide, setOpen, setFlag/u);
});

test("no-hookless-use-function reports use* functions that call no hooks and allows real hooks", () => {
  const problems = check({
    "renderer/lib/helpers.ts": [
      'import * as React from "react";',
      "export function useFormatLabel(label: string) {",
      "  return label.trim();",
      "}",
      "export const useComputeTotal = (a: number, b: number) => a + b;",
      "export function useWindowTitle(title: string) {",
      "  React.useEffect(() => {",
      "    document.title = title;",
      "  }, [title]);",
      "}",
      "export const useContextValue = (ctx: React.Context<string>) => React.use(ctx);",
      "export function userLabel(name: string) {",
      "  return name;",
      "}",
    ].join("\n"),
    "renderer/lib/helpers.test.ts": "export function useFakeHelper() { return 1; }",
  });
  assert.deepEqual(summary(problems), [
    "renderer/lib/helpers.ts:2 no-hookless-use-function",
    "renderer/lib/helpers.ts:5 no-hookless-use-function",
  ]);
});

test("no-local-bounded-body flags direct getReader calls in main/ outside main/shared/bounded-body.ts and respects upper-bound max budgets", () => {
  const problems = check({
    "main/services/example.ts": [
      "export async function read(res: Response) {",
      "  const a = res.body.getReader();",
      "  const b = res.body?.getReader();",
      '  const c = res.body["getReader"]();',
      "  return [a, b, c];",
      "}",
    ].join("\n"),
    "main/shared/bounded-body.ts": "export const r = (b: ReadableStream) => b.getReader();",
    "main/services/example.test.ts": "export const r = (b: ReadableStream) => b.getReader();",
    "renderer/lib/stream.ts": "export const r = (b: ReadableStream) => b.getReader();",
  });
  assert.deepEqual(summary(problems), [
    "main/services/example.ts:2 no-local-bounded-body",
    "main/services/example.ts:3 no-local-bounded-body",
    "main/services/example.ts:4 no-local-bounded-body",
  ]);

  const streaming = {
    "main/services/download.ts": "export const r = (b: ReadableStream) => b.getReader();",
  };
  assert.deepEqual(
    check(streaming, [
      {
        rule: "no-local-bounded-body",
        file: "main/services/download.ts",
        reason: "Streams download chunks directly to disk.",
        max: 1,
      },
    ]),
    [],
  );
  const loose = runCheck(streaming, [
    {
      rule: "no-local-bounded-body",
      file: "main/services/download.ts",
      reason: "Streams download chunks directly to disk.",
      max: 2,
    },
  ]);
  assert.deepEqual(loose.problems, []);
  assert.deepEqual(summary(loose.warnings), ["scripts/aiden-rules-allowlist.json:2 allowlist"]);
  assert.match(loose.warnings[0].message, /lower max to 1/u);
});

test("settings-description-length flags static descriptions over 120 chars and honors allowlist budgets", () => {
  const longText = "A".repeat(121);
  const okText = "B".repeat(120);
  const files = {
    "renderer/components/settings/example-settings.tsx": [
      "export const Example = ({ dynamic }) => (<>",
      `  <Field label="Too long" description="${longText}" />`,
      `  <Field label="Concat" description={"${"C".repeat(70)}" + "${"D".repeat(55)}"} />`,
      `  <Field label="Exactly 120" description="${okText}" />`,
      '  <Field label="Dynamic" description={`Prefix ${dynamic} ${"E".repeat(130)}`} />',
      "</>);",
    ].join("\n"),
    "renderer/components/settings/example-settings.test.tsx": `export const T = () => <Field description="${longText}" />;`,
    "renderer/components/other.tsx": `export const O = () => <Field description="${longText}" />;`,
  };

  const unallowlisted = check(files);
  assert.deepEqual(summary(unallowlisted), [
    "renderer/components/settings/example-settings.tsx:2 settings-description-length",
    "renderer/components/settings/example-settings.tsx:3 settings-description-length",
  ]);
  assert.match(unallowlisted[0].message, /121 characters \(budget: 120\)/u);

  const allowlistedExact = check(files, [
    {
      rule: "settings-description-length",
      file: "renderer/components/settings/example-settings.tsx",
      reason: "Approved exception for test",
      max: 2,
    },
  ]);
  assert.deepEqual(allowlistedExact, []);

  const allowlistedOverBudget = check(files, [
    {
      rule: "settings-description-length",
      file: "renderer/components/settings/example-settings.tsx",
      reason: "Budget too small",
      max: 1,
    },
  ]);
  assert.deepEqual(summary(allowlistedOverBudget), [
    "renderer/components/settings/example-settings.tsx:2 settings-description-length",
    "renderer/components/settings/example-settings.tsx:3 settings-description-length",
  ]);
  assert.match(allowlistedOverBudget[0].message, /allowlist budget is 1/u);
});

test("settings-search-coverage flags unindexed Field, FieldSet, and SettingsDisclosure labels and honors allowlist budgets", () => {
  const files = {
    "renderer/shared/settings-destinations.ts": [
      "export const SETTINGS_DESTINATIONS = [",
      '  { id: "appearance", title: "Appearance", keywords: ["inline visuals", "chat details", "window"] },',
      "];",
    ].join("\n"),
    "renderer/shared/settings-descriptions.ts":
      'export const SETTINGS_DESCRIPTIONS = { appearance: "Pick a theme and chat bubbles." };',
    "renderer/components/settings/example-settings.tsx": [
      "export const Example = () => (<>",
      '  <FieldSet title="Window">',
      '    <Field label="Inline visuals" />',
      "    <Field label={<span><span>Chat bubbles</span></span>} />",
      '    <Field label="Unindexed warp drive" />',
      "  </FieldSet>",
      '  <FieldSet title="Secret lab">',
      '    <SettingsDisclosure title="Quantum controls" />',
      "  </FieldSet>",
      "</>);",
    ].join("\n"),
    "renderer/components/settings/example-settings.test.tsx":
      'export const T = () => <Field label="Unindexed test only" />;',
  };

  const unallowlisted = check(files);
  assert.deepEqual(summary(unallowlisted), [
    "renderer/components/settings/example-settings.tsx:5 settings-search-coverage",
    "renderer/components/settings/example-settings.tsx:7 settings-search-coverage",
    "renderer/components/settings/example-settings.tsx:8 settings-search-coverage",
  ]);
  assert.match(unallowlisted[0].message, /Unindexed warp drive/u);

  const allowlistedExact = check(files, [
    {
      rule: "settings-search-coverage",
      file: "renderer/components/settings/example-settings.tsx",
      reason: "Approved exception for test",
      max: 3,
    },
  ]);
  assert.deepEqual(allowlistedExact, []);

  const allowlistedOverBudget = check(files, [
    {
      rule: "settings-search-coverage",
      file: "renderer/components/settings/example-settings.tsx",
      reason: "Budget too small",
      max: 2,
    },
  ]);
  assert.deepEqual(summary(allowlistedOverBudget), [
    "renderer/components/settings/example-settings.tsx:5 settings-search-coverage",
    "renderer/components/settings/example-settings.tsx:7 settings-search-coverage",
    "renderer/components/settings/example-settings.tsx:8 settings-search-coverage",
  ]);
  assert.match(allowlistedOverBudget[0].message, /allowlist budget is 2/u);
});
