// Zero-token scheduled codemode check: static Acorn AST scanner, SHA-256
// approval binding, strict return-value decoder, and QuickJS-WASI runner.
//
// Strictly Electron-free so `packages/cli` bundles it cleanly alongside main.

import { createHash, timingSafeEqual } from "node:crypto";
import { parse as parseAcorn, type AnyNode } from "acorn";
import type { AgentTool, AgentToolCall, AgentToolCallOutcome } from "@earendil-works/pi-agent-core";
import {
  CodemodeSandbox,
  toCodemodeIdentifier,
  type CodemodeOutputItem,
  type CodemodeSandboxOptions,
} from "@earendil-works/pi-codemode";
import {
  SCHEDULED_TASK_CODEMODE_LIMITS,
  type ScheduledTaskCodemodeTestResult,
} from "../../renderer/shared/scheduled-task-trigger.js";
import { captureMcpScriptResult } from "./mcp-tool-result.js";
import { codemodeResultSchema } from "./pi-codemode.js";
import { isPlainObject } from "../shared/guards.js";
import type { ScheduledCodemodeBinding } from "./types.js";

/** Tools that scheduled codemode checks are never permitted to invoke. */
export const FORBIDDEN_SCHEDULED_CODEMODE_TOOLS: ReadonlySet<string> = new Set([
  "schedule_task",
  "edit_automation",
  "list_scheduled_tasks",
  "routines",
  "wake_up",
  "check_back",
  "subagent",
  "child_chats",
  "workspace_chats",
  "codemode",
  "propose_goal",
  "propose_skill",
  "hand_off",
  "sign_in",
  "ask_user_question",
]);

const FORBIDDEN_IDENTIFIERS: ReadonlySet<string> = new Set([
  "eval",
  "Function",
  "WebAssembly",
  "process",
  "require",
  "globalThis",
]);

const RESERVED_TOOL_SEGMENTS: ReadonlySet<string> = new Set([
  "__proto__",
  "constructor",
  "prototype",
]);

const ALLOWED_RESULT_KEYS: ReadonlySet<string> = new Set(["state", "done", "wake", "send"]);
const ALLOWED_WAKE_KEYS: ReadonlySet<string> = new Set(["prompt", "summary"]);
const MAX_WAKE_SUMMARY_CHARS = 300;
const SHA256_HEX_RE = /^[0-9a-f]{64}$/iu;
const AST_SKIP_KEYS: ReadonlySet<string> = new Set(["type", "start", "end", "loc", "range", "raw"]);

export type CodemodeAstScanResult =
  | { ok: true; tools: string[]; digest: string }
  | { ok: false; error: string; location?: { line: number; column: number } };

export interface ScheduledCodemodeResultValue {
  state?: unknown;
  done?: boolean;
  wake?: { prompt: string; summary?: string };
}

export interface ScheduledCodemodeEventInput {
  id: string;
  method: string;
  timestamp: number;
  data: unknown;
}

export type ScheduledCodemodeToolExecutor = (
  name: string,
  args: unknown,
  signal: AbortSignal,
) => Promise<AgentToolCallOutcome>;

export interface ScheduledCodemodeToolExecutorOptions {
  callIdPrefix?: string;
}

export interface ScheduledCodemodeRunOptions {
  code: string;
  binding?: ScheduledCodemodeBinding;
  skipBindingCheck?: boolean;
  args?: unknown;
  state?: unknown;
  now: number;
  runs: number;
  event?: ScheduledCodemodeEventInput;
  tools: readonly AgentTool[];
  executeTool?: ScheduledCodemodeToolExecutor;
  signal?: AbortSignal;
  timeoutMs?: number;
  memoryLimitBytes?: number;
  maxToolCalls?: number;
  /** Optional bundled worker URL for packaged CLI/Electron hosts. */
  workerUrl?: CodemodeSandboxOptions["workerUrl"];
  /** Optional preloaded QuickJS-WASI module for packaged CLI/Electron hosts. */
  wasm?: CodemodeSandboxOptions["wasm"];
}

export type ScheduledCodemodeOutcome =
  | {
      ok: true;
      woke: boolean;
      wakePrompt?: string;
      wakeSummary?: string;
      state?: unknown;
      hasState: boolean;
      done: boolean;
      logs: string[];
      toolCalls: string[];
      durationMs: number;
    }
  | {
      ok: false;
      error: string;
      unavailable?: boolean;
      logs: string[];
      toolCalls: string[];
      durationMs: number;
    };

type AstNodeRecord = Record<string, unknown>;
type AstLocation = { line: number; column: number };

class AstScanRejection extends Error {
  readonly location?: AstLocation;

  constructor(message: string, location?: AstLocation) {
    super(message);
    this.name = "AstScanRejection";
    this.location = location;
  }
}

function nodeLocation(node: AstNodeRecord | undefined): AstLocation | undefined {
  const loc = node?.loc as { start?: { line?: unknown; column?: unknown } } | undefined;
  if (loc && typeof loc.start?.line === "number" && typeof loc.start?.column === "number") {
    return { line: loc.start.line, column: loc.start.column };
  }
  return undefined;
}

function isAstNode(value: unknown): value is AstNodeRecord {
  return (
    typeof value === "object" &&
    value !== null &&
    !Array.isArray(value) &&
    typeof (value as AstNodeRecord).type === "string"
  );
}

function isForbiddenScheduledTool(toolName: string): boolean {
  if (FORBIDDEN_SCHEDULED_CODEMODE_TOOLS.has(toolName)) return true;
  if (FORBIDDEN_SCHEDULED_CODEMODE_TOOLS.has(toCodemodeIdentifier(toolName))) return true;
  const dot = toolName.lastIndexOf(".");
  if (dot !== -1) {
    const lastSegment = toolName.slice(dot + 1);
    if (FORBIDDEN_SCHEDULED_CODEMODE_TOOLS.has(lastSegment)) return true;
    if (FORBIDDEN_SCHEDULED_CODEMODE_TOOLS.has(toCodemodeIdentifier(lastSegment))) return true;
  }
  return false;
}

function extractPatternBindings(node: unknown, target: Set<string>): void {
  if (!isAstNode(node)) return;
  switch (node.type) {
    case "Identifier":
      if (typeof node.name === "string") target.add(node.name);
      return;
    case "RestElement":
      extractPatternBindings(node.argument, target);
      return;
    case "AssignmentPattern":
      extractPatternBindings(node.left, target);
      return;
    case "ArrayPattern":
      if (Array.isArray(node.elements)) {
        for (const element of node.elements) {
          if (element) extractPatternBindings(element, target);
        }
      }
      return;
    case "ObjectPattern":
      if (Array.isArray(node.properties)) {
        for (const prop of node.properties) {
          if (!isAstNode(prop)) continue;
          if (prop.type === "RestElement") {
            extractPatternBindings(prop.argument, target);
          } else if (prop.type === "Property") {
            extractPatternBindings(prop.value, target);
          }
        }
      }
      return;
    default:
      return;
  }
}

function collectHoistedVarBindings(node: unknown, target: Set<string>): void {
  if (!node || typeof node !== "object") return;
  if (Array.isArray(node)) {
    for (const item of node) collectHoistedVarBindings(item, target);
    return;
  }
  if (!isAstNode(node)) return;
  // Do not cross nested function or class static-block hoisting boundaries.
  if (
    node.type === "FunctionDeclaration" ||
    node.type === "FunctionExpression" ||
    node.type === "ArrowFunctionExpression" ||
    node.type === "StaticBlock"
  ) {
    return;
  }
  if (node.type === "VariableDeclaration" && node.kind === "var") {
    if (Array.isArray(node.declarations)) {
      for (const decl of node.declarations) {
        if (isAstNode(decl)) extractPatternBindings(decl.id, target);
      }
    }
    return;
  }
  for (const [key, value] of Object.entries(node)) {
    if (AST_SKIP_KEYS.has(key)) continue;
    collectHoistedVarBindings(value, target);
  }
}

function collectBlockLexicalBindings(statements: unknown, target: Set<string>): void {
  if (!Array.isArray(statements)) return;
  for (const stmt of statements) {
    if (!isAstNode(stmt)) continue;
    if (stmt.type === "VariableDeclaration" && stmt.kind !== "var") {
      if (Array.isArray(stmt.declarations)) {
        for (const decl of stmt.declarations) {
          if (isAstNode(decl)) extractPatternBindings(decl.id, target);
        }
      }
    } else if (
      (stmt.type === "FunctionDeclaration" || stmt.type === "ClassDeclaration") &&
      isAstNode(stmt.id) &&
      typeof stmt.id.name === "string"
    ) {
      target.add(stmt.id.name);
    }
  }
}

function isShadowed(name: string, scopes: readonly ReadonlySet<string>[]): boolean {
  for (let i = scopes.length - 1; i >= 0; i -= 1) {
    if (scopes[i]!.has(name)) return true;
  }
  return false;
}

/**
 * Extract static `tools.<id>`, `tools["<literal>"]`, or dotted `tools.<ns>.<tool>`
 * segments from a `CallExpression` callee when rooted at unshadowed `tools`.
 * Returns `null` when the callee is not a valid direct static `tools` path.
 */
function extractStaticToolsPath(
  callee: unknown,
  scopes: readonly ReadonlySet<string>[],
): string[] | null {
  if (!isAstNode(callee) || callee.type !== "MemberExpression") return null;
  const segments: string[] = [];
  let cursor: AstNodeRecord = callee;

  while (cursor.type === "MemberExpression") {
    if (cursor.optional === true) return null;
    const prop = cursor.property;
    let segment: string | undefined;
    if (cursor.computed !== true) {
      if (isAstNode(prop) && prop.type === "Identifier" && typeof prop.name === "string") {
        segment = prop.name;
      }
    } else if (
      isAstNode(prop) &&
      prop.type === "Literal" &&
      typeof prop.value === "string" &&
      prop.value.trim().length > 0
    ) {
      segment = prop.value;
    }
    if (!segment || RESERVED_TOOL_SEGMENTS.has(segment)) return null;
    segments.push(segment);

    const obj = cursor.object;
    if (!isAstNode(obj)) return null;
    if (obj.type === "Identifier") {
      if (obj.name !== "tools" || isShadowed("tools", scopes)) return null;
      segments.reverse();
      return segments;
    }
    if (obj.type === "MemberExpression") {
      cursor = obj;
      continue;
    }
    return null;
  }

  return null;
}

/**
 * Statically parse and validate a scheduled codemode JavaScript check.
 * Extracts deduplicated tool references in first-seen order and computes the SHA-256 hex digest.
 */
export function scanScheduledCodemodeAst(code: string): CodemodeAstScanResult {
  if (typeof code !== "string") {
    return { ok: false, error: "Codemode check code must be a string." };
  }
  if (code.includes("\0")) {
    return { ok: false, error: "Codemode check code cannot contain null bytes." };
  }
  if (code.trim().length === 0) {
    return { ok: false, error: "Codemode check code must not be empty." };
  }
  if (code.length > SCHEDULED_TASK_CODEMODE_LIMITS.maxCodeChars) {
    return {
      ok: false,
      error: `Codemode check code exceeds the ${SCHEDULED_TASK_CODEMODE_LIMITS.maxCodeChars}-character limit.`,
    };
  }

  let program: AnyNode;
  try {
    program = parseAcorn(code, {
      ecmaVersion: "latest",
      sourceType: "script",
      allowReturnOutsideFunction: true,
      allowAwaitOutsideFunction: true,
      locations: true,
    });
  } catch (error) {
    const message = error instanceof Error ? error.message : String(error);
    const rawLoc = (error as { loc?: { line?: unknown; column?: unknown } } | null)?.loc;
    const location =
      rawLoc && typeof rawLoc.line === "number" && typeof rawLoc.column === "number"
        ? { line: rawLoc.line, column: rawLoc.column }
        : undefined;
    return {
      ok: false,
      error: `Codemode check syntax error: ${message}`,
      ...(location ? { location } : {}),
    };
  }

  const tools: string[] = [];
  const seenTools = new Set<string>();
  const scopes: Set<string>[] = [];

  const reject = (message: string, node?: AstNodeRecord): never => {
    throw new AstScanRejection(message, nodeLocation(node));
  };

  const walkPattern = (pattern: unknown): void => {
    if (!isAstNode(pattern)) return;
    switch (pattern.type) {
      case "Identifier":
        return;
      case "RestElement":
        walkPattern(pattern.argument);
        return;
      case "AssignmentPattern":
        walkPattern(pattern.left);
        walk(pattern.right);
        return;
      case "ArrayPattern":
        if (Array.isArray(pattern.elements)) {
          for (const element of pattern.elements) {
            if (element) walkPattern(element);
          }
        }
        return;
      case "ObjectPattern":
        if (Array.isArray(pattern.properties)) {
          for (const prop of pattern.properties) {
            if (!isAstNode(prop)) continue;
            if (prop.type === "RestElement") {
              walkPattern(prop.argument);
            } else if (prop.type === "Property") {
              if (prop.computed === true) walk(prop.key);
              walkPattern(prop.value);
            }
          }
        }
        return;
      default:
        walk(pattern);
        return;
    }
  };

  const walkFunction = (node: AstNodeRecord, bindNameInInnerScope: boolean): void => {
    let pushedNameScope = false;
    if (bindNameInInnerScope && isAstNode(node.id) && typeof node.id.name === "string") {
      scopes.push(new Set([node.id.name]));
      pushedNameScope = true;
    }

    const paramScope = new Set<string>();
    scopes.push(paramScope);
    if (Array.isArray(node.params)) {
      for (const param of node.params) {
        walkPattern(param);
        extractPatternBindings(param, paramScope);
      }
    }

    const bodyScope = new Set<string>();
    scopes.push(bodyScope);
    const body = node.body;
    if (isAstNode(body) && body.type === "BlockStatement") {
      collectHoistedVarBindings(body.body, bodyScope);
      collectBlockLexicalBindings(body.body, bodyScope);
      if (Array.isArray(body.body)) {
        for (const stmt of body.body) walk(stmt);
      }
    } else {
      walk(body);
    }

    scopes.pop();
    scopes.pop();
    if (pushedNameScope) scopes.pop();
  };

  const walk = (node: unknown): void => {
    if (!node || typeof node !== "object") return;
    if (Array.isArray(node)) {
      for (const item of node) walk(item);
      return;
    }
    if (!isAstNode(node)) return;

    switch (node.type) {
      case "Program": {
        const rootScope = new Set<string>();
        collectHoistedVarBindings(node.body, rootScope);
        collectBlockLexicalBindings(node.body, rootScope);
        scopes.push(rootScope);
        walk(node.body);
        scopes.pop();
        return;
      }

      case "BlockStatement": {
        const blockScope = new Set<string>();
        collectBlockLexicalBindings(node.body, blockScope);
        scopes.push(blockScope);
        walk(node.body);
        scopes.pop();
        return;
      }

      case "SwitchStatement": {
        walk(node.discriminant);
        const switchScope = new Set<string>();
        if (Array.isArray(node.cases)) {
          for (const switchCase of node.cases) {
            if (isAstNode(switchCase)) {
              collectBlockLexicalBindings(switchCase.consequent, switchScope);
            }
          }
        }
        scopes.push(switchScope);
        if (Array.isArray(node.cases)) {
          for (const switchCase of node.cases) {
            if (!isAstNode(switchCase)) continue;
            walk(switchCase.test);
            walk(switchCase.consequent);
          }
        }
        scopes.pop();
        return;
      }

      case "ForStatement": {
        const loopScope = new Set<string>();
        if (
          isAstNode(node.init) &&
          node.init.type === "VariableDeclaration" &&
          node.init.kind !== "var"
        ) {
          collectBlockLexicalBindings([node.init], loopScope);
        }
        scopes.push(loopScope);
        walk(node.init);
        walk(node.test);
        walk(node.update);
        walk(node.body);
        scopes.pop();
        return;
      }

      case "ForInStatement":
      case "ForOfStatement": {
        const loopScope = new Set<string>();
        if (
          isAstNode(node.left) &&
          node.left.type === "VariableDeclaration" &&
          node.left.kind !== "var"
        ) {
          collectBlockLexicalBindings([node.left], loopScope);
        }
        scopes.push(loopScope);
        walk(node.left);
        walk(node.right);
        walk(node.body);
        scopes.pop();
        return;
      }

      case "CatchClause": {
        const catchScope = new Set<string>();
        if (node.param) {
          walkPattern(node.param);
          extractPatternBindings(node.param, catchScope);
        }
        scopes.push(catchScope);
        walk(node.body);
        scopes.pop();
        return;
      }

      case "FunctionDeclaration":
        walkFunction(node, false);
        return;

      case "FunctionExpression":
        walkFunction(node, true);
        return;

      case "ArrowFunctionExpression":
        walkFunction(node, false);
        return;

      case "ClassDeclaration":
        walk(node.superClass);
        walk(node.body);
        return;

      case "ClassExpression": {
        walk(node.superClass);
        let pushedClassScope = false;
        if (isAstNode(node.id) && typeof node.id.name === "string") {
          scopes.push(new Set([node.id.name]));
          pushedClassScope = true;
        }
        walk(node.body);
        if (pushedClassScope) scopes.pop();
        return;
      }

      case "StaticBlock": {
        const staticScope = new Set<string>();
        collectHoistedVarBindings(node.body, staticScope);
        collectBlockLexicalBindings(node.body, staticScope);
        scopes.push(staticScope);
        walk(node.body);
        scopes.pop();
        return;
      }

      case "MethodDefinition":
      case "PropertyDefinition":
        if (node.computed === true) walk(node.key);
        walk(node.value);
        return;

      case "VariableDeclaration":
        if (Array.isArray(node.declarations)) {
          for (const decl of node.declarations) {
            if (!isAstNode(decl)) continue;
            walkPattern(decl.id);
            walk(decl.init);
          }
        }
        return;

      case "LabeledStatement":
        walk(node.body);
        return;

      case "BreakStatement":
      case "ContinueStatement":
        return;

      case "ImportDeclaration":
      case "ExportNamedDeclaration":
      case "ExportDefaultDeclaration":
      case "ExportAllDeclaration":
        reject("Import/export declarations are not allowed in scheduled codemode checks.", node);
        return;

      case "ImportExpression":
        reject("Dynamic import() is not allowed in scheduled codemode checks.", node);
        return;

      case "MetaProperty":
        reject("Meta-properties are not allowed in scheduled codemode checks.", node);
        return;

      case "WithStatement":
        reject("with statements are not allowed in scheduled codemode checks.", node);
        return;

      case "CallExpression": {
        if (node.optional !== true) {
          const segments = extractStaticToolsPath(node.callee, scopes);
          if (segments) {
            const toolName = segments.join(".");
            if (isForbiddenScheduledTool(toolName)) {
              reject(`Tool "${toolName}" is not allowed in scheduled codemode checks.`, node);
            }
            if (!seenTools.has(toolName)) {
              seenTools.add(toolName);
              tools.push(toolName);
            }
            walk(node.arguments);
            return;
          }
        }
        walk(node.callee);
        walk(node.arguments);
        return;
      }

      case "MemberExpression":
        walk(node.object);
        if (node.computed === true) walk(node.property);
        return;

      case "Property":
        if (node.computed === true) walk(node.key);
        walk(node.value);
        return;

      case "Identifier": {
        const name = typeof node.name === "string" ? node.name : "";
        if (FORBIDDEN_IDENTIFIERS.has(name)) {
          reject(`Identifier "${name}" is not allowed in scheduled codemode checks.`, node);
        }
        if (name === "tools" && !isShadowed("tools", scopes)) {
          reject(
            'Every reference to "tools" must be a direct static call like tools.name(...) or tools["name"](...).',
            node,
          );
        }
        return;
      }

      default:
        for (const [key, value] of Object.entries(node)) {
          if (AST_SKIP_KEYS.has(key)) continue;
          walk(value);
        }
        return;
    }
  };

  try {
    walk(program);
  } catch (error) {
    if (error instanceof AstScanRejection) {
      return {
        ok: false,
        error: error.message,
        ...(error.location ? { location: error.location } : {}),
      };
    }
    throw error;
  }

  const digest = createHash("sha256").update(code, "utf8").digest("hex");
  return { ok: true, tools, digest };
}

/**
 * Scan a codemode check script and build its approval binding (SHA-256 digest + extracted tool list).
 * Throws if the script fails AST validation.
 */
export function createScheduledCodemodeBinding(
  code: string,
  now = Date.now(),
): ScheduledCodemodeBinding {
  const scan = scanScheduledCodemodeAst(code);
  if (!scan.ok) {
    throw new Error(scan.error);
  }
  return {
    digest: scan.digest,
    approvedTools: scan.tools,
    approvedAt: now,
  };
}

/**
 * Re-scan `code` and verify in constant time that its SHA-256 digest and statically referenced tools
 * still match the stored `ScheduledCodemodeBinding`.
 */
export function assertScheduledCodemodeBinding(
  code: string,
  binding: ScheduledCodemodeBinding | undefined,
): { ok: true; tools: string[]; digest: string } | { ok: false; error: string } {
  const scan = scanScheduledCodemodeAst(code);
  if (!scan.ok) {
    return { ok: false, error: scan.error };
  }
  if (
    !binding ||
    typeof binding.digest !== "string" ||
    !SHA256_HEX_RE.test(binding.digest) ||
    !Array.isArray(binding.approvedTools)
  ) {
    return { ok: false, error: "Codemode check is missing a valid approval binding." };
  }

  const expectedDigest = Buffer.from(binding.digest.toLowerCase(), "hex");
  const actualDigest = Buffer.from(scan.digest.toLowerCase(), "hex");
  if (
    expectedDigest.length !== actualDigest.length ||
    !timingSafeEqual(expectedDigest, actualDigest)
  ) {
    return {
      ok: false,
      error: "Codemode check code does not match its approved SHA-256 digest.",
    };
  }

  const approvedSet = new Set(binding.approvedTools);
  for (const tool of scan.tools) {
    if (!approvedSet.has(tool)) {
      return {
        ok: false,
        error: `Codemode check references tool "${tool}" that was not approved.`,
      };
    }
  }

  return { ok: true, tools: scan.tools, digest: scan.digest };
}

/**
 * Validate and normalize the return value of a scheduled codemode check script.
 */
export function decodeScheduledCodemodeResult(
  value: unknown,
): { ok: true; result: ScheduledCodemodeResultValue | null } | { ok: false; error: string } {
  if (value === null || value === undefined) {
    return { ok: true, result: null };
  }
  if (!isPlainObject(value)) {
    return {
      ok: false,
      error: "Codemode check must return null, undefined, or a plain object.",
    };
  }
  if (Object.getOwnPropertySymbols(value).length > 0) {
    return { ok: false, error: "Codemode check return object cannot contain symbol keys." };
  }

  const keys = Object.keys(value);
  for (const key of keys) {
    if (!ALLOWED_RESULT_KEYS.has(key)) {
      return {
        ok: false,
        error: `Unexpected codemode return key "${key}". Allowed keys: state, done, wake, send.`,
      };
    }
  }

  const hasWake = Object.prototype.hasOwnProperty.call(value, "wake");
  const hasSend = Object.prototype.hasOwnProperty.call(value, "send");
  if (hasWake && hasSend) {
    return {
      ok: false,
      error: 'Codemode check cannot return both "wake" and "send" together.',
    };
  }

  const result: ScheduledCodemodeResultValue = {};

  if (Object.prototype.hasOwnProperty.call(value, "state") && value.state !== undefined) {
    let serialized: string | undefined;
    try {
      serialized = JSON.stringify(value.state);
    } catch {
      return { ok: false, error: "Codemode check state must be JSON-serializable." };
    }
    if (serialized === undefined) {
      return { ok: false, error: "Codemode check state must be JSON-serializable." };
    }
    if (Buffer.byteLength(serialized, "utf8") > SCHEDULED_TASK_CODEMODE_LIMITS.maxStateBytes) {
      return {
        ok: false,
        error: `Codemode check state exceeds the ${SCHEDULED_TASK_CODEMODE_LIMITS.maxStateBytes}-byte limit.`,
      };
    }
    result.state = JSON.parse(serialized);
  }

  if (value.done !== undefined) {
    if (typeof value.done !== "boolean") {
      return { ok: false, error: 'Codemode check "done" must be a boolean.' };
    }
    result.done = value.done;
  }

  const wakeKey = hasWake ? "wake" : hasSend ? "send" : undefined;
  if (wakeKey !== undefined && value[wakeKey] !== undefined) {
    const rawWake = value[wakeKey];
    if (!isPlainObject(rawWake)) {
      return { ok: false, error: `Codemode check "${wakeKey}" must be a plain object.` };
    }
    if (Object.getOwnPropertySymbols(rawWake).length > 0) {
      return {
        ok: false,
        error: `Codemode check "${wakeKey}" cannot contain symbol keys.`,
      };
    }
    for (const key of Object.keys(rawWake)) {
      if (!ALLOWED_WAKE_KEYS.has(key)) {
        return {
          ok: false,
          error: `Unexpected "${wakeKey}" key "${key}". Allowed keys: prompt, summary.`,
        };
      }
    }
    if (typeof rawWake.prompt !== "string") {
      return {
        ok: false,
        error: `Codemode check "${wakeKey}.prompt" must be a non-empty string.`,
      };
    }
    const prompt = rawWake.prompt.trim();
    if (!prompt) {
      return {
        ok: false,
        error: `Codemode check "${wakeKey}.prompt" must be a non-empty string.`,
      };
    }
    if (prompt.length > SCHEDULED_TASK_CODEMODE_LIMITS.maxWakePromptChars) {
      return {
        ok: false,
        error: `Codemode check "${wakeKey}.prompt" exceeds the ${SCHEDULED_TASK_CODEMODE_LIMITS.maxWakePromptChars}-character limit.`,
      };
    }
    let summary: string | undefined;
    if (rawWake.summary !== undefined) {
      if (typeof rawWake.summary !== "string") {
        return {
          ok: false,
          error: `Codemode check "${wakeKey}.summary" must be a string.`,
        };
      }
      if (rawWake.summary.length > MAX_WAKE_SUMMARY_CHARS) {
        return {
          ok: false,
          error: `Codemode check "${wakeKey}.summary" exceeds the ${MAX_WAKE_SUMMARY_CHARS}-character limit.`,
        };
      }
      const trimmedSummary = rawWake.summary.trim();
      if (trimmedSummary) {
        summary = trimmedSummary;
      }
    }
    result.wake = { prompt, ...(summary !== undefined ? { summary } : {}) };
  }

  return { ok: true, result };
}

function resolveApprovedTool(ref: string, available: readonly AgentTool[]): AgentTool | undefined {
  const exact = available.find((tool) => tool.name === ref);
  if (exact) return exact;

  const refIdentifier = toCodemodeIdentifier(ref);
  const byIdentifierName = available.find((tool) => tool.name === refIdentifier);
  if (byIdentifierName) return byIdentifierName;

  return available.find((tool) => toCodemodeIdentifier(tool.name) === refIdentifier);
}

function clampPositiveLimit(value: number | undefined, max: number): number {
  if (typeof value !== "number" || !Number.isFinite(value) || value <= 0) return max;
  return Math.min(Math.floor(value), max);
}

function clampNonNegativeLimit(value: number | undefined, max: number): number {
  if (typeof value !== "number" || !Number.isFinite(value) || value < 0) return max;
  return Math.min(Math.floor(value), max);
}

function truncateUtf8(text: string, maxBytes: number): string {
  if (maxBytes <= 0) return "";
  if (Buffer.byteLength(text, "utf8") <= maxBytes) return text;
  let low = 0;
  let high = text.length;
  while (low < high) {
    const mid = Math.ceil((low + high) / 2);
    if (Buffer.byteLength(text.slice(0, mid), "utf8") <= maxBytes) {
      low = mid;
    } else {
      high = mid - 1;
    }
  }
  let end = low;
  if (end > 0) {
    const code = text.charCodeAt(end - 1);
    if (code >= 0xd800 && code <= 0xdbff) {
      end -= 1;
    }
  }
  return text.slice(0, end);
}

function capLogs(output: readonly CodemodeOutputItem[], maxBytes: number): string[] {
  const logs: string[] = [];
  let usedBytes = 0;
  for (const item of output) {
    if (item.type !== "text") continue;
    const text = item.text;
    const bytes = Buffer.byteLength(text, "utf8");
    if (usedBytes + bytes <= maxBytes) {
      logs.push(text);
      usedBytes += bytes;
      continue;
    }
    const remaining = maxBytes - usedBytes;
    if (remaining > 0) {
      logs.push(truncateUtf8(text, remaining));
      usedBytes = maxBytes;
    }
    break;
  }
  return logs;
}

function buildWrappedScript(
  code: string,
  toolMappings: ReadonlyArray<readonly [string, string]>,
): string {
  const orderedMappings = [...toolMappings].sort(
    (a, b) => a[0].split(".").length - b[0].split(".").length,
  );
  const mappingsJson = JSON.stringify(orderedMappings);
  return [
    `const __aiden_tools = ((raw, mappings) => {`,
    `  const root = Object.create(null);`,
    `  for (const [ref, targetName] of mappings) {`,
    `    const fn = raw[targetName];`,
    `    if (typeof fn !== "function") continue;`,
    `    if (!(ref in root)) root[ref] = fn;`,
    `    if (ref.includes(".")) {`,
    `      const parts = ref.split(".");`,
    `      let cursor = root;`,
    `      for (let i = 0; i < parts.length - 1; i += 1) {`,
    `        const part = parts[i];`,
    `        const existing = cursor[part];`,
    `        if (typeof existing === "function") {`,
    `          const wrapped = (...a) => existing(...a);`,
    `          for (const key of Object.keys(existing)) wrapped[key] = existing[key];`,
    `          cursor[part] = wrapped;`,
    `        } else if (!existing || typeof existing !== "object") {`,
    `          cursor[part] = Object.create(null);`,
    `        }`,
    `        cursor = cursor[part];`,
    `      }`,
    `      cursor[parts[parts.length - 1]] = fn;`,
    `    }`,
    `  }`,
    `  const freezeTree = (node) => {`,
    `    if (!node || (typeof node !== "object" && typeof node !== "function")) return node;`,
    `    for (const key of Object.keys(node)) freezeTree(node[key]);`,
    `    return Object.freeze(node);`,
    `  };`,
    `  return freezeTree(root);`,
    `})(tools, ${mappingsJson});`,
    `return await (async (tools) => {`,
    `  const input = load("__aiden_input");`,
    `  const { state, now, runs, args, event } = input;`,
    `  return await (async () => {`,
    `    "use strict";`,
    code,
    `  })();`,
    `})(__aiden_tools);`,
  ].join("\n");
}

/**
 * Create the default tool executor for scheduled codemode checks: normalizes
 * non-object arguments, runs `prepareArguments` when present, propagates
 * `result.isError`, records `durationMs`, and catches execution errors.
 */
export function createScheduledCodemodeToolExecutor(
  tools: readonly AgentTool[],
  options?: ScheduledCodemodeToolExecutorOptions,
): ScheduledCodemodeToolExecutor {
  const toolByName = new Map(tools.map((entry) => [entry.name, entry]));
  const callIdPrefix = options?.callIdPrefix ?? "scheduled-codemode";
  let callSeq = 0;

  return async (
    name: string,
    args: unknown,
    signal: AbortSignal,
  ): Promise<AgentToolCallOutcome> => {
    callSeq += 1;
    const callId = `${callIdPrefix}-${callSeq}`;
    const normalizedArgs =
      args && typeof args === "object" && !Array.isArray(args)
        ? (args as AgentToolCall["arguments"])
        : ({} as AgentToolCall["arguments"]);
    const toolCall: AgentToolCall = {
      type: "toolCall",
      id: callId,
      name,
      arguments: normalizedArgs,
    };
    const tool = toolByName.get(name);
    if (!tool) {
      return {
        toolCall,
        result: {
          content: [{ type: "text", text: `Tool ${name} is not permitted.` }],
          details: null,
          isError: true,
        },
        isError: true,
      };
    }
    const startedAt = Date.now();
    try {
      const prepared = tool.prepareArguments
        ? tool.prepareArguments(normalizedArgs)
        : normalizedArgs;
      const result = await tool.execute(callId, prepared, signal);
      return {
        toolCall,
        result,
        isError: result.isError === true,
        durationMs: Math.max(0, Date.now() - startedAt),
      };
    } catch (error) {
      return {
        toolCall,
        result: {
          content: [{ type: "text", text: error instanceof Error ? error.message : String(error) }],
          details: null,
          isError: true,
        },
        isError: true,
        durationMs: Math.max(0, Date.now() - startedAt),
      };
    }
  };
}

/**
 * Execute a scheduled zero-token codemode check inside a bounded QuickJS-WASI sandbox
 * exposing only the statically approved tools.
 */
export async function runScheduledCodemodeCheck(
  options: ScheduledCodemodeRunOptions,
): Promise<ScheduledCodemodeOutcome> {
  const startedAt = Date.now();
  const elapsedMs = () => Math.max(0, Date.now() - startedAt);

  let approvedToolRefs: string[];
  if (options.skipBindingCheck === true) {
    const scan = scanScheduledCodemodeAst(options.code);
    if (!scan.ok) {
      return {
        ok: false,
        error: scan.error,
        logs: [],
        toolCalls: [],
        durationMs: elapsedMs(),
      };
    }
    approvedToolRefs = scan.tools;
  } else {
    const verification = assertScheduledCodemodeBinding(options.code, options.binding);
    if (!verification.ok) {
      return {
        ok: false,
        error: verification.error,
        logs: [],
        toolCalls: [],
        durationMs: elapsedMs(),
      };
    }
    approvedToolRefs = verification.tools;
  }

  const matchedToolsByName = new Map<string, AgentTool>();
  const toolMappings: Array<[string, string]> = [];
  for (const ref of approvedToolRefs) {
    const matched = resolveApprovedTool(ref, options.tools);
    if (!matched) {
      return {
        ok: false,
        error: `Tool ${ref} is currently unavailable.`,
        unavailable: true,
        logs: [],
        toolCalls: [],
        durationMs: elapsedMs(),
      };
    }
    if (isForbiddenScheduledTool(matched.name)) {
      return {
        ok: false,
        error: `Tool "${matched.name}" is not allowed in scheduled codemode checks.`,
        logs: [],
        toolCalls: [],
        durationMs: elapsedMs(),
      };
    }
    matchedToolsByName.set(matched.name, matched);
    toolMappings.push([ref, matched.name]);
  }

  const maxToolCalls = clampNonNegativeLimit(
    options.maxToolCalls,
    SCHEDULED_TASK_CODEMODE_LIMITS.maxToolCalls,
  );
  const timeoutMs = clampPositiveLimit(options.timeoutMs, SCHEDULED_TASK_CODEMODE_LIMITS.timeoutMs);
  const memoryLimitBytes = clampPositiveLimit(
    options.memoryLimitBytes,
    SCHEDULED_TASK_CODEMODE_LIMITS.memoryLimitBytes,
  );

  let callCount = 0;
  const toolCalls: string[] = [];
  const pending = new Set<Promise<unknown>>();
  const matchedTools = [...matchedToolsByName.values()];
  const executeTool = options.executeTool ?? createScheduledCodemodeToolExecutor(matchedTools);

  const definitions = matchedTools.map((tool) => ({
    name: tool.name,
    description: tool.description.slice(0, 1024),
    inputSchema: tool.parameters as unknown as Record<string, unknown>,
    outputSchema: codemodeResultSchema(tool.outputSchema),
    execute(parameters: unknown, context: { signal: AbortSignal }) {
      if (++callCount > maxToolCalls) {
        throw new Error(`Codemode check is limited to ${maxToolCalls} tool calls per run.`);
      }
      toolCalls.push(tool.name);
      const operation = (async () => {
        context.signal.throwIfAborted();
        const { outcome, script } = await captureMcpScriptResult(() =>
          executeTool(tool.name, parameters, context.signal),
        );
        if (script) return script;
        return {
          content: outcome.result.content,
          ...(outcome.result.structuredContent === undefined
            ? {}
            : { structuredContent: outcome.result.structuredContent }),
          isError: outcome.isError,
        };
      })();
      pending.add(operation);
      void operation.finally(() => pending.delete(operation)).catch(() => undefined);
      return operation;
    },
  }));

  const store: Record<string, unknown> = {
    __aiden_input: {
      state: options.state ?? null,
      now: options.now,
      runs: options.runs,
      args: options.args ?? null,
      ...(options.event ? { event: options.event } : {}),
    },
  };

  const sandbox = new CodemodeSandbox({
    tools: definitions,
    timeoutMs,
    memoryLimitBytes,
    ...(options.workerUrl !== undefined ? { workerUrl: options.workerUrl } : {}),
    ...(options.wasm !== undefined ? { wasm: options.wasm } : {}),
  });

  const PENDING_SETTLE_GRACE_MS = 2_000;
  const settlePending = async (): Promise<void> => {
    if (pending.size === 0) return;
    let timer: ReturnType<typeof setTimeout> | undefined;
    try {
      await Promise.race([
        Promise.allSettled([...pending]),
        new Promise<void>((resolve) => {
          timer = setTimeout(resolve, PENDING_SETTLE_GRACE_MS);
          timer.unref?.();
        }),
      ]);
    } finally {
      if (timer !== undefined) clearTimeout(timer);
    }
  };

  const wrappedCode = buildWrappedScript(options.code, toolMappings);

  try {
    const result = await sandbox.execute(wrappedCode, {
      signal: options.signal,
      store,
    });
    await settlePending();
    const logs = capLogs(result.output, SCHEDULED_TASK_CODEMODE_LIMITS.maxOutputBytes);

    if (!result.ok) {
      const errorText =
        result.error.name && !result.error.message.startsWith(`${result.error.name}:`)
          ? `${result.error.name}: ${result.error.message}`
          : result.error.message;
      return {
        ok: false,
        error: errorText.slice(0, 2000),
        logs,
        toolCalls,
        durationMs: elapsedMs(),
      };
    }

    const decoded = decodeScheduledCodemodeResult(result.value);
    if (!decoded.ok) {
      return {
        ok: false,
        error: decoded.error,
        logs,
        toolCalls,
        durationMs: elapsedMs(),
      };
    }

    if (decoded.result === null) {
      return {
        ok: true,
        woke: false,
        hasState: false,
        done: false,
        logs,
        toolCalls,
        durationMs: elapsedMs(),
      };
    }

    const hasState = Object.prototype.hasOwnProperty.call(decoded.result, "state");
    const wake = decoded.result.wake;
    return {
      ok: true,
      woke: Boolean(wake),
      ...(wake ? { wakePrompt: wake.prompt } : {}),
      ...(wake?.summary !== undefined ? { wakeSummary: wake.summary } : {}),
      ...(hasState ? { state: decoded.result.state } : {}),
      hasState,
      done: decoded.result.done === true,
      logs,
      toolCalls,
      durationMs: elapsedMs(),
    };
  } catch (error) {
    return {
      ok: false,
      error: error instanceof Error ? error.message : String(error),
      logs: [],
      toolCalls,
      durationMs: elapsedMs(),
    };
  } finally {
    await sandbox.close();
    await settlePending();
  }
}

/**
 * Dry-run test of a scheduled codemode check without requiring a persisted approval binding.
 */
export async function testScheduledCodemodeCheck(
  options: Omit<ScheduledCodemodeRunOptions, "binding" | "skipBindingCheck">,
): Promise<ScheduledTaskCodemodeTestResult> {
  const startedAt = Date.now();
  const scan = scanScheduledCodemodeAst(options.code);
  if (!scan.ok) {
    return {
      ok: false,
      wouldWake: false,
      logs: [],
      toolCalls: [],
      approvedTools: [],
      durationMs: Math.max(0, Date.now() - startedAt),
      error: scan.error,
    };
  }

  const outcome = await runScheduledCodemodeCheck({
    ...options,
    skipBindingCheck: true,
  });

  if (!outcome.ok) {
    return {
      ok: false,
      wouldWake: false,
      logs: outcome.logs,
      toolCalls: outcome.toolCalls,
      approvedTools: scan.tools,
      digest: scan.digest,
      durationMs: outcome.durationMs,
      error: outcome.error,
    };
  }

  return {
    ok: true,
    wouldWake: outcome.woke,
    ...(outcome.wakePrompt !== undefined ? { wakePrompt: outcome.wakePrompt } : {}),
    ...(outcome.wakeSummary !== undefined ? { wakeSummary: outcome.wakeSummary } : {}),
    ...(outcome.hasState ? { nextState: outcome.state } : {}),
    done: outcome.done,
    logs: outcome.logs,
    toolCalls: outcome.toolCalls,
    approvedTools: scan.tools,
    digest: scan.digest,
    durationMs: outcome.durationMs,
  };
}
