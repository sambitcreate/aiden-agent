import "../../main/bots/test-dom";
import assert from "node:assert/strict";
import * as fs from "node:fs";
import * as path from "node:path";
import { afterEach, test } from "node:test";
import { fileURLToPath } from "node:url";
import { cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { installBotTestIpc } from "../../main/bots/test-dom";
import { DiagnosticsSettings } from "./diagnostics-settings";

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../../..");
const source = (relative: string) => fs.readFileSync(path.join(root, relative), "utf8");

test("Settings exposes local-only reveal export delete and explicit crash consent", () => {
  const component = source("renderer/components/settings/diagnostics-settings.tsx");
  assert.match(component, /Nothing is uploaded automatically/u);
  assert.match(component, /diagnosticsApi\.reveal/u);
  assert.match(component, /diagnosticsApi\.export\(includeCrashDumps\)/u);
  assert.match(component, /diagnosticsApi\.delete/u);
  assert.match(component, /Memory dumps can contain prompts, workspace content, or credentials/u);
  assert.match(component, /confirmVariant="destructive"/u);
  assert.match(component, /returnFocus/u);
  assert.match(component, /Active until Aiden restarts/u);
});

afterEach(cleanup);

test("crash capture keeps its sensitivity warning on the row and its retention in a hint", async () => {
  installBotTestIpc({
    "diagnostics:status": () => ({
      retainedBytes: 2_048,
      fileCount: 1,
      oldestAt: null,
      newestAt: null,
      sinkFailed: false,
      droppedWrites: 0,
      diagnosticMode: {
        enabled: false,
        expiresAt: null,
        disablesOnRestart: true,
        crashDumpCount: 0,
      },
    }),
    "analytics:status": () => ({ enabled: false, hasKey: false, envDisabled: false }),
  });
  render(<DiagnosticsSettings />);
  const trigger = await screen.findByRole("button", { name: /^Diagnostics/u });
  const disclosure = trigger.closest("[data-state]") as HTMLElement | null;
  assert.ok(disclosure);
  assert.equal(trigger.getAttribute("aria-expanded"), "false");
  await screen.findByText(/2\.0 KB across 1 file · Crash capture off/u);
  // Delete diagnostic data stays outside the fold.
  const deleteButton = screen.getByRole("button", { name: "Delete…" });
  assert.equal(disclosure.contains(deleteButton), false);

  fireEvent.click(trigger);
  const row = await screen.findByRole("group", { name: "Crash capture" });
  await screen.findByText(/Off by default\./u);
  assert.match(row.textContent ?? "", /may contain sensitive app or workspace data/u);
  fireEvent.click(within(row).getByRole("button", { name: "About crash capture" }));
  const hint = (await screen.findByRole("tooltip")).textContent ?? "";
  assert.match(hint, /never uploaded automatically/u);
  assert.match(hint, /at most three, for seven days/u);
});

test("Diagnostics opens automatically when crash capture is active or storage inspection fails", async () => {
  installBotTestIpc({
    "diagnostics:status": () => ({
      retainedBytes: 4_096,
      fileCount: 2,
      oldestAt: null,
      newestAt: null,
      sinkFailed: false,
      droppedWrites: 0,
      diagnosticMode: {
        enabled: true,
        expiresAt: null,
        disablesOnRestart: true,
        crashDumpCount: 1,
      },
    }),
    "analytics:status": () => ({ enabled: false, hasKey: false, envDisabled: false }),
  });
  render(<DiagnosticsSettings />);
  await screen.findByText(/4\.0 KB across 2 files · Crash capture active/u);
  const activeTrigger = screen.getByRole("button", { name: /^Diagnostics/u });
  assert.equal(activeTrigger.getAttribute("aria-expanded"), "true");
  cleanup();

  installBotTestIpc({
    "diagnostics:status": () => {
      throw new Error("disk unreadable");
    },
    "analytics:status": () => ({ enabled: false, hasKey: false, envDisabled: false }),
  });
  render(<DiagnosticsSettings />);
  await screen.findByText(/Storage unavailable · Crash capture off/u);
  const failedTrigger = screen.getByRole("button", { name: /^Diagnostics/u });
  assert.equal(failedTrigger.getAttribute("aria-expanded"), "true");
});

test("renderer fault forwarding is main-policy-owned, categorical, and rate-limited", () => {
  const diagnostics = source("renderer/lib/dev-log.ts");
  const rootEntry = source("renderer/main/app.tsx");
  const boundary = source("renderer/components/ui-core.tsx");
  assert.doesNotMatch(diagnostics, /import\.meta\.env\.DEV|String\(reason\)/u);
  assert.match(diagnostics, /diagnosticsApi\.policy\(\)/u);
  assert.match(diagnostics, /state\.sent < policy\.maxPerKey/u);
  assert.match(diagnostics, /suppressed/u);
  assert.match(rootEntry, /onUncaughtError/u);
  assert.match(rootEntry, /onCaughtError/u);
  assert.match(rootEntry, /onRecoverableError/u);
  assert.match(boundary, /componentDidCatch/u);
  assert.match(boundary, /Reference \{referenceId\}/u);
  assert.doesNotMatch(boundary, /error\.message/u);
});

test("diagnostic IPC surface does not retain the arbitrary devlog writer", () => {
  const handlers = source("main/handlers/diagnostics.ts");
  const index = source("main/handlers/index.ts");
  assert.match(handlers, /parseRendererReport/u);
  assert.match(handlers, /uploadToServer: false/u);
  assert.doesNotMatch(handlers, /renderer-crashed/u);
  assert.match(
    handlers,
    /rendererDiagnosticClassification\(report\.errorType, report\.suppressed\)/u,
  );
  assert.match(handlers, /failurePhase:/u);
  assert.match(source("main/index.ts"), /code: "renderer-crashed"/u);
  assert.doesNotMatch(index, /devlog:write|String\(message\)/u);
});

test("damaged chat files are reported only when some were set aside", async () => {
  const { quarantinedChatsNotice } = await import("../../shared/diagnostics.js");
  assert.equal(quarantinedChatsNotice(undefined), null);
  assert.equal(quarantinedChatsNotice(0), null);
  assert.match(quarantinedChatsNotice(1) ?? "", /^1 damaged chat file .*set it aside unchanged/u);
  assert.match(
    quarantinedChatsNotice(3) ?? "",
    /^3 damaged chat files .*set them aside unchanged/u,
  );
});
