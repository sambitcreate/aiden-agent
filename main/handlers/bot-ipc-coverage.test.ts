import assert from "node:assert/strict";
import fs from "node:fs/promises";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";
import ts from "typescript";
import { BOT_BUBBLES_INVOKE_CHANNELS } from "../../renderer/bot-bubbles-preload-channels.js";
import {
  BOT_BUBBLE_OVERLAY_BOT_ARGUMENT,
  BOT_BUBBLE_OVERLAY_UNSCOPED_CHANNELS,
} from "../windows/bot-bubbles-overlay-access.js";
import {
  BOT_BUBBLE_IPC_GROUP,
  BOT_COMPUTER_IPC_GROUP,
  BOT_IPC_GROUP,
  BOT_READ_IPC_GROUP,
  BOT_ROUTINE_IPC_GROUP,
  BOT_WORKSPACE_CHAT_IPC_GROUP,
} from "./bot-lazy-groups.js";
import { SCHEDULED_TASK_IPC_GROUP } from "./scheduled-tasks-ipc-group.js";

const HANDLERS_DIR = path.dirname(fileURLToPath(import.meta.url));
const MAIN_ROOT = path.resolve(HANDLERS_DIR, "..");
const SERVICES_DIR = path.join(MAIN_ROOT, "services");
const BOT_OR_SCHEDULED_BASENAME = /^(?:bots?(?:[-.]|$)|scheduled-)/u;

async function collectProductionTsFiles(
  directory: string,
  predicate: (relativeToMain: string, basename: string) => boolean,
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

async function discoverBotAndScheduledTaskModules(): Promise<string[]> {
  const handlerModules = await collectProductionTsFiles(HANDLERS_DIR, (_rel, basename) =>
    BOT_OR_SCHEDULED_BASENAME.test(basename),
  );
  const serviceModules = await collectProductionTsFiles(
    SERVICES_DIR,
    (rel, basename) => rel.startsWith("services/bot-") || BOT_OR_SCHEDULED_BASENAME.test(basename),
  );
  return [...handlerModules, ...serviceModules].sort();
}

test("no bot or scheduled-task handler module references raw ipcMain.handle, electronIpcMain.handle, or handleIpc", async () => {
  const modules = await discoverBotAndScheduledTaskModules();
  // Sanity-check that dynamic filesystem discovery found the full surface.
  assert.ok(
    modules.length >= 29,
    `Expected at least 29 discovered Bot/scheduled-task modules, found ${modules.length}`,
  );
  const discoveredSet = new Set(modules);
  for (const required of [
    "handlers/bots.ts",
    "handlers/bots-read.ts",
    "handlers/bot-bubbles.ts",
    "handlers/bot-computers.ts",
    "handlers/bot-routines.ts",
    "handlers/bot-workspace-chats.ts",
    "handlers/scheduled-tasks.ts",
    "services/bot-computers/bot-computers-main.ts",
  ]) {
    assert.ok(discoveredSet.has(required), `Dynamic discovery missed ${required}`);
  }

  const violations: string[] = [];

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

    const visit = (node: ts.Node): void => {
      if (ts.isImportSpecifier(node)) {
        const importedName = (node.propertyName ?? node.name).text;
        if (importedName === "handleIpc") {
          violations.push(`${relativePath}: imports handleIpc`);
        }
      }

      if (ts.isIdentifier(node) && node.text === "handleIpc") {
        // Avoid double-reporting the import specifier identifier itself.
        if (!ts.isImportSpecifier(node.parent)) {
          violations.push(`${relativePath}: references handleIpc`);
        }
      }

      if (
        ts.isPropertyAccessExpression(node) &&
        node.name.text === "handle" &&
        ts.isIdentifier(node.expression) &&
        (node.expression.text === "ipcMain" || node.expression.text === "electronIpcMain")
      ) {
        violations.push(`${relativePath}: references ${node.expression.text}.handle`);
      }

      ts.forEachChild(node, visit);
    };

    visit(sourceFile);
  }

  assert.deepEqual(
    violations,
    [],
    `Bot and scheduled-task modules must register through the centralized trusted IPC registrar:\n${violations.join("\n")}`,
  );
});

test("typed Bot IPC group sender policies match the bubble overlay preload allowlist and overlay scoping tables exactly", () => {
  const allGroups = [
    BOT_ROUTINE_IPC_GROUP,
    BOT_READ_IPC_GROUP,
    BOT_IPC_GROUP,
    BOT_BUBBLE_IPC_GROUP,
    BOT_COMPUTER_IPC_GROUP,
    BOT_WORKSPACE_CHAT_IPC_GROUP,
    SCHEDULED_TASK_IPC_GROUP,
  ] as const;

  const overlayReachable = new Set<string>();
  const allChannels = new Set<string>();

  for (const group of allGroups) {
    for (const [channel, policy] of Object.entries(group.policies)) {
      assert.equal(allChannels.has(channel), false, `Duplicate channel across groups: ${channel}`);
      allChannels.add(channel);
      if (policy === "main-or-bubble-overlay" || policy === "overlay-only") {
        overlayReachable.add(channel);
      }
    }
  }

  const expectedBotOverlayChannels = [...BOT_BUBBLES_INVOKE_CHANNELS].filter((channel) =>
    channel.startsWith("bots:"),
  );

  assert.deepEqual(
    [...overlayReachable].sort(),
    [...expectedBotOverlayChannels].sort(),
    "Overlay-reachable Bot channels in typed IPC groups must match bots:* entries in BOT_BUBBLES_INVOKE_CHANNELS",
  );

  // Every overlay-reachable channel must be explicitly accounted for in the fail-closed overlay scoping tables.
  const mappedOverlayChannels = new Set<string>([
    "bots:list",
    ...Object.keys(BOT_BUBBLE_OVERLAY_BOT_ARGUMENT),
    ...BOT_BUBBLE_OVERLAY_UNSCOPED_CHANNELS,
  ]);
  assert.deepEqual(
    [...overlayReachable].sort(),
    [...mappedOverlayChannels].sort(),
    "Overlay-reachable Bot channels must match BOT_BUBBLE_OVERLAY_BOT_ARGUMENT + BOT_BUBBLE_OVERLAY_UNSCOPED_CHANNELS + bots:list",
  );

  assert.equal(BOT_ROUTINE_IPC_GROUP.channels.length, 7);
  assert.equal(BOT_READ_IPC_GROUP.channels.length, 1);
  assert.equal(BOT_IPC_GROUP.channels.length, 87);
  assert.equal(BOT_BUBBLE_IPC_GROUP.channels.length, 11);
  assert.equal(BOT_COMPUTER_IPC_GROUP.channels.length, 20);
  assert.equal(BOT_WORKSPACE_CHAT_IPC_GROUP.channels.length, 4);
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
