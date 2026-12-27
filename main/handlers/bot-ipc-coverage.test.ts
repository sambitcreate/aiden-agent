import assert from "node:assert/strict";
import fs from "node:fs/promises";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";
import ts from "typescript";
import { BOT_BUBBLES_INVOKE_CHANNELS } from "../../renderer/bot-bubbles-preload-channels.js";
import { PILL_INVOKE_CHANNELS } from "../../renderer/pill-preload-channels.js";
import { NATIVE_INVOKE_CHANNELS } from "../../renderer/preload-channels.js";
import { QUICK_CHAT_INVOKE_CHANNELS } from "../../renderer/quick-chat-preload-channels.js";
import type { TrustedIpcSenderPolicy } from "../trusted-ipc-core.js";
import {
  BOT_BUBBLE_OVERLAY_BOT_ARGUMENT,
  BOT_BUBBLE_OVERLAY_UNSCOPED_CHANNELS,
} from "../windows/bot-bubbles-overlay-access.js";
import * as botGroups from "./bot-lazy-groups.js";
import * as coreGroups from "./core-lazy-groups.js";
import * as featureGroups from "./feature-lazy-groups.js";
import type { LazyIpcGroupDescriptor } from "./lazy-ipc-core.js";
import { SCHEDULED_TASK_IPC_GROUP } from "./scheduled-tasks-ipc-group.js";

const HANDLERS_DIR = path.dirname(fileURLToPath(import.meta.url));
const MAIN_ROOT = path.resolve(HANDLERS_DIR, "..");

/**
 * Shrink-only allowlist of production `main/` files permitted to call raw
 * `ipcMain.handle` / `handleIpc`. All production callers have been migrated to
 * `defineIpcGroup` / `bindTrustedIpcGroup` / `createTrustedIpc`, so this list
 * must remain empty.
 */
const UNMIGRATED_RAW_IPC_ALLOWLIST: readonly string[] = [];

async function collectProductionTsFiles(
  directory: string,
  predicate: (relativeToMain: string, basename: string) => boolean = () => true,
): Promise<string[]> {
  const results: string[] = [];
  const entries = await fs.readdir(directory, { withFileTypes: true });
  for (const entry of entries) {
    const absolutePath = path.join(directory, entry.name);
    if (entry.isDirectory()) {
      if (entry.name === "fixtures" || entry.name === "test-support") continue;
      results.push(...(await collectProductionTsFiles(absolutePath, predicate)));
      continue;
    }
    if (!entry.isFile() || !entry.name.endsWith(".ts") || entry.name.endsWith(".test.ts")) {
      continue;
    }
    const relativeToMain = path.relative(MAIN_ROOT, absolutePath).split(path.sep).join("/");
    if (predicate(relativeToMain, entry.name)) {
      results.push(relativeToMain);
    }
  }
  return results.sort();
}

function isGroupDescriptor(value: unknown): value is LazyIpcGroupDescriptor {
  return (
    typeof value === "object" &&
    value !== null &&
    "name" in value &&
    typeof (value as { name: unknown }).name === "string" &&
    "channels" in value &&
    Array.isArray((value as { channels: unknown }).channels) &&
    "policies" in value &&
    typeof (value as { policies: unknown }).policies === "object" &&
    (value as { policies: unknown }).policies !== null
  );
}

async function extractInlineTrustedIpcPolicies(
  relativePaths: readonly string[],
): Promise<Map<string, TrustedIpcSenderPolicy>> {
  const policies = new Map<string, TrustedIpcSenderPolicy>();
  for (const relativePath of relativePaths) {
    const absolutePath = path.join(MAIN_ROOT, relativePath);
    const source = await fs.readFile(absolutePath, "utf8");
    const sourceFile = ts.createSourceFile(
      absolutePath,
      source,
      ts.ScriptTarget.Latest,
      true,
      ts.ScriptKind.TS,
    );

    const visit = (node: ts.Node): void => {
      if (
        ts.isCallExpression(node) &&
        ts.isPropertyAccessExpression(node.expression) &&
        node.expression.name.text === "handle" &&
        node.arguments.length >= 2 &&
        ts.isStringLiteral(node.arguments[0]!) &&
        ts.isObjectLiteralExpression(node.arguments[1]!)
      ) {
        const channel = node.arguments[0]!.text;
        let policy: TrustedIpcSenderPolicy = "main-window";
        for (const prop of node.arguments[1]!.properties) {
          if (
            ts.isPropertyAssignment(prop) &&
            ts.isIdentifier(prop.name) &&
            prop.name.text === "policy" &&
            ts.isStringLiteral(prop.initializer)
          ) {
            policy = prop.initializer.text as TrustedIpcSenderPolicy;
          }
        }
        policies.set(channel, policy);
      }
      ts.forEachChild(node, visit);
    };
    visit(sourceFile);
  }
  return policies;
}

test("no production module in main/ (outside platform.ts) references raw ipcMain.handle, electronIpcMain.handle, or handleIpc", async () => {
  const modules = await collectProductionTsFiles(MAIN_ROOT, (rel) => rel !== "platform.ts");
  assert.ok(
    modules.length >= 100,
    `Expected at least 100 discovered production modules in main/, found ${modules.length}`,
  );

  const allowlistSet = new Set(UNMIGRATED_RAW_IPC_ALLOWLIST);
  const violations: string[] = [];
  const filesWithRawIpc = new Set<string>();

  for (const relativePath of modules) {
    const absolutePath = path.join(MAIN_ROOT, relativePath);
    const source = await fs.readFile(absolutePath, "utf8");
    const sourceFile = ts.createSourceFile(
      absolutePath,
      source,
      ts.ScriptTarget.Latest,
      true,
      ts.ScriptKind.TS,
    );

    const fileViolations: string[] = [];
    const visit = (node: ts.Node): void => {
      if (ts.isImportSpecifier(node)) {
        const importedName = (node.propertyName ?? node.name).text;
        if (importedName === "handleIpc") {
          fileViolations.push(`${relativePath}: imports handleIpc`);
        }
      }

      if (ts.isIdentifier(node) && node.text === "handleIpc") {
        if (!ts.isImportSpecifier(node.parent)) {
          fileViolations.push(`${relativePath}: references handleIpc`);
        }
      }

      if (
        ts.isPropertyAccessExpression(node) &&
        node.name.text === "handle" &&
        ts.isIdentifier(node.expression) &&
        (node.expression.text === "ipcMain" || node.expression.text === "electronIpcMain")
      ) {
        fileViolations.push(`${relativePath}: references ${node.expression.text}.handle`);
      }

      ts.forEachChild(node, visit);
    };

    visit(sourceFile);

    if (fileViolations.length > 0) {
      filesWithRawIpc.add(relativePath);
      if (!allowlistSet.has(relativePath)) {
        violations.push(...fileViolations);
      }
    }
  }

  // Enforce shrink-only allowlist: every allowlisted entry must still have a raw IPC call.
  const staleAllowlist = UNMIGRATED_RAW_IPC_ALLOWLIST.filter((file) => !filesWithRawIpc.has(file));
  assert.deepEqual(
    staleAllowlist,
    [],
    `Remove migrated files from UNMIGRATED_RAW_IPC_ALLOWLIST: ${staleAllowlist.join(", ")}`,
  );

  assert.deepEqual(
    violations,
    [],
    `All production modules in main/ must register IPC through the centralized trusted IPC registrar:\n${violations.join("\n")}`,
  );
});

test("every registerLazyIpcGroup call in main/handlers/index.ts passes a typed descriptor and loader", async () => {
  const indexPath = path.join(HANDLERS_DIR, "index.ts");
  const source = await fs.readFile(indexPath, "utf8");
  const sourceFile = ts.createSourceFile(
    indexPath,
    source,
    ts.ScriptTarget.Latest,
    true,
    ts.ScriptKind.TS,
  );

  let callCount = 0;
  const legacyCalls: string[] = [];

  const visit = (node: ts.Node): void => {
    if (
      ts.isCallExpression(node) &&
      ts.isIdentifier(node.expression) &&
      node.expression.text === "registerLazyIpcGroup"
    ) {
      callCount += 1;
      if (node.arguments.length !== 2 || ts.isStringLiteral(node.arguments[0]!)) {
        const line = sourceFile.getLineAndCharacterOfPosition(node.getStart(sourceFile)).line + 1;
        legacyCalls.push(`handlers/index.ts:${line}: ${node.getText(sourceFile).slice(0, 80)}`);
      }
    }
    ts.forEachChild(node, visit);
  };
  visit(sourceFile);

  assert.ok(callCount >= 55, `Expected at least 55 registerLazyIpcGroup calls, found ${callCount}`);
  assert.deepEqual(
    legacyCalls,
    [],
    `All registerLazyIpcGroup calls must pass a typed defineIpcGroup descriptor:\n${legacyCalls.join("\n")}`,
  );
});

test("typed IPC sender policies across all groups and inline handlers match all secondary-surface preload allowlists exactly", async () => {
  const allGroups: LazyIpcGroupDescriptor[] = [
    ...(Object.values(botGroups) as unknown[]).filter(isGroupDescriptor),
    SCHEDULED_TASK_IPC_GROUP,
    ...(Object.values(coreGroups) as unknown[]).filter(isGroupDescriptor),
    ...(Object.values(featureGroups) as unknown[]).filter(isGroupDescriptor),
  ];

  const allPolicies = new Map<string, TrustedIpcSenderPolicy>();
  for (const group of allGroups) {
    for (const [channel, policy] of Object.entries(group.policies)) {
      assert.equal(
        allPolicies.has(channel),
        false,
        `Duplicate channel across IPC groups: ${channel}`,
      );
      allPolicies.set(channel, policy);
    }
  }

  const inlinePolicies = await extractInlineTrustedIpcPolicies([
    "platform.ts",
    "index.ts",
    "handlers/index.ts",
    "handlers/window-controls.ts",
  ]);
  for (const [channel, policy] of inlinePolicies) {
    assert.equal(
      allPolicies.has(channel),
      false,
      `Duplicate channel between inline handler and IPC group: ${channel}`,
    );
    allPolicies.set(channel, policy);
  }

  const overlayReachable = new Set<string>();
  const quickChatReachable = new Set<string>();
  const pillReachable = new Set<string>();

  for (const [channel, policy] of allPolicies) {
    if (
      policy === "main-or-bubble-overlay" ||
      policy === "overlay-only" ||
      policy === "main-or-bubble-overlay-or-quick-chat" ||
      policy === "any-trusted-window"
    ) {
      overlayReachable.add(channel);
    }
    if (
      policy === "main-or-quick-chat" ||
      policy === "quick-chat-only" ||
      policy === "main-or-quick-chat-or-pill" ||
      policy === "main-or-bubble-overlay-or-quick-chat" ||
      policy === "any-trusted-window"
    ) {
      quickChatReachable.add(channel);
    }
    if (
      policy === "pill-only" ||
      policy === "main-or-quick-chat-or-pill" ||
      policy === "any-trusted-window"
    ) {
      pillReachable.add(channel);
    }
  }

  // 1. Bot bubble overlay: every policy-reachable channel matches BOT_BUBBLES_INVOKE_CHANNELS
  //    AND is accounted for in the fail-closed overlay scoping tables.
  assert.deepEqual(
    [...overlayReachable].sort(),
    [...BOT_BUBBLES_INVOKE_CHANNELS].sort(),
    "Overlay-reachable channels in typed IPC policies must match BOT_BUBBLES_INVOKE_CHANNELS exactly",
  );

  const mappedOverlayChannels = new Set<string>([
    "bots:list",
    ...Object.keys(BOT_BUBBLE_OVERLAY_BOT_ARGUMENT),
    ...BOT_BUBBLE_OVERLAY_UNSCOPED_CHANNELS,
  ]);
  assert.deepEqual(
    [...overlayReachable].sort(),
    [...mappedOverlayChannels].sort(),
    "Overlay-reachable channels must match BOT_BUBBLE_OVERLAY_BOT_ARGUMENT + BOT_BUBBLE_OVERLAY_UNSCOPED_CHANNELS + bots:list",
  );

  // 2. Quick Chat: every policy-reachable channel matches QUICK_CHAT_INVOKE_CHANNELS
  //    plus the native preload bridge channels exposed in quick-chat-preload-core.ts.
  const expectedQuickChatChannels = new Set<string>([
    ...QUICK_CHAT_INVOKE_CHANNELS,
    NATIVE_INVOKE_CHANNELS.attachmentDroppedRead,
    NATIVE_INVOKE_CHANNELS.attachmentClipboardRead,
    NATIVE_INVOKE_CHANNELS.mediaStatus,
    NATIVE_INVOKE_CHANNELS.mediaRequest,
  ]);
  assert.deepEqual(
    [...quickChatReachable].sort(),
    [...expectedQuickChatChannels].sort(),
    "Quick Chat-reachable channels in typed IPC policies must match QUICK_CHAT_INVOKE_CHANNELS + Quick Chat native preload channels exactly",
  );

  // 3. Dictation pill: every policy-reachable channel matches PILL_INVOKE_CHANNELS
  //    plus the native microphone channels exposed in preload-pill.ts.
  const expectedPillChannels = new Set<string>([
    ...PILL_INVOKE_CHANNELS,
    NATIVE_INVOKE_CHANNELS.mediaStatus,
    NATIVE_INVOKE_CHANNELS.mediaRequest,
  ]);
  assert.deepEqual(
    [...pillReachable].sort(),
    [...expectedPillChannels].sort(),
    "Pill-reachable channels in typed IPC policies must match PILL_INVOKE_CHANNELS + Pill native preload channels exactly",
  );

  assert.equal(botGroups.BOT_ROUTINE_IPC_GROUP.channels.length, 6);
  assert.equal(botGroups.BOT_READ_IPC_GROUP.channels.length, 1);
  assert.equal(botGroups.BOT_IPC_GROUP.channels.length, 87);
  assert.equal(botGroups.BOT_BUBBLE_IPC_GROUP.channels.length, 11);
  assert.equal(botGroups.BOT_COMPUTER_IPC_GROUP.channels.length, 20);
  assert.equal(botGroups.BOT_WORKSPACE_CHAT_IPC_GROUP.channels.length, 4);
  assert.equal(SCHEDULED_TASK_IPC_GROUP.channels.length, 17);
});

test("bots-read.ts preserves lazy loading and never statically imports bots.ts, bot-application-service-main.ts, or bot-bubbles-window.ts", async () => {
  const botsReadPath = path.join(HANDLERS_DIR, "bots-read.ts");
  const source = await fs.readFile(botsReadPath, "utf8");
  const sourceFile = ts.createSourceFile(
    botsReadPath,
    source,
    ts.ScriptTarget.Latest,
    true,
    ts.ScriptKind.TS,
  );

  const staticImports: string[] = [];
  for (const statement of sourceFile.statements) {
    if (ts.isImportDeclaration(statement) && ts.isStringLiteral(statement.moduleSpecifier)) {
      staticImports.push(statement.moduleSpecifier.text);
    }
  }

  for (const forbidden of ["bots.js", "bot-application-service-main.js", "bot-bubbles-window.js"]) {
    assert.equal(
      staticImports.some((specifier) => specifier.endsWith(forbidden)),
      false,
      `bots-read.ts must not eagerly import ${forbidden}`,
    );
  }
});
