// IPC contract guard: parse production TypeScript so the test inventory cannot
// drift away from the channels that main actually registers or broadcasts.

import assert from "node:assert/strict";
import * as fs from "node:fs/promises";
import * as path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";
import * as ts from "typescript";
import {
  INVOKE_PREFIXES,
  NATIVE_INVOKE_CHANNELS,
  NOTIFICATION_CHANNELS,
} from "../../renderer/preload-channels.js";
import {
  QUICK_CHAT_INVOKE_CHANNELS,
  QUICK_CHAT_NOTIFICATION_CHANNELS,
} from "../../renderer/quick-chat-preload-channels.js";
import {
  BOT_BUBBLES_INVOKE_CHANNELS,
  BOT_BUBBLES_NOTIFICATION_CHANNELS,
} from "../../renderer/bot-bubbles-preload-channels.js";
import {
  createAttachmentPreloadBridge,
  PRELOAD_MAX_ATTACHMENT_BYTES,
  PRELOAD_MAX_ATTACHMENT_PATHS,
  PRELOAD_MAX_CLIPBOARD_IMAGES,
  PRELOAD_MAX_IMAGE_BYTES,
} from "../../renderer/preload-attachments.js";
import type { AuthPrompt } from "@earendil-works/pi-ai";
import {
  MAX_ATTACHMENT_BATCH_BYTES,
  MAX_CLIPBOARD_IMAGES,
  MAX_IMAGE_BYTES,
} from "../services/attachments.js";
import {
  OPENAI_CODEX_PROVIDER_ID as MainCodexProviderId,
  type CodexModelSummary as MainCodexModelSummary,
  type CodexProviderSnapshot as MainCodexProviderSnapshot,
} from "../services/codex-provider.js";
import type {
  GitCommitCapability as MainGitCommitCapability,
  GitComparison as MainGitComparison,
  GitFileDiff as MainGitFileDiff,
  GitPushResult as MainGitPushResult,
  GitReview as MainGitReview,
} from "../services/git.js";
import type { HookBlockedPromptV1 as MainHookBlockedPromptV1 } from "../services/hook-blocked-prompt.js";
import type {
  ProviderAuthDoneDto,
  ProviderAuthErrorDto,
  ProviderAuthEventDto,
  ProviderAuthPromptDto,
  ProviderAuthPromptType as MainProviderAuthPromptType,
  ProviderAuthSelectOptionDto,
} from "../services/provider-auth-flow-core.js";
import type { SubagentRole } from "../services/subagents/capability-profile.js";
import type {
  SubagentModelRoleSetting as MainSubagentModelRoleSetting,
  SubagentModelSettings as MainSubagentModelSettings,
} from "../services/subagents/subagent-model-selection.js";
import type {
  AppSettings as MainAppSettings,
  AssistantConfig as MainAssistantConfig,
  Chat as MainChat,
  ChatMessage as MainChatMessage,
  ChatMeta as MainChatMeta,
  ChatStartParams as MainChatStartParams,
  DiscoveredSkill as MainDiscoveredSkill,
  ManagedWorktree as MainManagedWorktree,
  Provider as MainProvider,
  ScheduledRun as MainScheduledRun,
  ScheduledTask as MainScheduledTask,
  ScheduledTaskInput as MainScheduledTaskInput,
  StoredProvider as MainStoredProvider,
  UsageTokenBreakdown as MainUsageTokenBreakdown,
} from "../services/types.js";
import type {
  WorkspaceFileEntry as MainWorkspaceFileEntry,
  WorkspaceFileIndex as MainWorkspaceFileIndex,
} from "../services/workspace-files.js";
import {
  OPENAI_CODEX_PROVIDER_ID as RendererCodexProviderId,
  type AppSettings as RendererAppSettings,
  type AssistantConfig as RendererAssistantConfig,
  type Chat as RendererChat,
  type ChatMessage as RendererChatMessage,
  type ChatMeta as RendererChatMeta,
  type ChatMetadataUpdated,
  type ChatStartParams as RendererChatStartParams,
  type CodexModelSummary as RendererCodexModelSummary,
  type CodexProviderSnapshot as RendererCodexProviderSnapshot,
  type DiscoveredSkill as RendererDiscoveredSkill,
  type GitCommitCapability as RendererGitCommitCapability,
  type GitComparison as RendererGitComparison,
  type GitFileDiff as RendererGitFileDiff,
  type GitPushResult as RendererGitPushResult,
  type GitReview as RendererGitReview,
  type HookBlockedPromptV1 as RendererHookBlockedPromptV1,
  type ManagedWorktree as RendererManagedWorktree,
  type Provider as RendererProvider,
  type ProviderAuthDone as RendererProviderAuthDone,
  type ProviderAuthError as RendererProviderAuthError,
  type ProviderAuthEvent as RendererProviderAuthEvent,
  type ProviderAuthPrompt as RendererProviderAuthPrompt,
  type ProviderAuthSelectOption as RendererProviderAuthSelectOption,
  type ScheduledRun as RendererScheduledRun,
  type ScheduledTask as RendererScheduledTask,
  type ScheduledTaskInput as RendererScheduledTaskInput,
  type SubagentModelRoleSetting as RendererSubagentModelRoleSetting,
  type SubagentModelSettings as RendererSubagentModelSettings,
  type UsageTokenBreakdown as RendererUsageTokenBreakdown,
  type WorkspaceFileEntry as RendererWorkspaceFileEntry,
  type WorkspaceFileIndex as RendererWorkspaceFileIndex,
} from "../../renderer/lib/types.js";
import { MAX_ATTACHMENTS_PER_MESSAGE } from "../../renderer/shared/attachment-contract.js";
import type { ChatMetadataUpdatedPatch } from "../../renderer/shared/chat-metadata-update.js";
import { OPENAI_CODEX_PROVIDER_ID as SharedCodexProviderId } from "../../renderer/shared/ipc-provider-contracts.js";
import type { SubagentSnapshotRole } from "../../renderer/shared/subagent-runs.js";
import { createLazyModule } from "../lazy-module.js";
import { createLoadedSubsystemRegistry } from "../loaded-subsystems.js";
import {
  createLazyLlmLifecycleClient,
  type LoadedLlmLifecyclePort,
} from "../services/llm-turn-gates.js";
import {
  closeLazyIpcGroups,
  createIpcCaptureScope,
  createLazyIpcGroup,
  settleInFlightLazyIpcGroups,
  type IpcInvokeHandler,
} from "./lazy-ipc-core.js";

interface IpcInventory {
  handlers: Set<string>;
  notifications: Set<string>;
}

const REPO_ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../..");
const MAIN_ROOT = path.join(REPO_ROOT, "main");
const RENDERER_ROOT = path.join(REPO_ROOT, "renderer");
const PRELOAD_PATH = path.join(RENDERER_ROOT, "preload.ts");
const PRELOAD_ATTACHMENTS_PATH = path.join(RENDERER_ROOT, "preload-attachments.ts");
const RENDERER_IPC_PATH = path.join(RENDERER_ROOT, "lib", "ipc.ts");
const RENDERER_IPC_VOICE_PATH = path.join(RENDERER_ROOT, "lib", "ipc-voice.ts");
const RENDERER_SPLIT_IPC_PATHS = [
  "ipc-app-proposals.ts",
  "ipc-bots.ts",
  "ipc-devices.ts",
  "ipc-diagnostics.ts",
  "ipc-images.ts",
  "ipc-remote.ts",
  "ipc-schedule.ts",
  "ipc-settings.ts",
  "ipc-subagents.ts",
  "ipc-tts.ts",
  "ipc-turn-checkpoints.ts",
].map((name) => path.join(RENDERER_ROOT, "lib", name));
const RENDERER_BOT_PEERS_API_PATH = path.join(RENDERER_ROOT, "lib", "bot-peers-api.ts");
const ATTACHMENT_HANDLER_PATH = path.join(MAIN_ROOT, "handlers", "attachments.ts");

/**
 * Explicit exemptions for desktop IPC client methods that intentionally have no
 * main-window production caller in `renderer/`. Every entry must map to a method
 * that currently exists in `renderer/` and carry an auditable reason.
 */
const DESKTOP_IPC_CALLER_ALLOWLIST: Readonly<Record<string, string>> = {
  "botsApi.issues.list":
    "Retained on main/handlers/bot-issues.ts; main window currently reads open issues via bots:live:summary.",
  "botsApi.routineModels.directory":
    "Retained on main/handlers/bot-routine-models.ts alongside read/catalog/save/readRuns.",
  "botsApi.rules.get":
    "Retained on main/handlers/bot-rules.ts for E2E fixtures while Settings uses approvalRulesApi.",
  "botsApi.rules.update":
    "Retained on main/handlers/bot-rules.ts for E2E fixtures while Settings uses approvalRulesApi.",
  "botsApi.sessionState":
    "bots:sessionState serves Bot bubbles overlay via botBubblesApi.sessionState while main window uses bots:live:subscribe.",
  "chatsApi.create":
    "chats:create is exercised directly by E2E specs while desktop flows call chatsApi.createWithFirstMessage.",
  "formFillApi.cancel":
    "Fail-closed form-fill artifact surface verified by main/services/computer-use/controller-form-fill.test.ts.",
  "formFillApi.download":
    "Fail-closed form-fill artifact surface verified by main/services/computer-use/controller-form-fill.test.ts.",
  "formFillApi.onProgress":
    "Fail-closed form-fill progress subscription retained alongside form-fill status/remove controls.",
  "formFillApi.setEnabled":
    "Fail-closed form-fill toggle verified by main/services/computer-use/controller-form-fill.test.ts.",
  "peerHostsApi.operation":
    "Retained throwing RPC wrapper over remote:peerOperation alongside peerHostsApi.call.",
  "peerHostsApi.pair":
    "Retained direct payload pairing wrapper over remote:peersPair alongside pairRequest/pairSetupCode/pairLink.",
  "providersApi.listModels": "Retained on main/handlers/providers.ts alongside providersApi.test.",
  "workspacesApi.get":
    "workspaces:get is exercised directly by E2E specs while desktop flows read workspacesApi.list.",
};

function calleeName(expression: ts.LeftHandSideExpression): string | undefined {
  if (ts.isIdentifier(expression)) return expression.text;
  if (ts.isPropertyAccessExpression(expression)) return expression.name.text;
  return undefined;
}

function literalValue(
  expression: ts.Expression | undefined,
  channelConstants: ReadonlyMap<string, string>,
): string | undefined {
  if (!expression) return undefined;
  if (ts.isStringLiteralLike(expression)) return expression.text;
  if (ts.isIdentifier(expression)) return channelConstants.get(expression.text);
  if (ts.isPropertyAccessExpression(expression) && ts.isIdentifier(expression.expression)) {
    return channelConstants.get(`${expression.expression.text}.${expression.name.text}`);
  }
  return undefined;
}

function unwrapConstAssertion(expression: ts.Expression): ts.Expression {
  return ts.isAsExpression(expression) || ts.isSatisfiesExpression(expression)
    ? unwrapConstAssertion(expression.expression)
    : expression;
}

/** Resolve a channel template only when every interpolation has a literal, bounded loop domain. */
function channelValues(
  expression: ts.Expression | undefined,
  constants: ReadonlyMap<string, string>,
): string[] {
  const literal = literalValue(expression, constants);
  if (literal !== undefined) return [literal];
  if (!expression || !ts.isTemplateExpression(expression)) return [];
  let values = [expression.head.text];
  for (const span of expression.templateSpans) {
    let domain: string[] = [];
    if (ts.isIdentifier(span.expression)) {
      const name = span.expression.text;
      for (let parent: ts.Node | undefined = expression.parent; parent; parent = parent.parent) {
        if (!ts.isForOfStatement(parent) || !ts.isVariableDeclarationList(parent.initializer))
          continue;
        const declaration = parent.initializer.declarations[0];
        if (!declaration || !ts.isIdentifier(declaration.name) || declaration.name.text !== name)
          continue;
        const array = unwrapConstAssertion(parent.expression);
        if (
          ts.isArrayLiteralExpression(array) &&
          array.elements.length <= 64 &&
          array.elements.every(ts.isStringLiteralLike)
        )
          domain = array.elements.map((entry) => (entry as ts.StringLiteralLike).text);
        break;
      }
    }
    if (!domain.length || values.length * domain.length > 256) return [];
    values = values.flatMap((prefix) => domain.map((value) => prefix + value + span.literal.text));
  }
  return values;
}

function collectChannelConstants(sourceFiles: readonly ts.SourceFile[]): Map<string, string> {
  const constants = new Map<string, string>();
  for (const sourceFile of sourceFiles) {
    const visit = (node: ts.Node): void => {
      if (
        ts.isVariableDeclaration(node) &&
        ts.isIdentifier(node.name) &&
        node.name.text.endsWith("_CHANNEL") &&
        node.initializer &&
        ts.isStringLiteralLike(node.initializer)
      ) {
        constants.set(node.name.text, node.initializer.text);
      }
      if (
        ts.isVariableDeclaration(node) &&
        ts.isIdentifier(node.name) &&
        node.name.text.endsWith("_CHANNELS") &&
        node.initializer
      ) {
        const table = unwrapConstAssertion(node.initializer);
        if (ts.isObjectLiteralExpression(table)) {
          for (const property of table.properties) {
            if (
              ts.isPropertyAssignment(property) &&
              (ts.isIdentifier(property.name) || ts.isStringLiteralLike(property.name)) &&
              ts.isStringLiteralLike(property.initializer)
            ) {
              constants.set(`${node.name.text}.${property.name.text}`, property.initializer.text);
            }
          }
        }
      }
      ts.forEachChild(node, visit);
    };
    visit(sourceFile);
  }
  for (const sourceFile of sourceFiles) {
    for (const statement of sourceFile.statements) {
      if (!ts.isImportDeclaration(statement) || !statement.importClause?.namedBindings) continue;
      if (!ts.isNamedImports(statement.importClause.namedBindings)) continue;
      for (const element of statement.importClause.namedBindings.elements) {
        if (!element.propertyName) continue;
        const exported = element.propertyName.text;
        const local = element.name.text;
        if (exported.endsWith("_CHANNEL") && constants.has(exported)) {
          constants.set(local, constants.get(exported)!);
        }
        if (exported.endsWith("_CHANNELS")) {
          const prefix = `${exported}.`;
          for (const [key, value] of [...constants.entries()]) {
            if (key.startsWith(prefix)) {
              constants.set(`${local}.${key.slice(prefix.length)}`, value);
            }
          }
        }
      }
    }
  }
  return constants;
}

interface DefinedIpcGroupInfo {
  readonly name: string;
  readonly channels: string[];
}

function collectDefinedIpcGroups(
  sourceFiles: readonly ts.SourceFile[],
): Map<string, DefinedIpcGroupInfo> {
  const groups = new Map<string, DefinedIpcGroupInfo>();
  for (const sourceFile of sourceFiles) {
    const visit = (node: ts.Node): void => {
      if (ts.isVariableDeclaration(node) && ts.isIdentifier(node.name) && node.initializer) {
        const init = unwrapConstAssertion(node.initializer);
        if (ts.isCallExpression(init) && calleeName(init.expression) === "defineIpcGroup") {
          const nameArg = init.arguments[0];
          const policyMap = init.arguments[1] ? unwrapConstAssertion(init.arguments[1]) : undefined;
          if (
            nameArg &&
            ts.isStringLiteralLike(nameArg) &&
            policyMap &&
            ts.isObjectLiteralExpression(policyMap)
          ) {
            const channels: string[] = [];
            for (const property of policyMap.properties) {
              if (
                ts.isPropertyAssignment(property) &&
                (ts.isStringLiteralLike(property.name) || ts.isIdentifier(property.name))
              ) {
                channels.push(property.name.text);
              }
            }
            groups.set(node.name.text, { name: nameArg.text, channels });
          }
        }
      }
      ts.forEachChild(node, visit);
    };
    visit(sourceFile);
  }
  for (const sourceFile of sourceFiles) {
    for (const statement of sourceFile.statements) {
      if (!ts.isImportDeclaration(statement) || !statement.importClause?.namedBindings) continue;
      if (!ts.isNamedImports(statement.importClause.namedBindings)) continue;
      for (const element of statement.importClause.namedBindings.elements) {
        if (!element.propertyName) continue;
        const exported = element.propertyName.text;
        const local = element.name.text;
        const existing = groups.get(exported);
        if (existing) groups.set(local, existing);
      }
    }
  }
  return groups;
}

function collectInventory(
  sourceFiles: readonly ts.SourceFile[],
  constantSources: readonly ts.SourceFile[] = [],
  precomputed?: {
    channelConstants?: ReadonlyMap<string, string>;
    definedGroups?: ReadonlyMap<string, DefinedIpcGroupInfo>;
  },
): IpcInventory {
  const inventory: IpcInventory = {
    handlers: new Set(),
    notifications: new Set(),
  };
  const allSources = precomputed ? undefined : [...sourceFiles, ...constantSources];
  const channelConstants = precomputed?.channelConstants ?? collectChannelConstants(allSources!);
  const definedGroups = precomputed?.definedGroups ?? collectDefinedIpcGroups(allSources!);

  for (const sourceFile of sourceFiles) {
    const visit = (node: ts.Node): void => {
      if (ts.isCallExpression(node)) {
        const name = calleeName(node.expression);
        if (name === "handle") {
          for (const channel of channelValues(node.arguments[0], channelConstants))
            inventory.handlers.add(channel);
        } else if (name === "bindTrustedIpcGroup") {
          const groupArg = node.arguments[0];
          if (groupArg && ts.isIdentifier(groupArg)) {
            const group = definedGroups.get(groupArg.text);
            if (group) {
              for (const channel of group.channels) inventory.handlers.add(channel);
            }
          }
        } else if (name === "send" || name === "broadcast") {
          const channel = literalValue(node.arguments[0], channelConstants);
          if (channel) inventory.notifications.add(channel);
        } else if (name === "sendGeneration" || name === "safeSend") {
          const channel = literalValue(node.arguments[1], channelConstants);
          if (channel) inventory.notifications.add(channel);
        }
      }
      ts.forEachChild(node, visit);
    };
    visit(sourceFile);
  }
  return inventory;
}

/** Channels the renderer IPC client invokes: `invoke("channel", ...)` call sites. */
function collectRendererInvokes(
  sourceFiles: readonly ts.SourceFile[],
  constantSources: readonly ts.SourceFile[] = [],
): Set<string> {
  const channelConstants = collectChannelConstants([...sourceFiles, ...constantSources]);
  const invokes = new Set<string>();
  for (const sourceFile of sourceFiles) {
    const visit = (node: ts.Node): void => {
      if (ts.isCallExpression(node) && calleeName(node.expression) === "invoke") {
        for (const channel of channelValues(node.arguments[0], channelConstants))
          invokes.add(channel);
      }
      ts.forEachChild(node, visit);
    };
    visit(sourceFile);
  }
  return invokes;
}

async function productionSourceFiles(directory: string): Promise<ts.SourceFile[]> {
  const sourceFiles: ts.SourceFile[] = [];
  const entries = await fs.readdir(directory, { withFileTypes: true });
  for (const entry of entries) {
    const target = path.join(directory, entry.name);
    if (entry.isDirectory()) {
      if (entry.name !== "fixtures" && entry.name !== "test-support")
        sourceFiles.push(...(await productionSourceFiles(target)));
      continue;
    }
    if (!entry.isFile() || !entry.name.endsWith(".ts") || entry.name.endsWith(".test.ts")) {
      continue;
    }
    const source = await fs.readFile(target, "utf-8");
    sourceFiles.push(
      ts.createSourceFile(target, source, ts.ScriptTarget.Latest, true, ts.ScriptKind.TS),
    );
  }
  return sourceFiles;
}

/** The Bot bubble client and the overlay's own renderer (when present): they invoke `bots:bubbles:*`. */
async function botBubbleRendererSources(): Promise<ts.SourceFile[]> {
  const files = [path.join(REPO_ROOT, "renderer/lib/bot-bubbles-api.ts")];
  const overlayRoot = path.join(REPO_ROOT, "renderer", "bot-bubbles");
  const entries = await fs.readdir(overlayRoot, { recursive: true }).catch(() => [] as string[]);
  for (const entry of entries) {
    if (/\.tsx?$/u.test(entry) && !/\.test\.tsx?$/u.test(entry))
      files.push(path.join(overlayRoot, entry));
  }
  return Promise.all(
    files.map(async (file) =>
      ts.createSourceFile(
        file,
        await fs.readFile(file, "utf8"),
        ts.ScriptTarget.Latest,
        true,
        file.endsWith(".tsx") ? ts.ScriptKind.TSX : ts.ScriptKind.TS,
      ),
    ),
  );
}

async function rendererProductionSourceFiles(directory: string): Promise<ts.SourceFile[]> {
  const sourceFiles: ts.SourceFile[] = [];
  const entries = await fs.readdir(directory, { withFileTypes: true });
  for (const entry of entries) {
    const target = path.join(directory, entry.name);
    if (entry.isDirectory()) {
      if (entry.name !== "fixtures" && entry.name !== "test-support") {
        sourceFiles.push(...(await rendererProductionSourceFiles(target)));
      }
      continue;
    }
    if (
      !entry.isFile() ||
      !/\.tsx?$/u.test(entry.name) ||
      entry.name.endsWith(".d.ts") ||
      /\.test\.tsx?$/u.test(entry.name)
    ) {
      continue;
    }
    const source = await fs.readFile(target, "utf8");
    sourceFiles.push(
      ts.createSourceFile(
        target,
        source,
        ts.ScriptTarget.Latest,
        true,
        target.endsWith(".tsx") ? ts.ScriptKind.TSX : ts.ScriptKind.TS,
      ),
    );
  }
  return sourceFiles;
}

interface DesktopIpcSources {
  ipc: ts.SourceFile;
  ipcVoice: ts.SourceFile;
  splitIpc: readonly ts.SourceFile[];
  botPeersApi: ts.SourceFile;
  preload: ts.SourceFile;
  preloadAttachments: ts.SourceFile;
}

interface DesktopIpcMethodCatalog {
  methods: Set<string>;
  topLevelFunctions: Set<string>;
  internalDeps: Map<string, Set<string>>;
}

function unwrapValueExpression(expression: ts.Expression): ts.Expression {
  if (
    ts.isParenthesizedExpression(expression) ||
    ts.isNonNullExpression(expression) ||
    ts.isAsExpression(expression) ||
    ts.isSatisfiesExpression(expression) ||
    ts.isTypeAssertionExpression(expression)
  ) {
    return unwrapValueExpression(expression.expression);
  }
  return expression;
}

function hasExportModifier(node: ts.Node): boolean {
  return (
    ts.canHaveModifiers(node) &&
    (ts.getModifiers(node)?.some((modifier) => modifier.kind === ts.SyntaxKind.ExportKeyword) ??
      false)
  );
}

function hasTypeNodeAncestor(node: ts.Node): boolean {
  for (let current: ts.Node | undefined = node.parent; current; current = current.parent) {
    if (ts.isTypeNode(current)) return true;
  }
  return false;
}

function extractReturnedObjectLiteral(
  fn: ts.FunctionDeclaration,
): ts.ObjectLiteralExpression | undefined {
  if (!fn.body) return undefined;
  for (const statement of fn.body.statements) {
    if (ts.isReturnStatement(statement) && statement.expression) {
      const unwrapped = unwrapValueExpression(statement.expression);
      if (ts.isObjectLiteralExpression(unwrapped)) return unwrapped;
    }
  }
  return undefined;
}

function collectLocalFunctionNames(sourceFile: ts.SourceFile): Set<string> {
  const names = new Set<string>();
  for (const statement of sourceFile.statements) {
    if (ts.isFunctionDeclaration(statement) && statement.name) {
      names.add(statement.name.text);
    } else if (ts.isVariableStatement(statement)) {
      for (const declaration of statement.declarationList.declarations) {
        if (!ts.isIdentifier(declaration.name) || !declaration.initializer) continue;
        const init = unwrapValueExpression(declaration.initializer);
        if (ts.isArrowFunction(init) || ts.isFunctionExpression(init)) {
          names.add(declaration.name.text);
        }
      }
    }
  }
  return names;
}

function collectDesktopIpcMethods(sources: DesktopIpcSources): DesktopIpcMethodCatalog {
  const methods = new Set<string>();
  const topLevelFunctions = new Set<string>();
  const methodBodies = new Map<string, ts.Node>();
  const factories = new Map<
    string,
    { object: ts.ObjectLiteralExpression; localFns: Set<string> }
  >();

  for (const factorySource of [sources.botPeersApi, sources.preloadAttachments]) {
    const localFns = collectLocalFunctionNames(factorySource);
    for (const statement of factorySource.statements) {
      if (ts.isFunctionDeclaration(statement) && statement.name && hasExportModifier(statement)) {
        const returned = extractReturnedObjectLiteral(statement);
        if (returned) factories.set(statement.name.text, { object: returned, localFns });
      }
    }
  }

  const collectObjectMethods = (
    prefix: string,
    objectLiteral: ts.ObjectLiteralExpression,
    localFns: ReadonlySet<string>,
  ): void => {
    for (const property of objectLiteral.properties) {
      if (ts.isSpreadAssignment(property)) {
        const expr = unwrapValueExpression(property.expression);
        if (ts.isCallExpression(expr) && ts.isIdentifier(expr.expression)) {
          const factory = factories.get(expr.expression.text);
          if (factory) collectObjectMethods(prefix, factory.object, factory.localFns);
        }
        continue;
      }
      if (
        ts.isMethodDeclaration(property) &&
        (ts.isIdentifier(property.name) || ts.isStringLiteralLike(property.name))
      ) {
        const key = `${prefix}.${property.name.text}`;
        methods.add(key);
        methodBodies.set(key, property);
        continue;
      }
      if (
        !ts.isPropertyAssignment(property) ||
        (!ts.isIdentifier(property.name) && !ts.isStringLiteralLike(property.name))
      ) {
        continue;
      }
      const key = `${prefix}.${property.name.text}`;
      const init = unwrapValueExpression(property.initializer);
      if (ts.isObjectLiteralExpression(init)) {
        collectObjectMethods(key, init, localFns);
      } else if (ts.isArrowFunction(init) || ts.isFunctionExpression(init)) {
        methods.add(key);
        methodBodies.set(key, init);
      } else if (ts.isIdentifier(init) && localFns.has(init.text)) {
        methods.add(key);
        methodBodies.set(key, init);
      } else if (ts.isCallExpression(init) && ts.isIdentifier(init.expression)) {
        const factory = factories.get(init.expression.text);
        if (factory) collectObjectMethods(key, factory.object, factory.localFns);
      }
    }
  };

  for (const clientSource of [sources.ipc, sources.ipcVoice, ...sources.splitIpc]) {
    const localFns = collectLocalFunctionNames(clientSource);
    for (const statement of clientSource.statements) {
      if (ts.isFunctionDeclaration(statement) && statement.name && hasExportModifier(statement)) {
        methods.add(statement.name.text);
        topLevelFunctions.add(statement.name.text);
        methodBodies.set(statement.name.text, statement);
        continue;
      }
      if (!ts.isVariableStatement(statement) || !hasExportModifier(statement)) continue;
      for (const declaration of statement.declarationList.declarations) {
        if (!ts.isIdentifier(declaration.name) || !declaration.initializer) continue;
        const init = unwrapValueExpression(declaration.initializer);
        if (ts.isObjectLiteralExpression(init)) {
          collectObjectMethods(declaration.name.text, init, localFns);
        }
      }
    }
  }

  const preloadLocalFns = collectLocalFunctionNames(sources.preload);
  for (const statement of sources.preload.statements) {
    if (!ts.isVariableStatement(statement)) continue;
    for (const declaration of statement.declarationList.declarations) {
      if (
        !ts.isIdentifier(declaration.name) ||
        declaration.name.text !== "aidenAPI" ||
        !declaration.initializer
      ) {
        continue;
      }
      const init = unwrapValueExpression(declaration.initializer);
      if (ts.isObjectLiteralExpression(init)) {
        collectObjectMethods("aidenAPI", init, preloadLocalFns);
      }
    }
  }

  const internalDeps = new Map<string, Set<string>>();
  for (const [key, body] of methodBodies) {
    const deps = new Set<string>();
    const visit = (node: ts.Node): void => {
      if (ts.isTypeNode(node)) return;
      if (ts.isPropertyAccessExpression(node)) {
        const parts: string[] = [];
        let cursor: ts.Expression = node;
        while (ts.isPropertyAccessExpression(cursor)) {
          parts.unshift(cursor.name.text);
          cursor = unwrapValueExpression(cursor.expression);
        }
        if (ts.isIdentifier(cursor)) {
          parts.unshift(cursor.text);
          const normalized =
            (parts[0] === "window" || parts[0] === "globalThis") && parts[1] === "aidenAPI"
              ? parts.slice(1)
              : parts;
          const candidate = normalized.join(".");
          if (candidate !== key && methods.has(candidate)) deps.add(candidate);
        }
      } else if (ts.isIdentifier(node) && topLevelFunctions.has(node.text) && node.text !== key) {
        deps.add(node.text);
      }
      ts.forEachChild(node, visit);
    };
    visit(body);
    if (deps.size > 0) internalDeps.set(key, deps);
  }

  return { methods, topLevelFunctions, internalDeps };
}

function isValueReferenceIdentifier(node: ts.Identifier): boolean {
  const parent = node.parent;
  if (!parent || hasTypeNodeAncestor(node)) return false;
  if (ts.isPropertyAccessExpression(parent) && parent.name === node) return false;
  if (ts.isPropertyAssignment(parent) && parent.name === node) return false;
  if (
    (ts.isVariableDeclaration(parent) ||
      ts.isParameter(parent) ||
      ts.isFunctionDeclaration(parent) ||
      ts.isMethodDeclaration(parent) ||
      ts.isClassDeclaration(parent)) &&
    parent.name === node
  ) {
    return false;
  }
  if (ts.isBindingElement(parent) && (parent.name === node || parent.propertyName === node)) {
    return false;
  }
  if (
    ts.isImportSpecifier(parent) ||
    ts.isImportClause(parent) ||
    ts.isNamespaceImport(parent) ||
    ts.isExportSpecifier(parent) ||
    ts.isJsxAttribute(parent)
  ) {
    return false;
  }
  return true;
}

function collectReachableDesktopIpcMethods(
  catalog: DesktopIpcMethodCatalog,
  callerFiles: readonly ts.SourceFile[],
): Set<string> {
  const { methods: definedMethods, topLevelFunctions, internalDeps } = catalog;
  const namespacePrefixes = new Set<string>();
  for (const method of definedMethods) {
    const parts = method.split(".");
    for (let i = 1; i < parts.length; i += 1) {
      namespacePrefixes.add(parts.slice(0, i).join("."));
    }
  }

  interface CallableTarget {
    file: ts.SourceFile;
    scopeNode: ts.Node;
    params: readonly ts.ParameterDeclaration[];
  }

  interface ScopeBindings {
    parent: ScopeBindings | undefined;
    /**
     * Local/parameter declarations in this lexical scope.
     * `null` marks a non-IPC local binding that shadows outer scopes and top-level IPC names.
     */
    values: Map<string, string[] | null>;
    /** Property chains on variables declared in this scope, keyed by root identifier then dot-path. */
    memberChains: Map<string, Map<string, string[]>>;
    /** Return shapes of functions/arrows declared in this scope. */
    returnShapes: Map<string, Map<string, string[]>>;
    /** Functions, classes, and arrow/function variables declared in this scope. */
    callables: Map<string, CallableTarget>;
  }

  const fileMap = new Map<string, ts.SourceFile>();
  for (const sf of callerFiles) fileMap.set(sf.fileName, sf);

  const ipcModulePaths = new Set([
    PRELOAD_PATH,
    PRELOAD_ATTACHMENTS_PATH,
    RENDERER_IPC_PATH,
    RENDERER_IPC_VOICE_PATH,
    ...RENDERER_SPLIT_IPC_PATHS,
    RENDERER_BOT_PEERS_API_PATH,
  ]);

  const resolveRelativeCandidates = (fromFile: string, specifier: string): string[] => {
    if (!specifier.startsWith(".")) return [];
    const stripped = specifier.replace(/\.(?:js|jsx|ts|tsx)$/u, "");
    const base = path.resolve(path.dirname(fromFile), stripped);
    return [`${base}.ts`, `${base}.tsx`, path.join(base, "index.ts"), path.join(base, "index.tsx")];
  };

  const resolveModulePath = (fromFile: string, specifier: string): ts.SourceFile | undefined => {
    for (const candidate of resolveRelativeCandidates(fromFile, specifier)) {
      const match = fileMap.get(candidate);
      if (match) return match;
    }
    return undefined;
  };

  const resolvesToIpcModule = (fromFile: string, specifier: string): boolean =>
    resolveRelativeCandidates(fromFile, specifier).some((candidate) =>
      ipcModulePaths.has(candidate),
    );

  const scopesByNode = new Map<ts.Node, ScopeBindings>();
  const getOrCreateScope = (node: ts.Node, parent?: ScopeBindings): ScopeBindings => {
    let existing = scopesByNode.get(node);
    if (!existing) {
      existing = {
        parent,
        values: new Map(),
        memberChains: new Map(),
        returnShapes: new Map(),
        callables: new Map(),
      };
      scopesByNode.set(node, existing);
    } else if (parent && parent !== existing && !existing.parent) {
      existing.parent = parent;
    }
    return existing;
  };

  const isLexicalScopeNode = (node: ts.Node): boolean =>
    ts.isSourceFile(node) ||
    ts.isFunctionLike(node) ||
    ts.isClassLike(node) ||
    ts.isBlock(node) ||
    ts.isModuleBlock(node) ||
    ts.isCaseBlock(node) ||
    ts.isForStatement(node) ||
    ts.isForInStatement(node) ||
    ts.isForOfStatement(node) ||
    ts.isCatchClause(node);

  const ensureDeclared = (scope: ScopeBindings, name: string): void => {
    if (!scope.values.has(name)) scope.values.set(name, null);
  };

  const setBinding = (scope: ScopeBindings, name: string, chain: string[]): void => {
    scope.values.set(name, chain);
  };

  const setMemberBinding = (
    scope: ScopeBindings,
    rootName: string,
    memberPath: string,
    chain: string[],
  ): void => {
    ensureDeclared(scope, rootName);
    let members = scope.memberChains.get(rootName);
    if (!members) {
      members = new Map();
      scope.memberChains.set(rootName, members);
    }
    members.set(memberPath, chain);
  };

  const collectBindingNames = (binding: ts.BindingName, out: string[] = []): string[] => {
    if (ts.isIdentifier(binding)) {
      out.push(binding.text);
    } else if (ts.isObjectBindingPattern(binding)) {
      for (const element of binding.elements) {
        collectBindingNames(element.name, out);
      }
    } else if (ts.isArrayBindingPattern(binding)) {
      for (const element of binding.elements) {
        if (ts.isBindingElement(element)) collectBindingNames(element.name, out);
      }
    }
    return out;
  };

  const declarationScopeForVar = (
    decl: ts.VariableDeclaration,
    currentScope: ScopeBindings,
  ): ScopeBindings => {
    const list = decl.parent;
    if (
      ts.isCatchClause(list) ||
      (ts.isVariableDeclarationList(list) &&
        (list.flags & (ts.NodeFlags.Let | ts.NodeFlags.Const)) !== 0)
    ) {
      return currentScope;
    }
    let ancestor: ts.Node | undefined = decl.parent;
    while (ancestor && !ts.isFunctionLike(ancestor) && !ts.isSourceFile(ancestor)) {
      ancestor = ancestor.parent;
    }
    return (ancestor && scopesByNode.get(ancestor)) ?? currentScope;
  };

  const lookupOwner = (scope: ScopeBindings, name: string): ScopeBindings | undefined => {
    let cursor: ScopeBindings | undefined = scope;
    while (cursor) {
      if (cursor.values.has(name)) return cursor;
      cursor = cursor.parent;
    }
    return undefined;
  };

  const lookupReturnShape = (
    scope: ScopeBindings,
    fnName: string,
  ): Map<string, string[]> | undefined => {
    const owner = lookupOwner(scope, fnName);
    return owner?.returnShapes.get(fnName);
  };

  const lookupCallable = (scope: ScopeBindings, name: string): CallableTarget | undefined => {
    const owner = lookupOwner(scope, name);
    return owner?.callables.get(name);
  };

  const exportedCallables = new Map<string, Map<string, CallableTarget>>();
  const importedCallables = new Map<
    ts.SourceFile,
    Map<string, { targetFile: ts.SourceFile; exportName: string }>
  >();

  for (const sf of callerFiles) {
    const fileScope = getOrCreateScope(sf, undefined);
    const exports = new Map<string, CallableTarget>();
    const imports = new Map<string, { targetFile: ts.SourceFile; exportName: string }>();

    for (const statement of sf.statements) {
      if (ts.isImportDeclaration(statement) && ts.isStringLiteral(statement.moduleSpecifier)) {
        const spec = statement.moduleSpecifier.text;
        const clause = statement.importClause;
        if (!clause || clause.isTypeOnly) continue;
        const isIpcImport = resolvesToIpcModule(sf.fileName, spec);
        if (clause.name) {
          ensureDeclared(fileScope, clause.name.text);
        }
        const namedBindings = clause.namedBindings;
        if (namedBindings && ts.isNamespaceImport(namedBindings)) {
          ensureDeclared(fileScope, namedBindings.name.text);
        } else if (namedBindings && ts.isNamedImports(namedBindings)) {
          const targetFile = isIpcImport ? undefined : resolveModulePath(sf.fileName, spec);
          for (const element of namedBindings.elements) {
            if (element.isTypeOnly) continue;
            const exportName = element.propertyName ? element.propertyName.text : element.name.text;
            if (
              isIpcImport &&
              (namespacePrefixes.has(exportName) || definedMethods.has(exportName))
            ) {
              setBinding(fileScope, element.name.text, [exportName]);
            } else {
              ensureDeclared(fileScope, element.name.text);
              if (targetFile) imports.set(element.name.text, { targetFile, exportName });
            }
          }
        }
        continue;
      }
      if (ts.isFunctionDeclaration(statement) && statement.name) {
        const target: CallableTarget = {
          file: sf,
          scopeNode: statement,
          params: statement.parameters,
        };
        ensureDeclared(fileScope, statement.name.text);
        fileScope.callables.set(statement.name.text, target);
        if (hasExportModifier(statement)) exports.set(statement.name.text, target);
      } else if (ts.isClassDeclaration(statement) && statement.name) {
        ensureDeclared(fileScope, statement.name.text);
        const ctor = statement.members.find(ts.isConstructorDeclaration);
        if (ctor) {
          const target: CallableTarget = { file: sf, scopeNode: ctor, params: ctor.parameters };
          fileScope.callables.set(statement.name.text, target);
          if (hasExportModifier(statement)) exports.set(statement.name.text, target);
        }
      } else if (ts.isVariableStatement(statement)) {
        const exported = hasExportModifier(statement);
        for (const declaration of statement.declarationList.declarations) {
          for (const id of collectBindingNames(declaration.name)) ensureDeclared(fileScope, id);
          if (!ts.isIdentifier(declaration.name) || !declaration.initializer) continue;
          const init = unwrapValueExpression(declaration.initializer);
          if (ts.isArrowFunction(init) || ts.isFunctionExpression(init)) {
            const target: CallableTarget = { file: sf, scopeNode: init, params: init.parameters };
            fileScope.callables.set(declaration.name.text, target);
            if (exported) exports.set(declaration.name.text, target);
          }
        }
      }
    }

    exportedCallables.set(sf.fileName, exports);
    importedCallables.set(sf, imports);
  }

  const normalizeWindowAidenApi = (parts: string[]): string[] =>
    (parts[0] === "window" || parts[0] === "globalThis") && parts[1] === "aidenAPI"
      ? parts.slice(1)
      : parts;

  const extractRootedPath = (
    node: ts.Node,
  ): { rootName: string; segments: string[] } | undefined => {
    const segments: string[] = [];
    let cursor: ts.Node = ts.isExpression(node) ? unwrapValueExpression(node) : node;
    while (ts.isPropertyAccessExpression(cursor)) {
      segments.unshift(cursor.name.text);
      cursor = unwrapValueExpression(cursor.expression);
    }
    if (ts.isIdentifier(cursor)) {
      return { rootName: cursor.text, segments };
    }
    if (cursor.kind === ts.SyntaxKind.ThisKeyword) {
      return { rootName: "this", segments };
    }
    return undefined;
  };

  const resolveChain = (node: ts.Node, scope: ScopeBindings): string[] | undefined => {
    const current = ts.isExpression(node) ? unwrapValueExpression(node) : node;
    const rooted = extractRootedPath(current);
    if (rooted) {
      const { rootName, segments } = rooted;
      const owner = lookupOwner(scope, rootName);
      if (owner) {
        const members = owner.memberChains.get(rootName);
        if (members && segments.length > 0) {
          for (let i = segments.length; i >= 1; i -= 1) {
            const prefix = segments.slice(0, i).join(".");
            const hit = members.get(prefix);
            if (hit) return normalizeWindowAidenApi([...hit, ...segments.slice(i)]);
          }
        }
        const bound = owner.values.get(rootName);
        if (!bound) return undefined;
        return normalizeWindowAidenApi([...bound, ...segments]);
      }
      return normalizeWindowAidenApi([rootName, ...segments]);
    }
    if (
      ts.isCallExpression(current) &&
      current.arguments.length === 0 &&
      ts.isIdentifier(current.expression)
    ) {
      const direct = lookupReturnShape(scope, current.expression.text)?.get("");
      if (direct) return direct;
    }
    if (ts.isPropertyAccessExpression(current)) {
      const baseExpr = unwrapValueExpression(current.expression);
      if (
        ts.isCallExpression(baseExpr) &&
        baseExpr.arguments.length === 0 &&
        ts.isIdentifier(baseExpr.expression)
      ) {
        const propHit = lookupReturnShape(scope, baseExpr.expression.text)?.get(current.name.text);
        if (propHit) return propHit;
      }
      const left = resolveChain(current.expression, scope);
      if (!left) return undefined;
      return normalizeWindowAidenApi([...left, current.name.text]);
    }
    return undefined;
  };

  const candidateExpressions = (expr: ts.Expression): ts.Expression[] => {
    const unwrapped = unwrapValueExpression(expr);
    if (
      ts.isBinaryExpression(unwrapped) &&
      (unwrapped.operatorToken.kind === ts.SyntaxKind.QuestionQuestionToken ||
        unwrapped.operatorToken.kind === ts.SyntaxKind.BarBarToken)
    ) {
      return [...candidateExpressions(unwrapped.left), ...candidateExpressions(unwrapped.right)];
    }
    return [unwrapped];
  };

  const resolveKnownChain = (expr: ts.Expression, scope: ScopeBindings): string[] | undefined => {
    for (const candidate of candidateExpressions(expr)) {
      const chain = resolveChain(candidate, scope);
      if (!chain) continue;
      const key = chain.join(".");
      if (namespacePrefixes.has(key) || definedMethods.has(key)) return chain;
    }
    return undefined;
  };

  const resolveCallShape = (
    expr: ts.Expression,
    scope: ScopeBindings,
  ): Map<string, string[]> | undefined => {
    for (const candidate of candidateExpressions(expr)) {
      if (ts.isObjectLiteralExpression(candidate)) {
        const shape = new Map<string, string[]>();
        for (const prop of candidate.properties) {
          if (
            ts.isPropertyAssignment(prop) &&
            (ts.isIdentifier(prop.name) || ts.isStringLiteralLike(prop.name))
          ) {
            const propChain = resolveKnownChain(prop.initializer, scope);
            if (propChain) shape.set(prop.name.text, propChain);
          } else if (ts.isShorthandPropertyAssignment(prop)) {
            const propChain = resolveKnownChain(prop.name, scope);
            if (propChain) shape.set(prop.name.text, propChain);
          } else if (ts.isSpreadAssignment(prop)) {
            const spreadExpr = unwrapValueExpression(prop.expression);
            if (ts.isIdentifier(spreadExpr)) {
              const owner = lookupOwner(scope, spreadExpr.text);
              const members = owner?.memberChains.get(spreadExpr.text);
              if (members) {
                for (const [memberKey, chain] of members) {
                  shape.set(memberKey, chain);
                }
              }
            }
          }
        }
        if (shape.size > 0) return shape;
      }
      if (!ts.isCallExpression(candidate)) continue;
      if (ts.isIdentifier(candidate.expression)) {
        const direct = lookupReturnShape(scope, candidate.expression.text);
        if (direct) return direct;
      }
      const firstArg = candidate.arguments[0];
      if (firstArg && ts.isArrowFunction(firstArg) && !ts.isBlock(firstArg.body)) {
        const arrowScope = getOrCreateScope(firstArg, scope);
        for (const param of firstArg.parameters) {
          for (const id of collectBindingNames(param.name)) ensureDeclared(arrowScope, id);
        }
        const nested = resolveCallShape(firstArg.body, arrowScope);
        if (nested) return nested;
      }
    }
    return undefined;
  };

  const bindParameter = (
    param: ts.ParameterDeclaration,
    chain: string[],
    targetScope: ScopeBindings,
  ): void => {
    if (ts.isIdentifier(param.name)) {
      setBinding(targetScope, param.name.text, chain);
    } else if (ts.isObjectBindingPattern(param.name)) {
      for (const element of param.name.elements) {
        if (!ts.isIdentifier(element.name)) continue;
        const prop =
          element.propertyName && ts.isIdentifier(element.propertyName)
            ? element.propertyName.text
            : element.name.text;
        const member = [...chain, prop];
        const key = member.join(".");
        if (namespacePrefixes.has(key) || definedMethods.has(key)) {
          setBinding(targetScope, element.name.text, member);
        }
      }
    }
  };

  const resolveCallable = (
    sf: ts.SourceFile,
    scope: ScopeBindings,
    expr: ts.Expression,
  ): CallableTarget | undefined => {
    const unwrapped = unwrapValueExpression(expr);
    if (!ts.isIdentifier(unwrapped)) return undefined;
    const local = lookupCallable(scope, unwrapped.text);
    if (local) return local;
    // If shadowed by a local non-callable variable/parameter, do not fall back to file imports.
    const owner = lookupOwner(scope, unwrapped.text);
    const fileScope = getOrCreateScope(sf);
    if (owner && owner !== fileScope) return undefined;
    const imported = importedCallables.get(sf)?.get(unwrapped.text);
    if (!imported) return undefined;
    return exportedCallables.get(imported.targetFile.fileName)?.get(imported.exportName);
  };

  const predeclareScopes = (sf: ts.SourceFile): void => {
    const visit = (node: ts.Node, parentScope: ScopeBindings | undefined): void => {
      if (ts.isTypeNode(node)) return;
      const scope = isLexicalScopeNode(node) ? getOrCreateScope(node, parentScope) : parentScope!;

      if (ts.isClassLike(node)) {
        ensureDeclared(scope, "this");
        if (ts.isClassExpression(node) && node.name) {
          ensureDeclared(scope, node.name.text);
        } else if (ts.isClassDeclaration(node) && node.name && parentScope) {
          ensureDeclared(parentScope, node.name.text);
          const ctor = node.members.find(ts.isConstructorDeclaration);
          if (ctor) {
            parentScope.callables.set(node.name.text, {
              file: sf,
              scopeNode: ctor,
              params: ctor.parameters,
            });
          }
        }
      } else if (ts.isFunctionLike(node)) {
        if (ts.isFunctionExpression(node) && node.name) {
          ensureDeclared(scope, node.name.text);
        } else if (ts.isFunctionDeclaration(node) && node.name && parentScope) {
          ensureDeclared(parentScope, node.name.text);
          parentScope.callables.set(node.name.text, {
            file: sf,
            scopeNode: node,
            params: node.parameters,
          });
        }
        for (const param of node.parameters) {
          for (const id of collectBindingNames(param.name)) ensureDeclared(scope, id);
        }
      } else if (ts.isCatchClause(node) && node.variableDeclaration) {
        for (const id of collectBindingNames(node.variableDeclaration.name))
          ensureDeclared(scope, id);
      } else if (ts.isVariableDeclaration(node)) {
        const declScope = declarationScopeForVar(node, scope);
        for (const id of collectBindingNames(node.name)) ensureDeclared(declScope, id);
        if (node.initializer && ts.isIdentifier(node.name)) {
          const init = unwrapValueExpression(node.initializer);
          if (ts.isArrowFunction(init) || ts.isFunctionExpression(init)) {
            declScope.callables.set(node.name.text, {
              file: sf,
              scopeNode: init,
              params: init.parameters,
            });
          }
        }
      } else if (ts.isEnumDeclaration(node)) {
        ensureDeclared(scope, node.name.text);
      } else if (ts.isModuleDeclaration(node) && ts.isIdentifier(node.name)) {
        ensureDeclared(scope, node.name.text);
      }

      ts.forEachChild(node, (child) => visit(child, scope));
    };
    visit(sf, undefined);
  };

  for (const sf of callerFiles) predeclareScopes(sf);

  for (let pass = 0; pass < 3; pass += 1) {
    for (const sf of callerFiles) {
      const recordFunctionReturns = (
        ownerScope: ScopeBindings,
        name: string,
        fnNode: ts.FunctionLikeDeclarationBase,
      ): void => {
        const body = fnNode.body;
        if (!body) return;
        ensureDeclared(ownerScope, name);
        const fnScope = getOrCreateScope(fnNode, ownerScope);
        const evalScope = ts.isBlock(body) ? getOrCreateScope(body, fnScope) : fnScope;
        const returnedExprs: ts.Expression[] = [];
        if (!ts.isBlock(body)) {
          returnedExprs.push(body);
        } else {
          for (const stmt of body.statements) {
            if (ts.isReturnStatement(stmt) && stmt.expression) returnedExprs.push(stmt.expression);
          }
        }
        for (const ret of returnedExprs) {
          const direct = resolveKnownChain(ret, evalScope);
          if (direct) {
            const shape = ownerScope.returnShapes.get(name) ?? new Map<string, string[]>();
            shape.set("", direct);
            ownerScope.returnShapes.set(name, shape);
          }
          const resolvedShape = resolveCallShape(ret, evalScope);
          if (resolvedShape) {
            const shape = ownerScope.returnShapes.get(name) ?? new Map<string, string[]>();
            for (const [propKey, propChain] of resolvedShape) {
              shape.set(propKey, propChain);
            }
            ownerScope.returnShapes.set(name, shape);
          }
        }
      };

      const visit = (node: ts.Node, parentScope: ScopeBindings | undefined): void => {
        if (ts.isTypeNode(node)) return;
        const scope = isLexicalScopeNode(node) ? getOrCreateScope(node, parentScope) : parentScope!;

        if (ts.isVariableDeclaration(node) && node.initializer) {
          const declScope = declarationScopeForVar(node, scope);
          if (ts.isIdentifier(node.name)) {
            const known = resolveKnownChain(node.initializer, scope);
            if (known) setBinding(declScope, node.name.text, known);
            const shape = resolveCallShape(node.initializer, scope);
            if (shape) {
              for (const [prop, chain] of shape) {
                if (prop) {
                  setMemberBinding(declScope, node.name.text, prop, chain);
                } else {
                  setBinding(declScope, node.name.text, chain);
                }
              }
            }
          } else if (ts.isArrayBindingPattern(node.name)) {
            const first = node.name.elements[0];
            if (first && ts.isBindingElement(first) && ts.isIdentifier(first.name)) {
              const shape = resolveCallShape(node.initializer, scope);
              if (shape) {
                for (const [prop, chain] of shape) {
                  if (prop) {
                    setMemberBinding(declScope, first.name.text, prop, chain);
                  } else {
                    setBinding(declScope, first.name.text, chain);
                  }
                }
              }
            }
          } else if (ts.isObjectBindingPattern(node.name)) {
            const known = resolveKnownChain(node.initializer, scope);
            const shape = resolveCallShape(node.initializer, scope);
            const initExpr = unwrapValueExpression(node.initializer);
            const initMembers = ts.isIdentifier(initExpr)
              ? lookupOwner(scope, initExpr.text)?.memberChains.get(initExpr.text)
              : undefined;
            for (const element of node.name.elements) {
              if (!ts.isIdentifier(element.name)) continue;
              const prop =
                element.propertyName && ts.isIdentifier(element.propertyName)
                  ? element.propertyName.text
                  : element.name.text;
              if (known) {
                const member = [...known, prop];
                const key = member.join(".");
                if (namespacePrefixes.has(key) || definedMethods.has(key)) {
                  setBinding(declScope, element.name.text, member);
                  continue;
                }
              }
              const memberHit = shape?.get(prop) ?? initMembers?.get(prop);
              if (memberHit) {
                setBinding(declScope, element.name.text, memberHit);
              }
            }
          }
        } else if (
          (ts.isParameter(node) || ts.isBindingElement(node)) &&
          ts.isIdentifier(node.name) &&
          node.initializer
        ) {
          const known = resolveKnownChain(node.initializer, scope);
          if (known) setBinding(scope, node.name.text, known);
        } else if (
          ts.isBinaryExpression(node) &&
          node.operatorToken.kind === ts.SyntaxKind.EqualsToken
        ) {
          const lhsRooted = extractRootedPath(node.left);
          const rhs = resolveKnownChain(node.right, scope);
          if (lhsRooted && rhs) {
            const owner = lookupOwner(scope, lhsRooted.rootName) ?? scope;
            if (lhsRooted.segments.length === 0) {
              setBinding(owner, lhsRooted.rootName, rhs);
            } else {
              setMemberBinding(owner, lhsRooted.rootName, lhsRooted.segments.join("."), rhs);
            }
          }
        } else if (ts.isCallExpression(node) || ts.isNewExpression(node)) {
          const target = resolveCallable(sf, scope, node.expression);
          if (target && node.arguments) {
            const targetScope = getOrCreateScope(target.scopeNode);
            node.arguments.forEach((arg, index) => {
              const param = target.params[index];
              if (!param) return;
              const known = resolveKnownChain(arg, scope);
              if (known) bindParameter(param, known, targetScope);
              const argShape = resolveCallShape(arg, scope);
              const unwrappedArg = unwrapValueExpression(arg);
              const argMembers = ts.isIdentifier(unwrappedArg)
                ? lookupOwner(scope, unwrappedArg.text)?.memberChains.get(unwrappedArg.text)
                : undefined;
              const combinedMembers = new Map<string, string[]>();
              if (argMembers) {
                for (const [k, v] of argMembers) combinedMembers.set(k, v);
              }
              if (argShape) {
                for (const [k, v] of argShape) {
                  if (k) combinedMembers.set(k, v);
                }
              }
              if (combinedMembers.size > 0) {
                if (ts.isIdentifier(param.name)) {
                  for (const [memberKey, chain] of combinedMembers) {
                    setMemberBinding(targetScope, param.name.text, memberKey, chain);
                  }
                } else if (ts.isObjectBindingPattern(param.name)) {
                  for (const el of param.name.elements) {
                    if (!ts.isIdentifier(el.name)) continue;
                    const propKey =
                      el.propertyName && ts.isIdentifier(el.propertyName)
                        ? el.propertyName.text
                        : el.name.text;
                    const hit = combinedMembers.get(propKey);
                    if (hit) setBinding(targetScope, el.name.text, hit);
                  }
                }
              }
            });
          }
        } else if (ts.isJsxOpeningElement(node) || ts.isJsxSelfClosingElement(node)) {
          if (ts.isIdentifier(node.tagName)) {
            const target = resolveCallable(sf, scope, node.tagName);
            const firstParam = target?.params[0];
            if (target && firstParam) {
              const targetScope = getOrCreateScope(target.scopeNode);
              for (const prop of node.attributes.properties) {
                if (
                  !ts.isJsxAttribute(prop) ||
                  !ts.isIdentifier(prop.name) ||
                  !prop.initializer ||
                  !ts.isJsxExpression(prop.initializer) ||
                  !prop.initializer.expression
                ) {
                  continue;
                }
                const known = resolveKnownChain(prop.initializer.expression, scope);
                if (!known) continue;
                const attrName = prop.name.text;
                if (ts.isIdentifier(firstParam.name)) {
                  setMemberBinding(targetScope, firstParam.name.text, attrName, known);
                } else if (ts.isObjectBindingPattern(firstParam.name)) {
                  for (const el of firstParam.name.elements) {
                    if (!ts.isIdentifier(el.name)) continue;
                    const propKey =
                      el.propertyName && ts.isIdentifier(el.propertyName)
                        ? el.propertyName.text
                        : el.name.text;
                    if (propKey === attrName) setBinding(targetScope, el.name.text, known);
                  }
                }
              }
            }
          }
        }

        ts.forEachChild(node, (child) => visit(child, scope));

        if (ts.isFunctionDeclaration(node) && node.name && parentScope) {
          recordFunctionReturns(parentScope, node.name.text, node);
        } else if (
          ts.isVariableDeclaration(node) &&
          ts.isIdentifier(node.name) &&
          node.initializer
        ) {
          const init = unwrapValueExpression(node.initializer);
          if (ts.isArrowFunction(init) || ts.isFunctionExpression(init)) {
            const declScope = declarationScopeForVar(node, scope);
            recordFunctionReturns(declScope, node.name.text, init);
          }
        }
      };

      visit(sf, undefined);
    }
  }

  const reachable = new Set<string>();
  for (const sf of callerFiles) {
    const visit = (node: ts.Node, parentScope: ScopeBindings | undefined): void => {
      if (ts.isTypeNode(node)) return;
      const scope = isLexicalScopeNode(node) ? getOrCreateScope(node, parentScope) : parentScope!;
      if (ts.isPropertyAccessExpression(node) && !hasTypeNodeAncestor(node)) {
        const chain = resolveChain(node, scope);
        if (chain) {
          const candidate = chain.join(".");
          if (definedMethods.has(candidate)) reachable.add(candidate);
        }
      } else if (ts.isIdentifier(node) && isValueReferenceIdentifier(node)) {
        const owner = lookupOwner(scope, node.text);
        if (owner) {
          const bound = owner.values.get(node.text);
          if (bound) {
            const candidate = bound.join(".");
            if (definedMethods.has(candidate)) reachable.add(candidate);
          }
        } else if (topLevelFunctions.has(node.text)) {
          reachable.add(node.text);
        }
      }
      ts.forEachChild(node, (child) => visit(child, scope));
    };
    visit(sf, undefined);
  }

  const queue = [...reachable];
  while (queue.length > 0) {
    const current = queue.pop()!;
    const deps = internalDeps.get(current);
    if (!deps) continue;
    for (const dep of deps) {
      if (!reachable.has(dep)) {
        reachable.add(dep);
        queue.push(dep);
      }
    }
  }

  return reachable;
}

interface DesktopIpcReachabilityReport {
  defined: Set<string>;
  reachable: Set<string>;
  uncalled: string[];
  staleAllowlist: string[];
  emptyReasonAllowlist: string[];
  redundantAllowlist: string[];
}

function evaluateDesktopIpcReachability(
  sources: DesktopIpcSources,
  callerFiles: readonly ts.SourceFile[],
  allowlist: Readonly<Record<string, string>>,
): DesktopIpcReachabilityReport {
  const catalog = collectDesktopIpcMethods(sources);
  const reachable = collectReachableDesktopIpcMethods(catalog, callerFiles);
  const allowlistEntries = Object.entries(allowlist);
  const staleAllowlist = sorted(
    allowlistEntries.filter(([method]) => !catalog.methods.has(method)).map(([method]) => method),
  );
  const emptyReasonAllowlist = sorted(
    allowlistEntries.filter(([, reason]) => reason.trim().length === 0).map(([method]) => method),
  );
  const redundantAllowlist = sorted(
    allowlistEntries.filter(([method]) => reachable.has(method)).map(([method]) => method),
  );
  const uncalled = sorted(
    [...catalog.methods].filter((method) => !reachable.has(method) && !(method in allowlist)),
  );
  return {
    defined: catalog.methods,
    reachable,
    uncalled,
    staleAllowlist,
    emptyReasonAllowlist,
    redundantAllowlist,
  };
}

function sorted(values: Iterable<string>): string[] {
  return [...values].sort();
}

const DESKTOP_IPC_DEFINITION_PATHS = new Set([
  PRELOAD_PATH,
  PRELOAD_ATTACHMENTS_PATH,
  RENDERER_IPC_PATH,
  RENDERER_IPC_VOICE_PATH,
  ...RENDERER_SPLIT_IPC_PATHS,
  RENDERER_BOT_PEERS_API_PATH,
]);

const [sharedSources, mainProductionSources, allRendererProductionSources, botBubbleSources] =
  await Promise.all([
    productionSourceFiles(path.join(REPO_ROOT, "renderer", "shared")),
    productionSourceFiles(MAIN_ROOT),
    rendererProductionSourceFiles(RENDERER_ROOT),
    botBubbleRendererSources(),
  ]);

const rendererSourceByPath = new Map(
  allRendererProductionSources.map((sourceFile) => [sourceFile.fileName, sourceFile]),
);
const desktopIpcSources: DesktopIpcSources = {
  ipc: rendererSourceByPath.get(RENDERER_IPC_PATH)!,
  ipcVoice: rendererSourceByPath.get(RENDERER_IPC_VOICE_PATH)!,
  splitIpc: RENDERER_SPLIT_IPC_PATHS.map((filePath) => rendererSourceByPath.get(filePath)!),
  botPeersApi: rendererSourceByPath.get(RENDERER_BOT_PEERS_API_PATH)!,
  preload: rendererSourceByPath.get(PRELOAD_PATH)!,
  preloadAttachments: rendererSourceByPath.get(PRELOAD_ATTACHMENTS_PATH)!,
};
const rendererCallerSources = allRendererProductionSources.filter(
  (sourceFile) => !DESKTOP_IPC_DEFINITION_PATHS.has(sourceFile.fileName),
);

const inventory = collectInventory(mainProductionSources, sharedSources);
const rendererInvokes = collectRendererInvokes(
  [
    desktopIpcSources.ipc,
    desktopIpcSources.ipcVoice,
    ...desktopIpcSources.splitIpc,
    desktopIpcSources.botPeersApi,
    ...botBubbleSources,
  ],
  sharedSources,
);
const desktopReachability = evaluateDesktopIpcReachability(
  desktopIpcSources,
  rendererCallerSources,
  DESKTOP_IPC_CALLER_ALLOWLIST,
);
const nativeChannels: ReadonlySet<string> = new Set(Object.values(NATIVE_INVOKE_CHANNELS));
const rendererHandlers = [...inventory.handlers].filter((channel) => !nativeChannels.has(channel));

test("source inventory detects literal handler and notification additions", () => {
  const source = ts.createSourceFile(
    "mutation.ts",
    `
      ipcMain.handle("new-surface:read", () => {});
      ipcMain.broadcast("new-surface:changed", {});
    `,
    ts.ScriptTarget.Latest,
    true,
    ts.ScriptKind.TS,
  );
  const mutation = collectInventory([source]);
  assert.deepEqual(sorted(mutation.handlers), ["new-surface:read"]);
  assert.deepEqual(sorted(mutation.notifications), ["new-surface:changed"]);
});

test("source inventory expands literal channel families and refuses unbounded caller interpolation", () => {
  const source = ts.createSourceFile(
    "family.ts",
    'for (const action of ["read", "save"] as const) ports.handle(`family:${action}`, () => {}); ports.handle(`family:${caller}`, () => {});',
    ts.ScriptTarget.Latest,
    true,
    ts.ScriptKind.TS,
  );
  assert.deepEqual(sorted(collectInventory([source]).handlers), ["family:read", "family:save"]);
});

test("source inventory resolves channel tables and renderer invoke call sites", () => {
  const shared = ts.createSourceFile(
    "shared.ts",
    `export const SURFACE_CHANNELS = { read: "surface:read", changed: "surface:changed" } as const;`,
    ts.ScriptTarget.Latest,
    true,
    ts.ScriptKind.TS,
  );
  const handlers = ts.createSourceFile(
    "handlers.ts",
    `
      deps.handle(SURFACE_CHANNELS.read, () => {});
      ipcMain.broadcast(SURFACE_CHANNELS.changed, {});
    `,
    ts.ScriptTarget.Latest,
    true,
    ts.ScriptKind.TS,
  );
  const client = ts.createSourceFile(
    "ipc.ts",
    `
      export const surface = {
        read: () => invoke<string>(SURFACE_CHANNELS.read),
        write: (value: string) => invoke<void>("surface:write", value),
      };
    `,
    ts.ScriptTarget.Latest,
    true,
    ts.ScriptKind.TS,
  );
  const mutation = collectInventory([handlers], [shared]);
  assert.deepEqual(sorted(mutation.handlers), ["surface:read"]);
  assert.deepEqual(sorted(mutation.notifications), ["surface:changed"]);
  assert.deepEqual(sorted(collectRendererInvokes([client], [shared])), [
    "surface:read",
    "surface:write",
  ]);
});

test("Bot IPC handlers and renderer Bot invokes match exactly", () => {
  // Every Bot surface (access notices, editor access, photos, live, memory,
  // files, routines) is registered by main and reachable from the renderer
  // client; neither side can carry a channel the other lacks.
  const botHandlers = rendererHandlers.filter((channel) => channel.startsWith("bots:"));
  const botInvokes = [...rendererInvokes].filter((channel) => channel.startsWith("bots:"));
  assert.ok(botHandlers.length > 20, "IPC source scan found too few Bot handlers");
  assert.deepEqual(
    sorted(botInvokes),
    sorted(botHandlers),
    "Bot handlers and renderer/lib/ipc.ts drifted",
  );
});

test("workspace artifact IPC handlers and renderer invokes match exactly", () => {
  const prefix = "workspaces:artifacts:";
  const handlers = rendererHandlers.filter((channel) => channel.startsWith(prefix));
  const invokes = [...rendererInvokes].filter((channel) => channel.startsWith(prefix));
  assert.ok(handlers.length > 0, "workspace artifact handlers were not found");
  assert.deepEqual(
    sorted(invokes),
    sorted(handlers),
    "Workspace artifact handlers and renderer/lib/ipc.ts drifted",
  );
});

test("source inventory counts only bound defineIpcGroup groups and ignores unbound declarations", () => {
  const declarations = ts.createSourceFile(
    "groups.ts",
    `
      export const BOUND_GROUP = defineIpcGroup("bound", { "bound:one": "main-window" });
      export const UNBOUND_GROUP = defineIpcGroup("unbound", { "unbound:one": "main-window" });
    `,
    ts.ScriptTarget.Latest,
    true,
    ts.ScriptKind.TS,
  );
  const binder = ts.createSourceFile(
    "binder.ts",
    `
      import { BOUND_GROUP } from "./groups.js";
      bindTrustedIpcGroup(BOUND_GROUP, registrar, { "bound:one": { handle: () => "ok" } });
    `,
    ts.ScriptTarget.Latest,
    true,
    ts.ScriptKind.TS,
  );
  assert.deepEqual(sorted(collectInventory([declarations]).handlers), []);
  assert.deepEqual(sorted(collectInventory([declarations, binder]).handlers), ["bound:one"]);
});

// A lazy group whose module registers a channel it did not declare (or skips
// one it did) fails its whole load at the first invoke, taking every sibling
// channel down with it. Check each group whose loader imports one handler
// module (or binds a typed IPC group inline) against its registrations before
// the app ever runs.
test("each single-module lazy IPC group declares every channel its handler module registers", () => {
  const handlersDir = path.join(MAIN_ROOT, "handlers");
  const indexSource = mainProductionSources.find(
    (sourceFile) => path.resolve(sourceFile.fileName) === path.join(handlersDir, "index.ts"),
  );
  assert.ok(indexSource, "main/handlers/index.ts was not found");
  const allSources = [...mainProductionSources, ...sharedSources];
  const constants = collectChannelConstants(allSources);
  const definedGroups = collectDefinedIpcGroups(allSources);
  const channelTables = new Map<string, string[]>();
  for (const statement of indexSource.statements) {
    if (!ts.isVariableStatement(statement)) continue;
    for (const declaration of statement.declarationList.declarations) {
      if (!ts.isIdentifier(declaration.name) || !declaration.initializer) continue;
      const initializer = unwrapConstAssertion(declaration.initializer);
      if (!ts.isArrayLiteralExpression(initializer)) continue;
      channelTables.set(
        declaration.name.text,
        initializer.elements.flatMap((element) => channelValues(element, constants)),
      );
    }
  }
  const collectLoaderImports = (loader: ts.Node): Set<string> => {
    const handlerModules = new Set<string>();
    const findImports = (child: ts.Node): void => {
      if (
        ts.isCallExpression(child) &&
        child.expression.kind === ts.SyntaxKind.ImportKeyword &&
        child.arguments[0] &&
        ts.isStringLiteral(child.arguments[0]) &&
        child.arguments[0].text.startsWith("./")
      ) {
        handlerModules.add(child.arguments[0].text);
      }
      ts.forEachChild(child, findImports);
    };
    findImports(loader);
    return handlerModules;
  };
  const collectInlineBoundGroups = (loader: ts.Node): string[] => {
    const bound: string[] = [];
    const findBinds = (child: ts.Node): void => {
      if (
        ts.isCallExpression(child) &&
        calleeName(child.expression) === "bindTrustedIpcGroup" &&
        child.arguments[0] &&
        ts.isIdentifier(child.arguments[0])
      ) {
        bound.push(child.arguments[0].text);
      }
      ts.forEachChild(child, findBinds);
    };
    findBinds(loader);
    return bound;
  };
  const checked: string[] = [];
  const checkTypedGroupLoader = (groupIdentifier: string, loader: ts.Node): void => {
    const group = definedGroups.get(groupIdentifier);
    assert.ok(group, `Missing defineIpcGroup declaration for ${groupIdentifier}`);
    const inlineBound = collectInlineBoundGroups(loader);
    if (inlineBound.length > 0) {
      assert.deepEqual(
        inlineBound,
        [groupIdentifier],
        `Lazy IPC group "${group.name}" inline bindTrustedIpcGroup mismatch`,
      );
      checked.push(group.name);
      return;
    }
    const handlerModules = collectLoaderImports(loader);
    assert.equal(
      handlerModules.size,
      1,
      `Typed lazy IPC group "${group.name}" should import one handler module or bind inline`,
    );
    const [specifier] = handlerModules;
    const modulePath = path.join(handlersDir, specifier!.replace(/\.js$/u, ".ts"));
    const moduleSource = mainProductionSources.find(
      (sourceFile) => path.resolve(sourceFile.fileName) === modulePath,
    );
    assert.ok(moduleSource, `Handler module ${specifier} for "${group.name}" was not found`);
    const registered = collectInventory([moduleSource], [], {
      channelConstants: constants,
      definedGroups,
    }).handlers;
    assert.deepEqual(
      sorted([...registered]),
      sorted(group.channels),
      `Typed lazy IPC group "${group.name}" declared channels do not match ${specifier} bound registrations`,
    );
    checked.push(group.name);
  };
  const botSurfacePropertyToGroup: Readonly<Record<string, string>> = {
    botRoutines: "BOT_ROUTINE_IPC_GROUP",
    botRead: "BOT_READ_IPC_GROUP",
    bots: "BOT_IPC_GROUP",
    botBubbles: "BOT_BUBBLE_IPC_GROUP",
    botComputers: "BOT_COMPUTER_IPC_GROUP",
  };
  const visit = (node: ts.Node): void => {
    if (ts.isCallExpression(node) && calleeName(node.expression) === "registerLazyIpcGroup") {
      if (node.arguments.length === 2) {
        const [descriptorArg, loader] = node.arguments;
        if (descriptorArg && ts.isIdentifier(descriptorArg) && loader) {
          checkTypedGroupLoader(descriptorArg.text, loader);
        }
      } else {
        const [nameArg, channelsArg, loader] = node.arguments;
        const groupName = nameArg && ts.isStringLiteral(nameArg) ? nameArg.text : undefined;
        const declared =
          channelsArg && ts.isIdentifier(channelsArg)
            ? channelTables.get(channelsArg.text)
            : undefined;
        const handlerModules = loader ? collectLoaderImports(loader) : new Set<string>();
        if (groupName && declared && handlerModules.size === 1) {
          const [specifier] = handlerModules;
          const modulePath = path.join(handlersDir, specifier!.replace(/\.js$/u, ".ts"));
          const moduleSource = mainProductionSources.find(
            (sourceFile) => path.resolve(sourceFile.fileName) === modulePath,
          );
          if (moduleSource) {
            const registered = collectInventory([moduleSource], [], {
              channelConstants: constants,
              definedGroups,
            }).handlers;
            // Modules shared by several groups register a superset; only check
            // modules whose registrations overlap this group alone.
            const foreign = [...registered].filter((channel) => !declared.includes(channel));
            const sharedModule = foreign.some((channel) =>
              [...channelTables.values()].some(
                (table) => table !== declared && table.includes(channel),
              ),
            );
            if (!sharedModule) {
              checked.push(groupName);
              // A declared channel may be registered by a helper the module
              // calls; a registration the group never declared always fails.
              assert.deepEqual(
                sorted(foreign),
                [],
                `Lazy IPC group "${groupName}" does not declare channels that ${specifier} registers`,
              );
            }
          }
        }
      }
    } else if (
      ts.isCallExpression(node) &&
      calleeName(node.expression) === "registerBotSurfaceLazyGroups"
    ) {
      const optionsArg = node.arguments[0] ? unwrapConstAssertion(node.arguments[0]) : undefined;
      if (optionsArg && ts.isObjectLiteralExpression(optionsArg)) {
        for (const property of optionsArg.properties) {
          if (!ts.isPropertyAssignment(property) || !ts.isIdentifier(property.name)) continue;
          const groupIdentifier = botSurfacePropertyToGroup[property.name.text];
          if (groupIdentifier) {
            checkTypedGroupLoader(groupIdentifier, property.initializer);
          }
        }
      }
    }
    ts.forEachChild(node, visit);
  };
  visit(indexSource);
  for (const expectedGroup of [
    "providers",
    "subagents",
    "scheduled-tasks",
    "bot-workspace-chats",
    "bot-routines",
    "bots-read",
    "bots",
    "bot-bubbles",
    "bot-computers",
  ]) {
    assert.ok(
      checked.includes(expectedGroup),
      `the ${expectedGroup} group was not checked (checked: ${checked.join(", ")})`,
    );
  }
});

test("every live renderer-facing handler is covered by an INVOKE_PREFIX", () => {
  assert.ok(rendererHandlers.length > 80, "IPC source scan found too few handlers");
  const offenders = rendererHandlers.filter(
    (channel) => !INVOKE_PREFIXES.some((prefix) => channel.startsWith(prefix)),
  );
  assert.deepEqual(offenders, [], "live handler channels missing from preload INVOKE_PREFIXES");
});

test("every INVOKE_PREFIX has at least one live handler", () => {
  const dead = INVOKE_PREFIXES.filter(
    (prefix) => !rendererHandlers.some((channel) => channel.startsWith(prefix)),
  );
  assert.deepEqual(dead, [], "INVOKE_PREFIX with no matching live handler");
});

test("dedicated native bridge channels exactly match the live native handlers", () => {
  const liveNative = [...inventory.handlers].filter((channel) => channel.startsWith("aiden:"));
  assert.deepEqual(
    sorted(liveNative),
    sorted(nativeChannels),
    "native preload methods and native main handlers drifted",
  );
});

test("fixed attachment bridge preserves OS drop and bounded clipboard flows", async () => {
  const calls: Array<{ channel: string; args: unknown[] }> = [];
  const trustedFile = {} as File;
  const onePixelPng = new Uint8Array(
    Buffer.from(
      "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVQIHWP4z8DwHwAFgAI/ScL2aQAAAABJRU5ErkJggg==",
      "base64",
    ),
  );
  const bridge = createAttachmentPreloadBridge({
    invoke: async <T>(channel: string, ...args: unknown[]) => {
      calls.push({ channel, args });
      return [] as unknown as T;
    },
    getPathForFile: (file) => {
      if (file === trustedFile) return "/trusted/from-finder.png";
      throw new Error("not an OS-backed File");
    },
  });

  const beforeForgedDrop = calls.length;
  assert.deepEqual(
    await bridge.readDroppedFiles(
      ["/private/renderer-authored" as unknown as File],
      1,
      true,
      PRELOAD_MAX_ATTACHMENT_BYTES,
    ),
    [],
  );
  assert.equal(calls.length, beforeForgedDrop, "arbitrary path strings must not reach IPC");

  await bridge.readDroppedFiles([trustedFile], 1, true, PRELOAD_MAX_ATTACHMENT_BYTES);
  assert.deepEqual(calls[calls.length - 1], {
    channel: NATIVE_INVOKE_CHANNELS.attachmentDroppedRead,
    args: [["/trusted/from-finder.png"], 1, true, PRELOAD_MAX_ATTACHMENT_BYTES],
  });

  const clipboard = [{ mimeType: "image/png", bytes: onePixelPng }];
  await bridge.readClipboardImages(clipboard, 1, PRELOAD_MAX_ATTACHMENT_BYTES);
  assert.deepEqual(calls[calls.length - 1], {
    channel: NATIVE_INVOKE_CHANNELS.attachmentClipboardRead,
    args: [clipboard, 1, PRELOAD_MAX_ATTACHMENT_BYTES],
  });

  await bridge.readClipboardImages(clipboard, 1, PRELOAD_MAX_ATTACHMENT_BYTES, false);
  assert.deepEqual(calls[calls.length - 1], {
    channel: NATIVE_INVOKE_CHANNELS.attachmentClipboardRead,
    args: [clipboard, 1, PRELOAD_MAX_ATTACHMENT_BYTES, false],
  });

  await bridge.readClipboardImages(clipboard, 1, PRELOAD_MAX_ATTACHMENT_BYTES, true);
  assert.deepEqual(calls[calls.length - 1], {
    channel: NATIVE_INVOKE_CHANNELS.attachmentClipboardRead,
    args: [clipboard, 1, PRELOAD_MAX_ATTACHMENT_BYTES, true],
  });

  await assert.rejects(
    bridge.readClipboardImages(
      clipboard,
      1,
      PRELOAD_MAX_ATTACHMENT_BYTES,
      "false" as unknown as boolean,
    ),
    /Invalid clipboard image payload/u,
  );

  const maximumImage = new Uint8Array(PRELOAD_MAX_IMAGE_BYTES);
  maximumImage.set(onePixelPng);
  const beforeOversizedClipboard = calls.length;
  await assert.rejects(
    bridge.readClipboardImages(
      Array.from({ length: 5 }, () => ({ mimeType: "image/png", bytes: maximumImage })),
      5,
      PRELOAD_MAX_ATTACHMENT_BYTES,
    ),
    /aggregate byte limit/u,
  );
  assert.equal(calls.length, beforeOversizedClipboard, "oversized bytes must not reach IPC");
  await assert.rejects(
    bridge.readDroppedFiles(
      Array.from({ length: PRELOAD_MAX_ATTACHMENT_PATHS + 1 }, () => trustedFile),
      PRELOAD_MAX_ATTACHMENT_PATHS,
      true,
      PRELOAD_MAX_ATTACHMENT_BYTES,
    ),
    /Invalid dropped file selection/u,
  );

  assert.equal(PRELOAD_MAX_ATTACHMENT_PATHS, MAX_ATTACHMENTS_PER_MESSAGE);
  assert.equal(PRELOAD_MAX_CLIPBOARD_IMAGES, MAX_CLIPBOARD_IMAGES);
  assert.equal(PRELOAD_MAX_IMAGE_BYTES, MAX_IMAGE_BYTES);
  assert.equal(PRELOAD_MAX_ATTACHMENT_BYTES, MAX_ATTACHMENT_BATCH_BYTES);
});

test("generic renderer IPC exposes only the main-owned picker, never path reads", async () => {
  const [preload, rendererIpc, attachmentHandler] = await Promise.all([
    fs.readFile(PRELOAD_PATH, "utf8"),
    fs.readFile(RENDERER_IPC_PATH, "utf8"),
    fs.readFile(ATTACHMENT_HANDLER_PATH, "utf8"),
  ]);
  assert.match(preload, /import \{ contextBridge, ipcRenderer, webUtils \} from "electron"/u);
  assert.match(preload, /getPathForFile: \(file: File\) => webUtils\.getPathForFile\(file\)/u);
  assert.doesNotMatch(preload, /file\.path/u);
  assert.equal(INVOKE_PREFIXES.includes("attachments:"), true);
  assert.match(rendererIpc, /"attachments:pickAndRead"/u);
  assert.doesNotMatch(rendererIpc, /attachments:(?:drop|read|clipboard)/u);
  assert.match(attachmentHandler, /"attachments:pickAndRead"/u);
  assert.match(attachmentHandler, /"aiden:attachments:dropped-read"/u);
  assert.match(attachmentHandler, /"aiden:attachments:clipboard-read"/u);
});

test("live notification sites exactly match the preload notification allowlist", () => {
  assert.deepEqual(
    sorted(inventory.notifications),
    sorted(NOTIFICATION_CHANNELS),
    "main notification sites and preload NOTIFICATION_CHANNELS drifted",
  );
});

test("every Quick Chat preload invoke and notification channel exists in live main inventory", () => {
  const missingHandlers = [...QUICK_CHAT_INVOKE_CHANNELS].filter(
    (channel) => !inventory.handlers.has(channel),
  );
  assert.deepEqual(missingHandlers, [], "Quick Chat invoke channels missing from main handlers");

  const missingNotifications = [...QUICK_CHAT_NOTIFICATION_CHANNELS].filter(
    (channel) => !inventory.notifications.has(channel),
  );
  assert.deepEqual(
    missingNotifications,
    [],
    "Quick Chat notification channels missing from main notification sites",
  );
});

test("every Bot bubble overlay preload channel exists in live main inventory", () => {
  const missingHandlers = [...BOT_BUBBLES_INVOKE_CHANNELS].filter(
    (channel) => !inventory.handlers.has(channel),
  );
  assert.deepEqual(
    missingHandlers,
    [],
    "Bot bubble overlay invoke channels missing from main handlers",
  );
  const missingNotifications = [...BOT_BUBBLES_NOTIFICATION_CHANNELS].filter(
    (channel) => !inventory.notifications.has(channel),
  );
  assert.deepEqual(
    missingNotifications,
    [],
    "Bot bubble overlay notification channels missing from main notification sites",
  );
});

test("handler inventory registers every deferred subsystem surface", () => {
  for (const requiredPrefix of [
    "subagents:",
    "browser:",
    "devices:",
    "designCanvas:",
    "remote:",
    "assistant-live:",
    "chats:goal:",
  ]) {
    assert.equal(
      [...inventory.handlers].some((channel) => channel.startsWith(requiredPrefix)),
      true,
      `Expected at least one registered handler starting with ${requiredPrefix}`,
    );
  }
});

test("lazy IPC forwarder registers channels synchronously and loads the module once on first invoke", async () => {
  const registered = new Map<string, IpcInvokeHandler>();
  const scope = createIpcCaptureScope<IpcInvokeHandler>();
  const registerHandle = (channel: string, listener: IpcInvokeHandler) => {
    scope.handle(channel, listener, (targetChannel, targetListener) => {
      if (registered.has(targetChannel)) {
        throw new Error(`Duplicate top-level registration for "${targetChannel}"`);
      }
      registered.set(targetChannel, targetListener);
    });
  };

  let loaderCalls = 0;
  const group = createLazyIpcGroup(
    { handle: registerHandle, capture: (run) => scope.capture(run), beforeLoad: () => undefined },
    {
      name: "demo",
      channels: ["demo:alpha", "demo:beta"],
      policies: { "demo:alpha": "main-window", "demo:beta": "main-window" },
    },
    async () => {
      loaderCalls += 1;
      await Promise.resolve();
      return () => {
        registerHandle("demo:alpha", (_event, value) => `alpha:${String(value)}`);
        registerHandle("demo:beta", (_event, value) => `beta:${String(value)}`);
      };
    },
  );

  // Synchronous registration happens before startup IPC admission opens, while
  // the underlying module remains unloaded until an invoke arrives.
  assert.deepEqual([...registered.keys()], ["demo:alpha", "demo:beta"]);
  assert.equal(group.isLoaded(), false);
  assert.equal(loaderCalls, 0);

  const [first, second] = await Promise.all([
    registered.get("demo:alpha")?.({}, 1),
    registered.get("demo:beta")?.({}, 2),
  ]);
  assert.equal(first, "alpha:1");
  assert.equal(second, "beta:2");
  assert.equal(group.isLoaded(), true);
  assert.equal(loaderCalls, 1);
});

test("lazy IPC forwarder rejects channel drift and retries after transient loader failure", async () => {
  const registered = new Map<string, IpcInvokeHandler>();
  const scope = createIpcCaptureScope<IpcInvokeHandler>();
  const registerHandle = (channel: string, listener: IpcInvokeHandler) => {
    scope.handle(channel, listener, (targetChannel, targetListener) => {
      registered.set(targetChannel, targetListener);
    });
  };

  const mismatched = createLazyIpcGroup(
    { handle: registerHandle, capture: (run) => scope.capture(run), beforeLoad: () => undefined },
    {
      name: "mismatched",
      channels: ["mismatch:expected"],
      policies: { "mismatch:expected": "main-window" },
    },
    async () => () => {
      registerHandle("mismatch:unexpected", () => "wrong");
    },
  );
  await assert.rejects(
    async () => await registered.get("mismatch:expected")?.({}),
    /channel mismatch: missing=\[mismatch:expected\] unexpected=\[mismatch:unexpected\]/u,
  );
  assert.equal(mismatched.isLoaded(), false);

  let attempts = 0;
  const recoverable = createLazyIpcGroup(
    { handle: registerHandle, capture: (run) => scope.capture(run), beforeLoad: () => undefined },
    {
      name: "recoverable",
      channels: ["recoverable:ping"],
      policies: { "recoverable:ping": "main-window" },
    },
    async () => {
      attempts += 1;
      if (attempts === 1) throw new Error("transient load failure");
      return () => {
        registerHandle("recoverable:ping", () => "pong");
      };
    },
  );
  await assert.rejects(
    async () => await registered.get("recoverable:ping")?.({}),
    /transient load failure/u,
  );
  assert.equal(await registered.get("recoverable:ping")?.({}), "pong");
  assert.equal(recoverable.isLoaded(), true);
  assert.equal(attempts, 2);
});

test("lazy modules and loaded-subsystem registry skip unloaded subsystems on shutdown", async () => {
  interface TestSubsystems {
    loadedService: { stop: () => void };
    unloadedService: { stop: () => void };
  }
  const registry = createLoadedSubsystemRegistry<TestSubsystems>();
  let unloadedImports = 0;
  let loadedStopped = 0;
  let unloadedStopped = 0;

  const unloadedModule = createLazyModule(async () => {
    unloadedImports += 1;
    return registry.register("unloadedService", {
      stop: () => {
        unloadedStopped += 1;
      },
    });
  });
  const loadedModule = createLazyModule(async () =>
    registry.register("loadedService", {
      stop: () => {
        loadedStopped += 1;
      },
    }),
  );

  await loadedModule.load();
  assert.equal(loadedModule.isLoaded(), true);
  assert.equal(unloadedModule.isLoaded(), false);
  assert.equal(await unloadedModule.peekOrAwaitInFlight(), undefined);
  assert.equal(unloadedImports, 0);

  registry.peek("loadedService")?.stop();
  registry.peek("unloadedService")?.stop();

  assert.equal(loadedStopped, 1);
  assert.equal(unloadedStopped, 0);
  assert.equal(unloadedImports, 0);
});

test("closing lazy IPC groups fences in-flight loads before subsystem teardown and skips untouched groups", async () => {
  interface TestSubsystems {
    goalLoop: { shutdown: () => void };
  }
  const registry = createLoadedSubsystemRegistry<TestSubsystems>();
  const registered = new Map<string, IpcInvokeHandler>();
  const scope = createIpcCaptureScope<IpcInvokeHandler>();
  const registerHandle = (channel: string, listener: IpcInvokeHandler) => {
    scope.handle(channel, listener, (targetChannel, targetListener) => {
      registered.set(targetChannel, targetListener);
    });
  };

  let resolveImport!: () => void;
  const importGate = new Promise<void>((resolve) => {
    resolveImport = resolve;
  });

  let goalLoopStarted = 0;
  let goalLoopShutDown = 0;
  let handlerDispatched = 0;
  let untouchedImports = 0;

  const inFlightGroup = createLazyIpcGroup(
    { handle: registerHandle, capture: (run) => scope.capture(run), beforeLoad: () => undefined },
    {
      name: "goals",
      channels: ["chats:goal:set"],
      policies: { "chats:goal:set": "main-window" },
    },
    async () => {
      await importGate;
      registry.register("goalLoop", {
        shutdown: () => {
          goalLoopShutDown += 1;
        },
      });
      return () => {
        goalLoopStarted += 1;
        registerHandle("chats:goal:set", () => {
          handlerDispatched += 1;
          return "started";
        });
      };
    },
  );

  const untouchedGroup = createLazyIpcGroup(
    { handle: registerHandle, capture: (run) => scope.capture(run), beforeLoad: () => undefined },
    {
      name: "untouched",
      channels: ["untouched:ping"],
      policies: { "untouched:ping": "main-window" },
    },
    async () => {
      untouchedImports += 1;
      return () => {
        registerHandle("untouched:ping", () => "pong");
      };
    },
  );

  const pendingInvoke = Promise.resolve().then(() => registered.get("chats:goal:set")?.({}));
  await Promise.resolve();
  assert.notEqual(inFlightGroup.peekInFlight(), null);
  assert.equal(untouchedGroup.peekInFlight(), null);

  // Shutdown begins: close admission, let the in-flight module import settle, then tear down.
  closeLazyIpcGroups([inFlightGroup, untouchedGroup]);
  assert.equal(inFlightGroup.isClosed(), true);
  assert.equal(untouchedGroup.isClosed(), true);

  const settledPromise = settleInFlightLazyIpcGroups([inFlightGroup, untouchedGroup]);
  resolveImport();
  await settledPromise;

  await assert.rejects(pendingInvoke, /closed for shutdown/u);
  assert.equal(inFlightGroup.peekInFlight(), null);
  assert.equal(inFlightGroup.isLoaded(), false);
  assert.equal(goalLoopStarted, 0);
  assert.equal(handlerDispatched, 0);

  // Module-level registration finished before teardown peeks, while untouched groups never imported.
  registry.peek("goalLoop")?.shutdown();
  assert.equal(goalLoopShutDown, 1);

  await assert.rejects(
    async () => await registered.get("untouched:ping")?.({}),
    /closed for shutdown/u,
  );
  assert.equal(untouchedImports, 0);
});

test("closing lazy IPC groups fences already-loaded groups against new invokes while letting active handler work finish", async () => {
  const registered = new Map<string, IpcInvokeHandler>();
  const scope = createIpcCaptureScope<IpcInvokeHandler>();
  const registerHandle = (channel: string, listener: IpcInvokeHandler) => {
    scope.handle(channel, listener, (targetChannel, targetListener) => {
      registered.set(targetChannel, targetListener);
    });
  };

  let sendCalls = 0;
  let resumeCalls = 0;
  let releaseInFlightSend!: () => void;
  const inFlightSendGate = new Promise<void>((resolve) => {
    releaseInFlightSend = resolve;
  });

  const botsGroup = createLazyIpcGroup(
    { handle: registerHandle, capture: (run) => scope.capture(run), beforeLoad: () => undefined },
    {
      name: "bots",
      channels: ["bots:send", "bots:resume"],
      policies: { "bots:send": "main-window", "bots:resume": "main-window" },
    },
    async () => () => {
      registerHandle("bots:send", async (_event, mode) => {
        sendCalls += 1;
        if (mode === "hold") {
          await inFlightSendGate;
          return "completed-in-flight";
        }
        return "sent";
      });
      registerHandle("bots:resume", () => {
        resumeCalls += 1;
        return "resumed";
      });
    },
  );

  // Load the group during normal operation.
  assert.equal(await registered.get("bots:send")?.({}, "immediate"), "sent");
  assert.equal(botsGroup.isLoaded(), true);
  assert.equal(sendCalls, 1);

  // Start a handler call before shutdown begins, then close the group while it is running.
  const activeInvoke = Promise.resolve().then(() => registered.get("bots:send")?.({}, "hold"));
  await Promise.resolve();
  assert.equal(sendCalls, 2);

  closeLazyIpcGroups([botsGroup]);
  assert.equal(botsGroup.isClosed(), true);
  assert.equal(botsGroup.isLoaded(), true);

  // Every new invoke and direct load() call on the already-loaded group is rejected.
  await assert.rejects(
    async () => await registered.get("bots:send")?.({}, "after-close"),
    /closed for shutdown/u,
  );
  await assert.rejects(
    async () => await registered.get("bots:resume")?.({}),
    /closed for shutdown/u,
  );
  await assert.rejects(async () => await botsGroup.load(), /closed for shutdown/u);
  assert.equal(sendCalls, 2);
  assert.equal(resumeCalls, 0);

  // Work already started before close() still finishes cleanly into bounded teardown.
  releaseInFlightSend();
  assert.equal(await activeInvoke, "completed-in-flight");
});

test("closing a lazy IPC group right as its loader resolves still prevents handler dispatch", async () => {
  const registered = new Map<string, IpcInvokeHandler>();
  const scope = createIpcCaptureScope<IpcInvokeHandler>();
  const registerHandle = (channel: string, listener: IpcInvokeHandler) => {
    scope.handle(channel, listener, (targetChannel, targetListener) => {
      registered.set(targetChannel, targetListener);
    });
  };

  let resolveImport!: () => void;
  const importGate = new Promise<void>((resolve) => {
    resolveImport = resolve;
  });

  let dispatched = 0;
  const group = createLazyIpcGroup(
    { handle: registerHandle, capture: (run) => scope.capture(run), beforeLoad: () => undefined },
    {
      name: "race",
      channels: ["race:run"],
      policies: { "race:run": "main-window" },
    },
    async () => {
      await importGate;
      return () => {
        registerHandle("race:run", () => {
          dispatched += 1;
          return "ran";
        });
      };
    },
  );

  // Start load() and register a close() microtask ahead of a second caller that
  // joins the same in-flight load via the forwarder, so close() lands between
  // load() fulfilling and the forwarder resuming after `await load()`.
  const firstLoad = group.load();
  const closeOnLoad = firstLoad.then(() => {
    group.close();
  });
  const pendingInvoke = Promise.resolve().then(() => registered.get("race:run")?.({}));
  await Promise.resolve();
  assert.equal(group.peekInFlight(), firstLoad);

  resolveImport();
  await closeOnLoad;
  await assert.rejects(pendingInvoke, /closed for shutdown/u);
  assert.equal(dispatched, 0);
});

test("lazy LLM lifecycle client serializes chat export against concurrent exports and turns without loading llmClient", () => {
  const lifecycle = createLazyLlmLifecycleClient({
    peekLlmClient: () => undefined,
    forgetScratch: async () => undefined,
  });
  const chatId = "export-fence-chat";
  const finishExport = lifecycle.beginChatExport(chatId);
  assert.notEqual(finishExport, null);
  assert.equal(lifecycle.beginChatExport(chatId), null);
  assert.equal(lifecycle.beginChatTurn(chatId, "turn-1", "doc-1"), null);

  finishExport?.();

  const turnLease = lifecycle.beginChatTurn(chatId, "turn-1", "doc-1");
  assert.notEqual(turnLease, null);
  assert.equal(lifecycle.beginChatExport(chatId), null);
  turnLease?.settleAsyncWork();
  turnLease?.release();

  const secondExport = lifecycle.beginChatExport(chatId);
  assert.notEqual(secondExport, null);
  secondExport?.();
});

test("lazy LLM lifecycle client forwards drainPostTurnSettlement once llmClient is loaded", async () => {
  const drainedChats: string[] = [];
  let isLoaded = false;
  const loadedClient: LoadedLlmLifecyclePort = {
    isChatBusy: () => false,
    isChatOwnedByInactiveRenderer: () => false,
    waitForChatIdle: async () => true,
    cancelChat: async () => undefined,
    drainPostTurnSettlement: async (id) => {
      drainedChats.push(id);
    },
    cancelWorkspaceAndSettle: async () => undefined,
    forgetDeletedChat: async () => undefined,
    resetChatWorkspaceSession: async () => undefined,
    beginChatDeletion: () => () => undefined,
    beginChatWorkspaceChange: () => () => undefined,
    beginChatCopy: () => () => undefined,
    beginChatExport: () => () => undefined,
    beginChatTurn: () => null,
    abandonChatTurn: () => false,
  };
  const lifecycle = createLazyLlmLifecycleClient({
    peekLlmClient: () => (isLoaded ? loadedClient : undefined),
    forgetScratch: async () => undefined,
  });

  // Unloaded: resolves cleanly without loading llmClient.
  await lifecycle.drainPostTurnSettlement("chat-before-load");
  assert.equal(drainedChats.length, 0);

  isLoaded = true;
  await lifecycle.drainPostTurnSettlement("chat-after-load");
  assert.deepEqual(drainedChats, ["chat-after-load"]);
});

test("every desktop IPC client and preload method has an active renderer caller or valid allowlist exemption", () => {
  assert.ok(
    desktopReachability.defined.size > 250,
    "desktop IPC method scan found too few methods",
  );
  assert.deepEqual(
    desktopReachability.staleAllowlist,
    [],
    "DESKTOP_IPC_CALLER_ALLOWLIST contains stale entries that no longer exist in renderer/",
  );
  assert.deepEqual(
    desktopReachability.emptyReasonAllowlist,
    [],
    "DESKTOP_IPC_CALLER_ALLOWLIST entries must document a non-empty reason",
  );
  assert.deepEqual(
    desktopReachability.redundantAllowlist,
    [],
    "DESKTOP_IPC_CALLER_ALLOWLIST contains methods that now have active callers in renderer/",
  );
  assert.deepEqual(
    desktopReachability.uncalled,
    [],
    "uncalled desktop IPC methods in renderer/lib/ipc.ts, bot-peers-api.ts, or preload.ts must be deleted with their main handlers or explicitly allowlisted",
  );
});

test("caller reachability fails on uncalled ipc.ts, bot-peers-api.ts, or preload.ts mutations unless allowlisted and rejects stale allowlist entries", () => {
  const mutatedIpc = ts.createSourceFile(
    RENDERER_IPC_PATH,
    `${desktopIpcSources.ipc.text}\nexport const mutatedTestApi = { orphanAction: () => invoke<void>("app:orphan") };\n`,
    ts.ScriptTarget.Latest,
    true,
    ts.ScriptKind.TS,
  );
  const ipcReport = evaluateDesktopIpcReachability(
    { ...desktopIpcSources, ipc: mutatedIpc },
    rendererCallerSources,
    DESKTOP_IPC_CALLER_ALLOWLIST,
  );
  assert.deepEqual(ipcReport.uncalled, ["mutatedTestApi.orphanAction"]);

  const allowlistedIpcReport = evaluateDesktopIpcReachability(
    { ...desktopIpcSources, ipc: mutatedIpc },
    rendererCallerSources,
    {
      ...DESKTOP_IPC_CALLER_ALLOWLIST,
      "mutatedTestApi.orphanAction": "intentional test exemption",
    },
  );
  assert.deepEqual(allowlistedIpcReport.uncalled, []);
  assert.deepEqual(allowlistedIpcReport.staleAllowlist, []);

  const mutatedBotPeers = ts.createSourceFile(
    RENDERER_BOT_PEERS_API_PATH,
    desktopIpcSources.botPeersApi.text.replace(
      "return {",
      'return {\n    orphanPeerMethod: async () => invoke("bots:peers:orphan", {}),',
    ),
    ts.ScriptTarget.Latest,
    true,
    ts.ScriptKind.TS,
  );
  const botPeersReport = evaluateDesktopIpcReachability(
    { ...desktopIpcSources, botPeersApi: mutatedBotPeers },
    rendererCallerSources,
    DESKTOP_IPC_CALLER_ALLOWLIST,
  );
  assert.deepEqual(botPeersReport.uncalled, ["botsApi.peers.orphanPeerMethod"]);

  const allowlistedBotPeersReport = evaluateDesktopIpcReachability(
    { ...desktopIpcSources, botPeersApi: mutatedBotPeers },
    rendererCallerSources,
    {
      ...DESKTOP_IPC_CALLER_ALLOWLIST,
      "botsApi.peers.orphanPeerMethod": "intentional peer test exemption",
    },
  );
  assert.deepEqual(allowlistedBotPeersReport.uncalled, []);

  const mutatedPreload = ts.createSourceFile(
    PRELOAD_PATH,
    desktopIpcSources.preload.text.replace(
      "const aidenAPI = {",
      'const aidenAPI = {\n  orphanBridge: { orphanNativeAction: () => ipcRenderer.invoke("aiden:orphan:action") },',
    ),
    ts.ScriptTarget.Latest,
    true,
    ts.ScriptKind.TS,
  );
  const preloadReport = evaluateDesktopIpcReachability(
    { ...desktopIpcSources, preload: mutatedPreload },
    rendererCallerSources,
    DESKTOP_IPC_CALLER_ALLOWLIST,
  );
  assert.deepEqual(preloadReport.uncalled, ["aidenAPI.orphanBridge.orphanNativeAction"]);

  const allowlistedPreloadReport = evaluateDesktopIpcReachability(
    { ...desktopIpcSources, preload: mutatedPreload },
    rendererCallerSources,
    {
      ...DESKTOP_IPC_CALLER_ALLOWLIST,
      "aidenAPI.orphanBridge.orphanNativeAction": "intentional preload test exemption",
    },
  );
  assert.deepEqual(allowlistedPreloadReport.uncalled, []);

  const staleAllowlistReport = evaluateDesktopIpcReachability(
    desktopIpcSources,
    rendererCallerSources,
    { ...DESKTOP_IPC_CALLER_ALLOWLIST, "chatsApi.nonExistentRetiredMethod": "stale exemption" },
  );
  assert.deepEqual(staleAllowlistReport.staleAllowlist, ["chatsApi.nonExistentRetiredMethod"]);

  // Lexical scope isolation: an alias in one function must not leak to a sibling
  // function or a nested shadowed parameter sharing the same identifier name.
  const sameNameDifferentScopeCaller = ts.createSourceFile(
    path.join(RENDERER_ROOT, "components", "lexical-scope-mutation.ts"),
    `
      import { mutatedTestApi } from "../lib/ipc";
      export function setupAliasOnly() {
        const api = mutatedTestApi;
        const shadowed = (api: { orphanAction(): void }) => api.orphanAction();
        return { api, shadowed };
      }
      export function callUnrelatedParameter(api: { orphanAction(): void }) {
        api.orphanAction();
      }
    `,
    ts.ScriptTarget.Latest,
    true,
    ts.ScriptKind.TS,
  );
  const isolatedScopeReport = evaluateDesktopIpcReachability(
    { ...desktopIpcSources, ipc: mutatedIpc },
    [...rendererCallerSources, sameNameDifferentScopeCaller],
    DESKTOP_IPC_CALLER_ALLOWLIST,
  );
  assert.deepEqual(
    isolatedScopeReport.uncalled,
    ["mutatedTestApi.orphanAction"],
    "aliases must stay lexically scoped and respect parameter shadowing",
  );

  // Calling the method in the same lexical scope (or passing the alias to a helper)
  // marks it reachable.
  const lexicalCaller = ts.createSourceFile(
    path.join(RENDERER_ROOT, "components", "lexical-caller-mutation.ts"),
    `
      import { mutatedTestApi } from "../lib/ipc";
      function invokeHelper(api: typeof mutatedTestApi) {
        api.orphanAction();
      }
      export function runRealCall() {
        const api = mutatedTestApi;
        invokeHelper(api);
      }
    `,
    ts.ScriptTarget.Latest,
    true,
    ts.ScriptKind.TS,
  );
  const reachableScopeReport = evaluateDesktopIpcReachability(
    { ...desktopIpcSources, ipc: mutatedIpc },
    [...rendererCallerSources, lexicalCaller],
    DESKTOP_IPC_CALLER_ALLOWLIST,
  );
  assert.deepEqual(reachableScopeReport.uncalled, []);

  // Return-shape shadowing: an outer helper returning an IPC namespace or object shape
  // must not leak through a shadowed parameter, local variable, catch binding, inner
  // function, or later block-scoped declaration of the same name.
  const shadowedReturnShapeCaller = ts.createSourceFile(
    path.join(RENDERER_ROOT, "components", "shadowed-return-shape-mutation.ts"),
    `
      import { mutatedTestApi } from "../lib/ipc";
      function factory() {
        return mutatedTestApi;
      }
      function shapeFactory() {
        return { api: mutatedTestApi };
      }
      export function shadowedByParameter(
        factory: () => { orphanAction(): void },
        shapeFactory: () => { api: { orphanAction(): void } },
      ) {
        factory().orphanAction();
        shapeFactory().api.orphanAction();
        const { api } = shapeFactory();
        api.orphanAction();
      }
      export function shadowedByLocal() {
        const factory = () => ({ orphanAction() {} });
        factory().orphanAction();
      }
      export function shadowedByLaterBlockConst() {
        const readShadowed = () => factory();
        const factory = () => ({ orphanAction() {} });
        readShadowed().orphanAction();
      }
      export function shadowedByCatch() {
        try {
          throw new Error("boom");
        } catch (factory) {
          (factory as () => { orphanAction(): void })().orphanAction();
        }
      }
      export function shadowedByInnerFunction() {
        function factory() {
          return { orphanAction() {} };
        }
        factory().orphanAction();
      }
    `,
    ts.ScriptTarget.Latest,
    true,
    ts.ScriptKind.TS,
  );
  const shadowedReturnShapeReport = evaluateDesktopIpcReachability(
    { ...desktopIpcSources, ipc: mutatedIpc },
    [...rendererCallerSources, shadowedReturnShapeCaller],
    DESKTOP_IPC_CALLER_ALLOWLIST,
  );
  assert.deepEqual(
    shadowedReturnShapeReport.uncalled,
    ["mutatedTestApi.orphanAction"],
    "outer helper return shapes must not leak past shadowed parameters, locals, catch bindings, or inner functions",
  );

  // Unshadowed calls to an outer helper (including in a try block whose sibling catch
  // binds the same name) still resolve its return shape and mark the method reachable.
  const unshadowedReturnShapeCaller = ts.createSourceFile(
    path.join(RENDERER_ROOT, "components", "unshadowed-return-shape-mutation.ts"),
    `
      import { mutatedTestApi } from "../lib/ipc";
      function factory() {
        return mutatedTestApi;
      }
      export function callOuterFactoryInTry() {
        try {
          factory().orphanAction();
        } catch (factory) {
          void factory;
        }
      }
    `,
    ts.ScriptTarget.Latest,
    true,
    ts.ScriptKind.TS,
  );
  const unshadowedReturnShapeReport = evaluateDesktopIpcReachability(
    { ...desktopIpcSources, ipc: mutatedIpc },
    [...rendererCallerSources, unshadowedReturnShapeCaller],
    DESKTOP_IPC_CALLER_ALLOWLIST,
  );
  assert.deepEqual(unshadowedReturnShapeReport.uncalled, []);
});

type AssertExact<A, B> = [A] extends [B] ? ([B] extends [A] ? true : never) : never;

function verifySharedIpcTypeContracts(): true {
  const _exactChecks: [
    AssertExact<RendererProvider, MainProvider>,
    AssertExact<RendererCodexModelSummary, MainCodexModelSummary>,
    AssertExact<RendererCodexProviderSnapshot, MainCodexProviderSnapshot>,
    AssertExact<RendererProviderAuthSelectOption, ProviderAuthSelectOptionDto>,
    AssertExact<RendererProviderAuthPrompt, ProviderAuthPromptDto>,
    AssertExact<RendererProviderAuthEvent, ProviderAuthEventDto>,
    AssertExact<RendererProviderAuthDone, ProviderAuthDoneDto>,
    AssertExact<RendererProviderAuthError, ProviderAuthErrorDto>,
    AssertExact<MainProviderAuthPromptType, AuthPrompt["type"]>,
    AssertExact<RendererManagedWorktree, MainManagedWorktree>,
    AssertExact<RendererGitReview, MainGitReview>,
    AssertExact<RendererGitCommitCapability, MainGitCommitCapability>,
    AssertExact<RendererGitPushResult, MainGitPushResult>,
    AssertExact<RendererGitComparison, MainGitComparison>,
    AssertExact<RendererGitFileDiff, MainGitFileDiff>,
    AssertExact<RendererHookBlockedPromptV1, MainHookBlockedPromptV1>,
    AssertExact<RendererDiscoveredSkill, MainDiscoveredSkill>,
    AssertExact<RendererAssistantConfig, MainAssistantConfig>,
    AssertExact<RendererSubagentModelRoleSetting, MainSubagentModelRoleSetting>,
    AssertExact<RendererSubagentModelSettings, MainSubagentModelSettings>,
    AssertExact<SubagentSnapshotRole, SubagentRole>,
    AssertExact<RendererAppSettings, MainAppSettings>,
    AssertExact<RendererUsageTokenBreakdown, MainUsageTokenBreakdown>,
    AssertExact<ChatMetadataUpdated, ChatMetadataUpdatedPatch>,
  ] = [
    true,
    true,
    true,
    true,
    true,
    true,
    true,
    true,
    true,
    true,
    true,
    true,
    true,
    true,
    true,
    true,
    true,
    true,
    true,
    true,
    true,
    true,
    true,
    true,
  ];
  void _exactChecks;

  // Restored and Agent Slider fields exposed identically in renderer contracts.
  const _worktree: RendererManagedWorktree = {
    repositoryPath: "/repo",
    worktreePath: "/repo/.worktrees/wt",
    branch: "feat/x",
    createdFromHead: "abc123",
    provisionedFiles: [".env.local"],
  };
  const _skill: RendererDiscoveredSkill = {
    id: "skill-1",
    name: "Skill",
    description: "Desc",
    instructions: "Do x",
    source: "workspace",
    path: "/repo/.agents/skills/skill/SKILL.md",
    modelInvocable: true,
    userInvocable: false,
  };
  const _settings: RendererAppSettings = {
    lastThinkingLevel: "high",
    agentSlider: {
      version: 1,
      stops: [{ id: "stop_00000001", label: "Balanced" }],
      homeStopId: "stop_00000001",
    },
    agentSliderUnreadable: true,
    subagentModels: {
      defaultModel: "openai::gpt-5",
      defaultEffort: "medium",
      roles: { reviewer: { effort: "high", locked: true } },
    },
  };
  const _tokens: RendererUsageTokenBreakdown = {
    input: 10,
    output: 20,
    cacheRead: 5,
    cacheWrite: 4,
    cacheWrite1h: 2,
    reasoning: 3,
    total: 30,
  };
  const _chatMeta: RendererChatMeta = {
    id: "chat-1",
    title: "Chat",
    thinkingLevel: "medium",
    createdAt: 1,
    updatedAt: 2,
  };
  const _rendererChat: RendererChat = {
    ..._chatMeta,
    imageArtifactRecoveryPending: true,
    imageArtifactRecoveryUnavailable: false,
    messages: [],
  };
  const _storedProvider: MainStoredProvider = {
    id: "custom",
    kind: "openai",
    label: "Custom",
    baseUrl: "http://127.0.0.1:1234/v1",
    models: [],
    needsKey: false,
  };
  const _mainIndex: MainWorkspaceFileIndex = {
    entries: [
      {
        path: "a.ts",
        name: "a.ts",
        parentPath: "",
        depth: 0,
        kind: "file",
        filesystemDevice: "1",
        filesystemInode: "2",
      },
    ],
    truncated: false,
    skippedDirectories: 0,
  };
  const _rendererIndex: RendererWorkspaceFileIndex = {
    entries: [{ path: "a.ts", name: "a.ts", parentPath: "", depth: 0, kind: "file" }],
    truncated: false,
    skippedDirectories: 0,
  };
  void _worktree;
  void _skill;
  void _settings;
  void _tokens;
  void _rendererChat;
  void _storedProvider;
  void _mainIndex;
  void _rendererIndex;

  // 1. Renderer WorkspaceFileEntry rejects main-only filesystemDevice / filesystemInode.
  const _badFileDevice: RendererWorkspaceFileEntry = {
    path: "a.ts",
    name: "a.ts",
    parentPath: "",
    depth: 0,
    kind: "file",
    // @ts-expect-error -- filesystemDevice is main-only on WorkspaceFileEntry
    filesystemDevice: "dev-1",
  };
  const _badFileInode: RendererWorkspaceFileEntry = {
    path: "a.ts",
    name: "a.ts",
    parentPath: "",
    depth: 0,
    kind: "file",
    // @ts-expect-error -- filesystemInode is main-only on WorkspaceFileEntry
    filesystemInode: "ino-1",
  };
  const _goodMainFile: MainWorkspaceFileEntry = {
    path: "a.ts",
    name: "a.ts",
    parentPath: "",
    depth: 0,
    kind: "file",
    filesystemDevice: "dev-1",
    filesystemInode: "ino-1",
  };

  // 2. Renderer ChatMessage rejects main-only pi protocol payload.
  const _badChatMessage: RendererChatMessage = {
    id: "msg-1",
    role: "assistant",
    content: "hi",
    createdAt: 1,
    // @ts-expect-error -- pi protocol payload is main-only on ChatMessage
    pi: {},
  };
  const _goodMainMessage: Pick<MainChatMessage, "id" | "pi"> = { id: "msg-1", pi: undefined };

  // 3. Renderer ChatMeta rejects main-only preview and summaryRevision.
  const _badChatMetaPreview: RendererChatMeta = {
    id: "chat-1",
    title: "Chat",
    createdAt: 1,
    updatedAt: 2,
    // @ts-expect-error -- preview is main-only on ChatMeta
    preview: "secret preview",
  };
  const _badChatMetaRevision: RendererChatMeta = {
    id: "chat-1",
    title: "Chat",
    createdAt: 1,
    updatedAt: 2,
    // @ts-expect-error -- summaryRevision is main-only on ChatMeta
    summaryRevision: "rev-1",
  };
  const _goodMainMeta: MainChatMeta = {
    id: "chat-1",
    title: "Chat",
    preview: "ok",
    summaryRevision: "rev-1",
    createdAt: 1,
    updatedAt: 2,
  };

  // 4. Renderer Chat rejects main-only firstMessageCommit (and main Chat rejects renderer recovery flags).
  const _badRendererChat: RendererChat = {
    id: "chat-1",
    title: "Chat",
    createdAt: 1,
    updatedAt: 2,
    messages: [],
    // @ts-expect-error -- firstMessageCommit is main-only on Chat
    firstMessageCommit: { turnId: "t1", fingerprint: "fp" },
  };
  const _badMainChatRecovery: MainChat = {
    id: "chat-1",
    title: "Chat",
    createdAt: 1,
    updatedAt: 2,
    messages: [],
    // @ts-expect-error -- imageArtifactRecoveryPending is renderer-only on Chat
    imageArtifactRecoveryPending: true,
  };

  // 5. Renderer ScheduledTask rejects main-only Bot routine and fingerprint fields.
  const _baseTask: RendererScheduledTask = {
    id: "task-1",
    name: "Task",
    enabled: true,
    mode: "llm",
    cron: "0 9 * * *",
    timezone: "UTC",
    permission: "read-only",
    notify: true,
    createdAt: 1,
    updatedAt: 2,
  };
  const _badTaskBot: RendererScheduledTask = {
    ..._baseTask,
    // @ts-expect-error -- botId is main-only on ScheduledTask
    botId: "bot-1",
  };
  const _badTaskFingerprint: RendererScheduledTask = {
    ..._baseTask,
    // @ts-expect-error -- providerFingerprint is main-only on ScheduledTask
    providerFingerprint: "fp-1",
  };
  const _badTaskFires: RendererScheduledTask = {
    ..._baseTask,
    // @ts-expect-error -- pendingRoutineFires is main-only on ScheduledTask
    pendingRoutineFires: [],
  };
  const _goodMainTask: MainScheduledTask = {
    ..._baseTask,
    botId: "bot-1",
    providerFingerprint: "fp-1",
    pendingRoutineFires: [],
  };

  // 6. Renderer ScheduledRun rejects main-only routineTiming, reason, failure, and fingerprint fields.
  const _baseRun: RendererScheduledRun = {
    id: "run-1",
    taskId: "task-1",
    startedAt: 1,
    finishedAt: 2,
    result: "success",
    output: "done",
  };
  const _badRunReason: RendererScheduledRun = {
    ..._baseRun,
    // @ts-expect-error -- reason is main-only on ScheduledRun
    reason: "duplicate",
  };
  const _badRunFingerprint: RendererScheduledRun = {
    ..._baseRun,
    // @ts-expect-error -- fingerprint is main-only on ScheduledRun
    fingerprint: "fp-run",
  };
  const _goodMainRun: MainScheduledRun = {
    ..._baseRun,
    reason: "duplicate",
    fingerprint: "fp-run",
    byHand: true,
  };

  // 7. Renderer ScheduledTaskInput rejects main-only bindings, originChatId, and Bot routine fields.
  const _baseTaskInput: RendererScheduledTaskInput = {
    name: "Task",
    mode: "llm",
    cron: "0 9 * * *",
  };
  const _badInputFingerprint: RendererScheduledTaskInput = {
    ..._baseTaskInput,
    // @ts-expect-error -- providerFingerprint is main-only on ScheduledTaskInput
    providerFingerprint: "fp-1",
  };
  const _badInputOriginChat: RendererScheduledTaskInput = {
    ..._baseTaskInput,
    // @ts-expect-error -- originChatId is main-only on ScheduledTaskInput
    originChatId: "chat-1",
  };
  const _badInputBot: RendererScheduledTaskInput = {
    ..._baseTaskInput,
    // @ts-expect-error -- botId is main-only on ScheduledTaskInput
    botId: "bot-1",
  };
  const _goodMainInput: MainScheduledTaskInput = {
    ..._baseTaskInput,
    providerFingerprint: "fp-1",
    originChatId: "chat-1",
    botId: "bot-1",
  };

  // 8. Renderer ChatStartParams rejects main-only messages and unattended Assistant modes.
  const _baseStartParams: RendererChatStartParams = {
    chatId: "chat-1",
    providerId: "openai",
    model: "gpt-5",
    mode: "assistant",
  };
  const _badStartMessages: RendererChatStartParams = {
    ..._baseStartParams,
    // @ts-expect-error -- messages is main-only on ChatStartParams
    messages: [],
  };
  const _badStartUnattended: RendererChatStartParams = {
    ..._baseStartParams,
    // @ts-expect-error -- unattended Assistant mode is main-only on ChatStartParams
    mode: "assistant-unattended",
  };
  const _badStartAutomation: RendererChatStartParams = {
    ..._baseStartParams,
    // @ts-expect-error -- automation Assistant mode is main-only on ChatStartParams
    mode: "assistant-automation",
  };
  const _goodMainStart: MainChatStartParams = {
    ..._baseStartParams,
    mode: "assistant-unattended",
    messages: [{ role: "user", content: "hello" }],
  };

  void _badFileDevice;
  void _badFileInode;
  void _goodMainFile;
  void _badChatMessage;
  void _goodMainMessage;
  void _badChatMetaPreview;
  void _badChatMetaRevision;
  void _goodMainMeta;
  void _badRendererChat;
  void _badMainChatRecovery;
  void _badTaskBot;
  void _badTaskFingerprint;
  void _badTaskFires;
  void _goodMainTask;
  void _badRunReason;
  void _badRunFingerprint;
  void _goodMainRun;
  void _badInputFingerprint;
  void _badInputOriginChat;
  void _badInputBot;
  void _goodMainInput;
  void _badStartMessages;
  void _badStartUnattended;
  void _badStartAutomation;
  void _goodMainStart;
  return true;
}

test("shared IPC domain contract modules preserve compile-time parity and cross-process narrowing", () => {
  assert.equal(verifySharedIpcTypeContracts(), true);
  assert.equal(SharedCodexProviderId, "openai-codex");
  assert.equal(MainCodexProviderId, SharedCodexProviderId);
  assert.equal(RendererCodexProviderId, SharedCodexProviderId);
});
